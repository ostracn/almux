import test from 'node:test';
import assert from 'node:assert/strict';
import {mkdtempSync,rmSync,writeFileSync,readFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {fileURLToPath,pathToFileURL} from 'node:url';
import {spawnSync} from 'node:child_process';
import {roleCatalog} from '../catalog.mjs';
import {openMailbox} from '../store.mjs';
import {initPanes,registerParent,dispatchPane,claimPane} from '../panes.mjs';

const script=fileURLToPath(new URL('../mailbox.mjs',import.meta.url));
for(const mux of ['tmux','psmux']) test(mux+' split, retry and interactive Claude argv',t=>{
  const home=mkdtempSync(join(tmpdir(),'almux pane '));
  const db=openMailbox(home);
  t.after(()=>{db.close();rmSync(home,{force:true,recursive:true});});
  initPanes(db);
  const ctx={profile:'work',session:'parent',feature:'feature A'};
  db.prepare('INSERT INTO mailbox_sessions VALUES(?,?,?,?)').run('work','parent','%3',mux);
  registerParent(db,ctx,home,false,{});
  const prompt='--help\nquoted "words" & $HOME; echo hidden';
  const role=mux==='tmux'?'generic':'reviewer';
  const req={profile:'work',parent:'parent',prompt,task:'review',...(role==='generic'?{}:{role})};
  if(role==='reviewer'){
    roleCatalog(db,{profile:'work',role,session:'previous'},()=>{}).catalog_revise({
      base:0,reason:'Remember output format',evidence:'Owner corrected the format',
      changes:[{path:'formats/review.txt',content:'Report observed failures first.'}]
    });
  }
  let splits=0;
  const options={home,script,muxCall:(binary,args)=>{
    assert.equal(binary,mux);
    if(args[0]==='show-options')return JSON.stringify(['work','parent']);
    splits++;
    assert.deepEqual(args.slice(0,10),['split-window','-d','-P','-F','#{pane_id}','-t','%3','-c',process.cwd(),'--']);
    assert.equal(args.includes(prompt),false);
    return '%4';
  }};
  const job=dispatchPane(db,req,options);
  assert.equal(job.pane,'%4');
  assert.deepEqual(dispatchPane(db,req,options),job);
  assert.throws(()=>dispatchPane(db,{...req,prompt:'changed'},options),/different prompt/);
  assert.equal(splits,1);
  assert.throws(()=>dispatchPane(db,{...req,parent:'unknown'},options),/orchestrator/i);
  assert.throws(()=>dispatchPane(db,req,{...options,muxCall:()=>''}),/reassigned/);

  // Capture the child process boundary without needing a running mux or a model call.
  writeFileSync(join(home,'serve.json'),JSON.stringify({port:7878,key:'local-test'}));
  const capture=join(home,'capture.json');
  const shim=join(home,'capture.mjs');
  writeFileSync(shim,`import cp from 'node:child_process';import {syncBuiltinESMExports} from 'node:module';import {writeFileSync,readFileSync} from 'node:fs';import {join} from 'node:path';
    cp.spawnSync=(cmd,args,options)=>{if(cmd==='claude')writeFileSync(process.env.CAPTURE,JSON.stringify({args,format:options.env.ALMUX_ROLE==='reviewer'?readFileSync(join(args[args.lastIndexOf('--plugin-dir')+1],'formats/review.txt'),'utf8'):null,role:options.env.ALMUX_ROLE,parent:options.env.ALMUX_PARENT_SESSION,profile:options.env.CLAUDE_CONFIG_DIR,url:options.env.ANTHROPIC_BASE_URL}));return {status:0,stdout:''};};syncBuiltinESMExports();`);
  const launched=spawnSync(process.execPath,['--import',pathToFileURL(shim).href,script,'pane-child',job.child,home],{encoding:'utf8',env:{...process.env,CAPTURE:capture,TMUX_PANE:'%4'}});
  assert.equal(launched.status,0,launched.stderr);
  const child=JSON.parse(readFileSync(capture));
  assert.deepEqual(child.args.slice(-2),['--',prompt]);
  assert.deepEqual(child.args.slice(0,2),['--session-id',job.child]);
  assert.deepEqual([child.role,child.parent,child.profile,child.url],[role,'parent',home,'http://127.0.0.1:7878']);
  assert.equal(child.format,role==='reviewer'?'Report observed failures first.':null);
  assert.throws(()=>claimPane(db,job.child),/already claimed/);
  assert.equal(dispatchPane(db,req,options).state,'exited');
});

test('ordinary pane launch exposes autonomous delegation via MCP; resumed child stays a worker',t=>{
  const home=mkdtempSync(join(tmpdir(),'almux delegation '));
  t.after(()=>rmSync(home,{force:true,recursive:true}));
  const shim=join(home,'client.mjs');
  writeFileSync(shim,`import cp from 'node:child_process';import {syncBuiltinESMExports} from 'node:module';
    const spawn=cp.spawnSync;
    cp.spawnSync=(binary,args,options)=>{
      if(binary!=='claude')return {status:0,stdout:''};
      const server=JSON.parse(args[args.indexOf('--mcp-config')+1]).mcpServers['almux-mailbox'];
      const input=['initialize','tools/list'].map((method,i)=>JSON.stringify({jsonrpc:'2.0',id:i+1,method,params:{}})).join('\\n')+'\\n';
      const result=spawn(server.command,server.args,{env:options.env,input,encoding:'utf8'});
      process.stdout.write(result.stdout);
      return result;
    };syncBuiltinESMExports();`);
  const env={...process.env,ALMUX_HOME:home,ALMUX_PROFILE:'work',TMUX_PANE:'%1',ALMUX_MUX:'tmux'};
  delete env.ALMUX_ROLE;
  delete env.ALMUX_PARENT_SESSION;
  const launch=(args=[])=>{
    const r=spawnSync(process.execPath,['--import',pathToFileURL(shim).href,script,'run',...args],{env,encoding:'utf8'});
    assert.equal(r.status,0,r.stderr);
    return r.stdout.trim().split('\n').map(line=>JSON.parse(line).result);
  };
  const [init,list]=launch();
  assert.match(init.instructions,/call open_pane yourself/);
  assert.ok(list.tools.some(tool=>tool.name==='open_pane'));
  const child='11111111-1111-4111-8111-111111111111';
  const db=openMailbox(home);
  try {
    db.prepare("INSERT INTO pane_tasks(child,profile,parent,task,prompt_hash,context,state) VALUES(?,'work','parent','review','hash','{}','exited')").run(child);
  } finally {db.close();}
  const [worker,workerList]=launch(['--resume',child]);
  assert.doesNotMatch(worker.instructions,/call open_pane yourself/);
  assert.ok(!workerList.tools.some(tool=>tool.name==='open_pane'));
});
