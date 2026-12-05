import assert from 'node:assert/strict';
import { once } from 'node:events';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { spawn, spawnSync } from 'node:child_process';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';
import test from 'node:test';
import { mailbox, openMailbox } from '../store.mjs';

const script=fileURLToPath(new URL('../mailbox.mjs',import.meta.url));
function fixture(t){
  const home=mkdtempSync(join(tmpdir(),'almux-mail-'));
  t.after(()=>rmSync(home,{recursive:true,force:true}));
  return home;
}
function cli(home,session,command,input={},profile='work'){
  const result=spawnSync(process.execPath,[script,command,JSON.stringify(input)],{encoding:'utf8',
    env:{...process.env,ALMUX_HOME:home,ALMUX_SESSION_ID:session,ALMUX_PROFILE:profile}});
  assert.equal(result.status,0,result.stderr);
  return command==='statusline'?result.stdout.trim():JSON.parse(result.stdout);
}
test('blockers are distinct sessions, profile-scoped and independent of updates or agent questions',t=>{
  const home=fixture(t), db=openMailbox(home);
  try {
    const actor=(session,profile='work')=>mailbox(db,{session,profile,role:'builder',feature:'inbox'});
    const register=db.prepare('INSERT INTO mailbox_sessions(profile,session) VALUES(?,?)');
    register.run('work','peer');
    const a=actor('worker'), owner=actor('owner-pane'), peer=actor('peer');
    const first=a.post({body:'First?'}), second=a.post({body:'Second?'});
    const update=a.post({body:'Progress',kind:'update'});
    const delegated=a.post({body:'Verify?',recipient:'peer'});
    const privateItem=actor('worker','personal').post({body:'Different profile?'});
    assert.equal(owner.count(),1);
    assert.equal(owner.inbox().length,4);
    assert.equal(owner.inbox({allProfiles:true}).length,5);
    assert.throws(()=>owner.reply({id:privateItem.id,answer:'yes'}));
    assert.throws(()=>owner.reply({id:delegated.id,answer:'yes'}));
    peer.reply({id:delegated.id,answer:'verified'});
    owner.read(update);
    owner.reply({...first,answer:'yes'});
    assert.equal(owner.count(),1);
    owner.reply({...second,answer:'no'});
    assert.equal(owner.count(),0);
    assert.deepEqual(owner.inbox(),[]);
    assert.equal(a.pending().length,3);
    assert.throws(()=>peer.ack(first));
  }finally{db.close();}
});
test('closed pane recovers an answer; live MCP wakes once, ack survives a second restart', {timeout:15000}, async t=>{
  const home=fixture(t);
  const {id}=cli(home,'builder','post',{body:'Ship?'});
  assert.equal(cli(home,'lead','statusline'),'Inbox: 1 blocked');
  cli(home,'lead','reply',{id,answer:'Ship it'});
  cli(home,'lead','reply',{id,answer:'Ship it'});
  assert.equal(cli(home,'lead','statusline'),'Inbox: 0 blocked');
  const child=spawn(process.execPath,[script,'mcp'],{env:{...process.env,ALMUX_HOME:home,
    ALMUX_SESSION_ID:'builder',ALMUX_PROFILE:'work',ALMUX_MAILBOX_LIVE:'1'},stdio:['pipe','pipe','pipe']});
  t.after(()=>child.kill());
  const lines=createInterface({input:child.stdout})[Symbol.asyncIterator]();
  const next=async()=>JSON.parse((await lines.next()).value);
  const send=(method,params,id)=>child.stdin.write(JSON.stringify({jsonrpc:'2.0',method,params,id})+'\n');
  send('initialize',{protocolVersion:'2025-06-18'},1);
  assert.ok((await next()).result.capabilities.experimental['claude/channel']);
  send('notifications/initialized',{});
  const wake=await next();
  assert.equal(wake.method,'notifications/claude/channel');
  assert.equal(wake.params.meta.ids,String(id));
  send('tools/list',{},2);
  assert.ok((await next()).result.tools.some(t=>t.name==='reply'));
  send('tools/call',{name:'pending',arguments:{}},3);
  assert.deepEqual(JSON.parse((await next()).result.content[0].text),[{id,body:'Ship?',answer:'Ship it'}]);
  send('tools/call',{name:'ack',arguments:{id}},4);
  assert.equal(JSON.parse((await next()).result.content[0].text).acknowledged,true);
  const done=once(child,'exit');
  child.stdin.end();
  assert.equal((await done)[0],0);
  assert.deepEqual(cli(home,'builder','pending'),[]);
  assert.deepEqual(cli(home,'builder','ack',{id}),{id,acknowledged:true});
});
