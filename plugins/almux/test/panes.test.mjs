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
