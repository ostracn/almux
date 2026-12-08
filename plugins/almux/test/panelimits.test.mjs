import test from 'node:test';
import assert from 'node:assert/strict';
import {mkdtempSync,rmSync,writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {fileURLToPath} from 'node:url';
import {openMailbox} from '../store.mjs';
import {recordIdentity} from '../identity.mjs';
import {initPanes,registerParent,dispatchPane,paneLimits,staggerLaunch} from '../panes.mjs';

const script=fileURLToPath(new URL('../mailbox.mjs',import.meta.url));
function setup(t,profiles){
  const home=mkdtempSync(join(tmpdir(),'almux limits '));
  const db=openMailbox(home);
  t.after(()=>{db.close();rmSync(home,{force:true,recursive:true});});
  initPanes(db);
  if(profiles)writeFileSync(join(home,'profiles.json'),JSON.stringify(profiles));
  let n=10;
  const panes={};
  const parent=(session,role,parentSession)=>{
    panes['%'+n]=session;
    db.prepare('INSERT INTO mailbox_sessions VALUES(?,?,?,?)').run('work',session,'%'+(n++),'tmux');
    registerParent(db,{profile:'work',session,feature:'f'},home,false,{});
    recordIdentity(db,{profile:'work',session,role,env:parentSession?{ALMUX_PARENT_SESSION:parentSession}:{},project:home,configHome:home});
  };
  const options={home,script,git:()=>{throw new Error('not a repo');},
    muxCall:(binary,args)=>args[0]==='show-options'?JSON.stringify(['work',panes[args[args.indexOf('-t')+1]]]):'%'+(n++)};
  const open=(p,task,role)=>dispatchPane(db,{profile:'work',parent:p,prompt:'do '+task,task,...(role?{role}:{})},options);
  const events=()=>db.prepare('SELECT parent,task,kind,detail FROM pane_limit_events ORDER BY id').all();
  return {home,db,parent,open,events};
}

test('defaults apply without profiles.json',t=>{
  const {home}=setup(t);
  assert.deepEqual(paneLimits(home,'work','orchestrator'),{max_concurrent:4,max_depth:2,stagger_seconds:60,children:null});
  assert.deepEqual(paneLimits(home,'work','builder').children,[]);
  assert.equal(paneLimits(home,'work','lead',true).children,null);
});

test('invalid limits are refused',t=>{
  const {home}=setup(t,{work:{panes:{max_concurrent:0},roles:{orchestrator:{children:'builder'}}}});
  assert.throws(()=>paneLimits(home,'work'),/panes.max_concurrent must be an integer/);
  writeFileSync(join(home,'profiles.json'),JSON.stringify({work:{roles:{orchestrator:{children:'builder'}}}}));
  assert.throws(()=>paneLimits(home,'work','orchestrator'),/children must be a list/);
});

test('max_concurrent, child roles and depth refuse and record, spawning nothing',t=>{
  const {db,parent,open,events}=setup(t,{work:{panes:{max_concurrent:1,max_depth:2},roles:{orchestrator:{children:['builder','orchestrator']}}}});
  parent('top','orchestrator');
  assert.equal(open('top','a','builder').state,'opened');
  assert.throws(()=>open('top','b','builder'),/Limit panes.max_concurrent=1 reached/);
  assert.throws(()=>open('top','c','reviewer'),/Limit roles.orchestrator.children: role reviewer is not a permitted child role/);
  db.prepare("UPDATE pane_tasks SET state='exited' WHERE task='a'").run();
  parent('mid','orchestrator','top');
  assert.equal(open('mid','d','builder').state,'opened');
  parent('low','orchestrator','mid');
  assert.throws(()=>open('low','e','builder'),/Limit panes.max_depth=2 reached: a child here would be at depth 3/);
  assert.equal(db.prepare('SELECT COUNT(*) AS n FROM pane_tasks').get().n,2);
  assert.deepEqual(events().map(e=>[e.parent,e.task,e.kind]),[['top','b','refused'],['top','c','refused'],['low','e','refused']]);
});

test('max_concurrent counts every pane under the root session, not per orchestrator',t=>{
  const {parent,open,events}=setup(t,{work:{panes:{max_concurrent:2,max_depth:2},roles:{orchestrator:{children:['builder']}}}});
  parent('top','orchestrator');
  parent('mid','orchestrator','top');
  parent('other','orchestrator');
  assert.equal(open('top','a','builder').state,'opened');
  assert.equal(open('mid','b','builder').state,'opened');
  assert.throws(()=>open('top','c','builder'),/Limit panes.max_concurrent=2 reached: 2 delegated panes are already active in this session tree/);
  assert.throws(()=>open('mid','d','builder'),/Limit panes.max_concurrent=2 reached/);
  assert.equal(open('other','e','builder').state,'opened');
  assert.deepEqual(events().map(e=>[e.parent,e.task,e.kind]),[['top','c','refused'],['mid','d','refused']]);
});

test('a delegated non-orchestrator role without children may open nothing',t=>{
  const {parent,open}=setup(t);
  parent('top','orchestrator');
  parent('mid','builder','top');
  assert.throws(()=>open('mid','x','builder'),/allowed: none/);
});

test('stagger waits for cache usage of the previous pane, or the timeout',async t=>{
  const {db,parent,open,events}=setup(t);
  parent('top','orchestrator');
  const first=open('top','a'), second=open('top','b'), third=open('top','c');
  db.exec('CREATE TABLE calls(session TEXT, cache_read INTEGER, cache_write INTEGER)');
  const job=c=>({profile:'work',parent:'top',...db.prepare('SELECT child,task FROM pane_tasks WHERE child=?').get(c.child)});
  assert.equal(await staggerLaunch(db,job(first),60),null);
  let pauses=0;
  const pause=async()=>{if(++pauses===3)db.prepare('INSERT INTO calls VALUES(?,0,50)').run(first.child);};
  const waited=await staggerLaunch(db,job(second),60,pause);
  assert.equal(waited.reason,'cache');
  assert.equal(pauses,3);
  const timedOut=await staggerLaunch(db,job(third),0.05,ms=>new Promise(done=>setTimeout(done,10)));
  assert.equal(timedOut.reason,'timeout');
  assert.equal(await staggerLaunch(db,job(third),0),null);
  db.prepare("UPDATE pane_tasks SET state='exited' WHERE child=?").run(second.child);
  assert.equal((await staggerLaunch(db,job(third),60)).reason,'previous ended');
  assert.deepEqual(events().map(e=>[e.task,e.kind,JSON.parse(e.detail).reason]),[['b','staggered','cache'],['c','staggered','timeout'],['c','staggered','previous ended']]);
});
