import assert from 'node:assert/strict';
import { once } from 'node:events';
import { chmodSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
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

const posix=process.platform!=='win32';
function fakeBin(t,home){
  // Stand-ins for tmux and claude that record their arguments.
  const bin=join(home,'bin'); mkdirSync(bin);
  const log=join(home,'calls.log');
  writeFileSync(join(bin,'tmux'),`#!/bin/sh
echo "tmux $*" >> "${log}"
if [ "$1" = show-options ]; then printf '%s' "$FAKE_MARKER"; fi
`); chmodSync(join(bin,'tmux'),0o755);
  writeFileSync(join(bin,'claude'),`#!/bin/sh
printf 'claude' >> "${log}"; for a in "$@"; do printf ' [%s]' "$a" >> "${log}"; done
echo " session=$ALMUX_SESSION_ID live=$ALMUX_MAILBOX_LIVE" >> "${log}"
exit "\${FAKE_CLAUDE_EXIT:-0}"
`); chmodSync(join(bin,'claude'),0o755);
  return {log,env:{PATH:bin+':'+process.env.PATH,ALMUX_MUX:'tmux'}};
}
function raw(home,args,env={}){
  return spawnSync(process.execPath,[script,...args],{encoding:'utf8',
    env:{...process.env,ALMUX_HOME:home,ALMUX_PROFILE:'work',TMUX_PANE:'',PSMUX_PANE:'',...env}});
}
test('focus refuses a session that never registered a pane',t=>{
  const home=fixture(t);
  const {id}=cli(home,'builder','post',{body:'Where?'});
  const r=raw(home,['focus',JSON.stringify({id})],{ALMUX_SESSION_ID:'lead'});
  assert.equal(r.status,1);
  assert.match(r.stderr,/no registered pane/);
  assert.equal(cli(home,'lead','statusline'),'Inbox: 1 blocked');
});
test('run validates the session and refuses session flags meant for claude',t=>{
  const home=fixture(t);
  let r=raw(home,['run','--resume','not-a-uuid']);
  assert.equal(r.status,1); assert.match(r.stderr,/Expected session UUID/);
  for(const flag of ['--resume','-c','--session-id=x','--continue','--fork-session']){
    r=raw(home,['run','--','-p',flag]);
    assert.equal(r.status,1,flag); assert.match(r.stderr,/mailbox run --resume/);
  }
  r=raw(home,['run','--bogus']);
  assert.equal(r.status,1); assert.match(r.stderr,/Unknown launch option/);
});
test('run registers the pane, passes mailbox flags to claude and releases the pane on exit',{skip:!posix && 'stand-in binaries are shell scripts'},t=>{
  const home=fixture(t); const {log,env}=fakeBin(t,home);
  const session='0f8fad5b-d9cb-469f-a165-70867728950e';
  const r=raw(home,['run','--resume',session,'--live','--statusline','--','-p','hi'],{...env,TMUX_PANE:'%7',FAKE_CLAUDE_EXIT:'3'});
  assert.equal(r.status,3,r.stderr);
  const calls=readFileSync(log,'utf8');
  assert.ok(calls.includes('tmux set-option -p -t %7 @almux_mailbox '+JSON.stringify(['work',session])),calls);
  const line=calls.split('\n').find(l=>l.startsWith('claude'));
  for(const part of ['[--resume] ['+session+']','[--plugin-dir]','[--mcp-config]','[--dangerously-load-development-channels] [server:almux-mailbox]','[--settings]','statusLine','[-p] [hi]','session='+session+' live=1'])
    assert.ok(line.includes(part),part+' missing from '+line);
  const db=openMailbox(home);
  try{ assert.deepEqual({...db.prepare('SELECT pane,mux FROM mailbox_sessions WHERE session=?').get(session)},{pane:null,mux:null}); }
  finally{db.close();}
});
test('run adds the alt hook when alt exists and leaves it out when disabled',{skip:!posix && 'stand-in binaries are shell scripts'},t=>{
  const home=fixture(t); const {log,env}=fakeBin(t,home);
  writeFileSync(join(home,'bin','alt'),'#!/bin/sh\necho "usage: alt hook <agent>"\n'); chmodSync(join(home,'bin','alt'),0o755);
  const session='2e8fad5b-d9cb-469f-a165-70867728950e';
  assert.equal(raw(home,['run','--resume',session,'--','-p','hi'],env).status,0);
  let line=readFileSync(log,'utf8').split('\n').find(l=>l.startsWith('claude'));
  assert.ok(line.includes('PostToolUse')&&line.includes('hook claude'),line);
  rmSync(log);
  assert.equal(raw(home,['run','--resume',session,'--','-p','hi'],{...env,ALMUX_ALT:'off'}).status,0);
  line=readFileSync(log,'utf8').split('\n').find(l=>l.startsWith('claude'));
  assert.ok(!line.includes('PostToolUse'),line);
});
test('focus selects the marked pane and refuses a reassigned one',{skip:!posix && 'stand-in binaries are shell scripts'},t=>{
  const home=fixture(t); const {log,env}=fakeBin(t,home);
  const session='1e8fad5b-d9cb-469f-a165-70867728950e';
  const db=openMailbox(home);
  db.prepare('INSERT INTO mailbox_sessions(profile,session,pane,mux) VALUES(?,?,?,?)').run('work',session,'%4','tmux'); db.close();
  const {id}=cli(home,session,'post',{body:'Look?'});
  let r=raw(home,['focus',JSON.stringify({id})],{...env,ALMUX_SESSION_ID:'lead',FAKE_MARKER:'["work","someone-else"]'});
  assert.equal(r.status,1); assert.match(r.stderr,/closed or reassigned/);
  assert.doesNotMatch(readFileSync(log,'utf8'),/select-pane/);
  r=raw(home,['focus',JSON.stringify({id})],{...env,ALMUX_SESSION_ID:'lead',FAKE_MARKER:JSON.stringify(['work',session])});
  assert.equal(r.status,0,r.stderr);
  assert.deepEqual(JSON.parse(r.stdout),{pane:'%4'});
  assert.match(readFileSync(log,'utf8'),/tmux select-pane -t %4/);
  assert.equal(cli(home,'lead','statusline'),'Inbox: 1 blocked');
});
