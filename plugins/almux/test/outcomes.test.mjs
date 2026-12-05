import test from 'node:test';
import assert from 'node:assert/strict';
import {spawnSync} from 'node:child_process';
import {mkdtempSync,rmSync} from 'node:fs';
import {join} from 'node:path';
import {tmpdir} from 'node:os';
import {fileURLToPath} from 'node:url';
import {openMailbox} from '../store.mjs';
import {initPanes} from '../panes.mjs';
import {finishWorker} from '../workers.mjs';
import {reviewWorker} from '../outcomes.mjs';
import {roleCatalog} from '../catalog.mjs';

test('observed failure, rejected result and correction reach the correct role; only passing revisions address evidence',t=>{
  const home=mkdtempSync(join(tmpdir(),'almux-outcomes-'));
  const db=openMailbox(home);
  t.after(()=>{db.close();rmSync(home,{recursive:true,force:true});});
  initPanes(db);
  const ctx={profile:'work',session:'child',role:'builder'};
  const role=roleCatalog(db,ctx,()=>{});
  role.launch('child');
  const hook=fileURLToPath(new URL('../hooks/record-failure.mjs',import.meta.url));
  for(const interrupt of [true,false,false]){
    const r=spawnSync(process.execPath,[hook],{encoding:'utf8',env:{...process.env,ALMUX_HOME:home,ALMUX_ROLE:'builder',ALMUX_PROFILE:'work',ALMUX_SESSION_ID:'child'},
      input:JSON.stringify({hook_event_name:'PostToolUseFailure',session_id:'child',tool_name:'Bash',tool_use_id:'call-1',is_interrupt:interrupt,error:'Exit code 7\nprivate output',tool_input:{command:'private input'}})});
    assert.equal(r.status,0,r.stderr);
  }
  const [failure]=role.catalog_outcomes();
  assert.equal(role.catalog_outcomes().length,1);
  assert.equal(failure.evidence.exitCode,7);
  assert.equal(failure.observed_revision,0);
  assert.ok(!JSON.stringify(failure).includes('private'));
  db.prepare("INSERT INTO pane_tasks(child,profile,parent,task,prompt_hash,context,state) VALUES('child','work','parent','fix','abc',?,'starting')").run(JSON.stringify({role:'builder',cwd:process.cwd()}));
  finishWorker(db,'work','child','failed','Regression','test failed');
  const review={child:'child',verdict:'rejected',reason:'Missed the empty input case'};
  assert.throws(()=>reviewWorker(db,{profile:'work',session:'stranger'},review));
  reviewWorker(db,{profile:'work',session:'parent'},review);
  reviewWorker(db,{profile:'work',session:'parent'},review);
  role.catalog_feedback({lesson:'Cover empty input',evidence:'Owner correction'});
  assert.equal(role.catalog_outcomes().length,4);
  const edit={base:0,outcome_ids:[failure.id],reason:'Handle status 7',evidence:'Replay original event',changes:[{path:'checks/verify.mjs',content:'process.exit(1)'}]};
  assert.throws(()=>role.catalog_revise(edit),/check failed/);
  assert.equal(role.catalog_inspect().active,0);
  edit.changes[0].content="import fs from 'node:fs';import assert from 'node:assert/strict';const [r]=JSON.parse(fs.readFileSync(0));assert.equal(r.evidence.exitCode,7);";
  assert.throws(()=>roleCatalog(db,{...ctx,profile:'personal'},()=>{}).catalog_revise(edit),/unavailable/);
  role.catalog_revise(edit);
  assert.equal(role.catalog_outcomes().find(r=>r.id===failure.id).addressed_revision,1);
});
