import test from 'node:test';
import assert from 'node:assert/strict';
import {mkdtempSync,rmSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {openMailbox,mailbox} from '../store.mjs';
import {initPanes} from '../panes.mjs';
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
