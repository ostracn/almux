import test from 'node:test';
import assert from 'node:assert/strict';
import {mkdtempSync,rmSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {openMailbox} from '../store.mjs';
import {recordIdentity,identityOf} from '../identity.mjs';

test('panes inherit the lead identity and features scope independently',t=>{
  const home=mkdtempSync(join(tmpdir(),'almux identity '));
  const db=openMailbox(home);
  t.after(()=>{db.close();rmSync(home,{force:true,recursive:true});});
  const at=(session,role,env)=>recordIdentity(db,{profile:'p',session,role,env,project:'/repo/'+session,configHome:'/cfg'});
  assert.deepEqual(at('lead-a','orchestrator',{ALMUX_FEATURE:'A',ALMUX_ATTEMPT:'2'}),
    {role:'orchestrator',session:'lead-a',parent:null,lead:'lead-a',feature:'A',attempt:2,profile:'p',project:'/repo/lead-a',config_home:'/cfg'});
  at('lead-b','orchestrator',{ALMUX_FEATURE:'B'});
  const child=at('child-a','builder',{ALMUX_PARENT_SESSION:'lead-a',ALMUX_FEATURE:'task-name'});
  assert.deepEqual([child.parent,child.lead,child.feature,child.attempt],['lead-a','lead-a','A',2]);
  const insp=at('insp-b','inspector',{ALMUX_LEAD_SESSION:'lead-b'});
  assert.deepEqual([insp.parent,insp.lead,insp.feature,insp.attempt],[null,'lead-b','B',1]);
  const grand=at('grand','inspector',{ALMUX_LEAD_SESSION:'child-a'});
  assert.deepEqual([grand.lead,grand.feature,grand.attempt],['lead-a','A',2]);
  assert.equal(at('lead-a','orchestrator',{ALMUX_FEATURE:'A',ALMUX_ATTEMPT:'3'}).attempt,3);
  assert.equal(at('lead-a','orchestrator',{}).attempt,3);
  assert.equal(at('child-a2','builder',{ALMUX_PARENT_SESSION:'lead-a'}).attempt,3);
  assert.equal(identityOf(db,'child-a').attempt,2);
  assert.equal(identityOf(db,'missing'),null);
});
