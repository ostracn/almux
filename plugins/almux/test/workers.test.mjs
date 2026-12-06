import test from 'node:test';
import assert from 'node:assert/strict';
import {mkdtempSync,rmSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {openMailbox,mailbox} from '../store.mjs';
import {initPanes,dispatchPane} from '../panes.mjs';
import {finishWorker,reconcileWorkers,workers} from '../workers.mjs';

test('completion survives restart; dead panes release capacity and unavailable mux preserves live work',t=>{
  const home=mkdtempSync(join(tmpdir(),'almux-life-'));
  let db=openMailbox(home);
  t.after(()=>{db.close();rmSync(home,{recursive:true,force:true});});
  initPanes(db);
  db.prepare("INSERT INTO mailbox_sessions VALUES('work','lead','%1','tmux')").run();
  db.prepare("INSERT INTO pane_orchestrators VALUES('work','lead','','','','{}',0)").run();
  const add=db.prepare("INSERT INTO pane_tasks(child,profile,parent,task,prompt_hash,context,pane,state) VALUES(?,'work','lead',?,'hash',?,?,'starting')");
  const context=JSON.stringify({role:'reviewer',cwd:process.cwd()});
  add.run('one','review',context,'%2');add.run('two','build',context,'%3');
  mailbox(db,{profile:'work',session:'one',role:'reviewer',feature:'life'}).post({body:'Approve?'});
  assert.equal(workers(db,'work','lead').find(w=>w.child==='one').state,'waiting-on-owner');
  const result=finishWorker(db,'work','one','completed','Reviewed','node --test: passed');
  assert.match(result.commit,/^[0-9a-f]{40}$/);
  db.close();db=openMailbox(home);initPanes(db);
  assert.deepEqual(finishWorker(db,'work','one','exited','later'),result);
  assert.deepEqual(finishWorker(db,'work','one','completed','Reviewed','node --test: passed',true),result);
  assert.throws(()=>finishWorker(db,'work','one','failed','Different report','checks failed',true),/different terminal report/);
  db.exec('UPDATE worker_lifecycle SET created=0');
  reconcileWorkers(db,'work','lead',()=>{throw Error('offline');});
  for(const listing of ['', '%1 ["other","lead"]']) {
    reconcileWorkers(db,'work','lead',()=>listing);
    assert.equal(workers(db,'work','lead')[0].state,'starting');
  }
  reconcileWorkers(db,'work','lead',()=>'%1 ["work","lead"]');
  assert.equal(workers(db,'work','lead')[0].state,'disappeared');
  assert.equal(db.prepare("SELECT count(*) n FROM mailbox_items WHERE recipient='lead'").get().n,2);
  assert.deepEqual(workers(db,'personal','lead'),[]);
});

test('reconcile keeps live and unclaimed workers and releases only absent or reassigned panes',t=>{
  const home=mkdtempSync(join(tmpdir(),'almux-rec-'));
  const db=openMailbox(home);
  t.after(()=>{db.close();rmSync(home,{recursive:true,force:true});});
  initPanes(db);
  db.prepare("INSERT INTO mailbox_sessions VALUES('work','lead','%1','tmux')").run();
  db.prepare("INSERT INTO pane_orchestrators VALUES('work','lead','','','','{}',0)").run();
  const add=db.prepare("INSERT INTO pane_tasks(child,profile,parent,task,prompt_hash,context,pane,state) VALUES(?,'work','lead',?,'hash','{}',?,'starting')");
  add.run('live','a','%2');add.run('unclaimed','b','%3');add.run('dead','c','%4');add.run('reused','d','%5');
  // The live worker's marker is found even after its pane id changed.
  workers(db,'work','lead');
  db.exec('UPDATE worker_lifecycle SET created=0');
  const listing=['%1 ["work","lead"]','%9 ["work","live"]','%3','%5 ["work","someone-else"]'].join('\n');
  reconcileWorkers(db,'work','lead',()=>listing);
  const state=Object.fromEntries(workers(db,'work','lead').map(w=>[w.child,w.state]));
  assert.deepEqual(state,{live:'starting',unclaimed:'starting',dead:'disappeared',reused:'disappeared'});
  // Dispatch reconciles first, so the released slots let a new child open.
  let n=20;
  const muxCall=(b,args)=>args[0]==='show-options'?JSON.stringify(['work','lead']):args[0]==='list-panes'?listing:'%'+(n++);
  add.run('e1','e1','%6');add.run('e2','e2','%7');
  db.exec('UPDATE worker_lifecycle SET created=0');
  const job=dispatchPane(db,{profile:'work',parent:'lead',prompt:'p',task:'new'},{home,script:'x',muxCall,git:()=>{throw new Error('not a repo');}});
  assert.equal(job.state,'opened');
});
