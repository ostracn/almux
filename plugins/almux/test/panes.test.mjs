import test from 'node:test';
import assert from 'node:assert/strict';
import {mkdtempSync,rmSync,writeFileSync,readFileSync,realpathSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {fileURLToPath,pathToFileURL} from 'node:url';
import {spawnSync} from 'node:child_process';
import {roleCatalog} from '../catalog.mjs';
import {openMailbox} from '../store.mjs';
import {initPanes,registerParent,dispatchPane,claimPane,allocateWorktree,runGit} from '../panes.mjs';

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
    const catalog=roleCatalog(db,{profile:'work',role,session:'previous'},()=>{});
    catalog.approve(catalog.catalog_revise({
      base:0,reason:'Remember output format',evidence:'Owner corrected the format',
      changes:[{path:'formats/review.txt',content:'Report observed failures first.'}]
    }));
  }
  let splits=0;
  const options={home,script,expect:process.cwd(),git:()=>{throw new Error('not a repo');},muxCall:(binary,args)=>{
    assert.equal(binary,mux);
    if(args[0]==='show-options')return JSON.stringify(['work','parent']);
    splits++;
    assert.deepEqual(args.slice(0,10),['split-window','-d','-P','-F','#{pane_id}','-t','%3','-c',options.expect,'--']);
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
    cp.spawnSync=(cmd,args,options)=>{if(args[0]==='set-option')writeFileSync(process.env.CAPTURE+'.marker',JSON.stringify(args));if(cmd==='claude')writeFileSync(process.env.CAPTURE,JSON.stringify({args,format:options.env.ALMUX_ROLE==='reviewer'?readFileSync(join(args[args.lastIndexOf('--plugin-dir')+1],'formats/review.txt'),'utf8'):null,role:options.env.ALMUX_ROLE,parent:options.env.ALMUX_PARENT_SESSION,profile:options.env.CLAUDE_CONFIG_DIR,url:options.env.ANTHROPIC_BASE_URL}));return {status:0,stdout:''};};syncBuiltinESMExports();`);
  const launched=spawnSync(process.execPath,['--import',pathToFileURL(shim).href,script,'pane-child',job.child,home],{encoding:'utf8',env:{...process.env,CAPTURE:capture,TMUX_PANE:'%4',ALMUX_PROFILE:'',CLAUDE_CONFIG_DIR:''}});
  assert.equal(launched.status,0,launched.stderr);
  const child=JSON.parse(readFileSync(capture));
  assert.deepEqual(child.args.slice(-2),['--',prompt]);
  assert.deepEqual(child.args.slice(0,2),['--session-id',job.child]);
  assert.deepEqual([child.role,child.parent,child.profile,child.url],[role,'parent',home,'http://127.0.0.1:7878']);
  assert.equal(child.format,role==='reviewer'?'Report observed failures first.':null);
  // The pane process does not inherit the orchestrator's profile: the child must still register under job.profile.
  assert.deepEqual(JSON.parse(readFileSync(capture+'.marker')).slice(-1),[JSON.stringify(['work',job.child])]);
  assert.deepEqual({...db.prepare('SELECT profile,pane FROM mailbox_sessions WHERE session=?').get(job.child)},{profile:'work',pane:null});
  // A fresh delegated child never registers as an orchestrator, so it cannot open grandchildren.
  assert.equal(db.prepare('SELECT 1 FROM pane_orchestrators WHERE session=?').get(job.child),undefined);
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

test('a parent may have at most four active delegated panes',t=>{
  const home=mkdtempSync(join(tmpdir(),'almux pane limit '));
  const db=openMailbox(home);
  t.after(()=>{db.close();rmSync(home,{force:true,recursive:true});});
  initPanes(db);
  db.prepare('INSERT INTO mailbox_sessions VALUES(?,?,?,?)').run('work','parent','%3','tmux');
  registerParent(db,{profile:'work',session:'parent',feature:'f'},home,false,{});
  let n=10;
  const options={home,script,git:()=>{throw new Error('not a repo');},muxCall:(binary,args)=>args[0]==='show-options'?JSON.stringify(['work','parent']):'%'+(n++)};
  const open=task=>dispatchPane(db,{profile:'work',parent:'parent',prompt:'do '+task,task},options);
  const jobs=['a','b','c','d'].map(open);
  assert.throws(()=>open('e'),/panes.max_concurrent=4 reached/);
  // Every active state counts; a finished child frees a slot.
  const setState=db.prepare('UPDATE pane_tasks SET state=? WHERE child=?');
  setState.run('starting',jobs[0].child);
  assert.throws(()=>open('e'),/panes.max_concurrent=4 reached/);
  setState.run('exited',jobs[1].child);
  assert.equal(open('e').state,'opened');
  assert.throws(()=>open('f'),/panes.max_concurrent=4 reached/);
  setState.run('failed',jobs[2].child);
  assert.equal(open('f').state,'opened');
});

test('each child gets its own worktree in <repo>-wt named after its branch',t=>{
  const root=mkdtempSync(join(tmpdir(),'almux wt '));
  t.after(()=>rmSync(root,{force:true,recursive:true}));
  const repo=join(root,'proj');
  const git=(...a)=>{const r=spawnSync('git',['-C',repo,...a],{encoding:'utf8'});assert.equal(r.status,0,r.stderr);return r.stdout.trim();};
  spawnSync('git',['init','-q',repo]);
  git('-c','user.name=t','-c','user.email=t@t','commit','-q','--allow-empty','-m','init');
  const tree=allocateWorktree(repo,'fix-login');
  assert.equal(tree.branch,'pane/fix-login');
  assert.equal(realpathSync.native(tree.cwd),realpathSync.native(join(root,'proj-wt','pane-fix-login')));
  assert.equal(spawnSync('git',['-C',tree.cwd,'branch','--show-current'],{encoding:'utf8'}).stdout.trim(),'pane/fix-login');
  // From inside a worktree the folder still sits beside the main checkout.
  assert.equal(realpathSync.native(allocateWorktree(tree.cwd,'second').cwd),realpathSync.native(join(root,'proj-wt','pane-second')));
  assert.throws(()=>allocateWorktree(repo,'fix-login'),/already exists/);
  assert.deepEqual(allocateWorktree(root,'x'),{cwd:root});
  // A submodule's worktrees sit beside the submodule checkout, not in the superproject's .git.
  const sup=join(root,'super');
  spawnSync('git',['init','-q',sup]);
  const sub=spawnSync('git',['-C',sup,'-c','protocol.file.allow=always','submodule','add','-q',repo,'lib'],{encoding:'utf8'});
  assert.equal(sub.status,0,sub.stderr);
  const inner=allocateWorktree(join(sup,'lib'),'inner').cwd; assert.ok(!inner.includes('.git'),inner);
  assert.equal(realpathSync.native(inner),realpathSync.native(join(sup,'lib-wt','pane-inner')));
});

test('dispatch launches the child in its worktree and fails the task when allocation fails',t=>{
  const home=mkdtempSync(join(tmpdir(),'almux pane wt '));
  const db=openMailbox(home);
  t.after(()=>{db.close();rmSync(home,{force:true,recursive:true});});
  initPanes(db);
  db.prepare('INSERT INTO mailbox_sessions VALUES(?,?,?,?)').run('work','parent','%3','tmux');
  registerParent(db,{profile:'work',session:'parent',feature:'f'},home,false,{});
  let dir;
  const muxCall=(b,args)=>{if(args[0]==='show-options')return JSON.stringify(['work','parent']);dir=args[args.indexOf('-c')+1];return '%5';};
  const git=(cwd,args)=>{if(args[0]==='rev-parse')return '/src/proj/.git';if(args[3]==='pane/bad')throw new Error('branch exists');return '';};
  const job=dispatchPane(db,{profile:'work',parent:'parent',prompt:'p',task:'ok'},{home,script,muxCall,git});
  assert.equal(job.state,'opened');
  assert.equal(dir,join('/src','proj-wt','pane-ok'));
  assert.equal(claimPane(db,job.child).cwd,dir);
  const bad=dispatchPane(db,{profile:'work',parent:'parent',prompt:'p',task:'bad'},{home,script,muxCall,git});
  assert.equal(bad.state,'failed'); assert.match(bad.error,/Worktree: branch exists/);
});

test('a git call that outlives the dispatch budget fails the task instead of hanging',t=>{
  const home=mkdtempSync(join(tmpdir(),'almux pane slow '));
  const db=openMailbox(home);
  t.after(()=>{db.close();rmSync(home,{force:true,recursive:true});});
  initPanes(db);
  db.prepare('INSERT INTO mailbox_sessions VALUES(?,?,?,?)').run('work','parent','%3','tmux');
  registerParent(db,{profile:'work',session:'parent',feature:'f'},home,false,{});
  const muxCall=(b,args)=>args[0]==='show-options'?JSON.stringify(['work','parent']):'%5';
  const job=dispatchPane(db,{profile:'work',parent:'parent',prompt:'p',task:'slow'},{home,script,muxCall,git:(cwd,args)=>{if(args[0]==='rev-parse')return '/src/proj/.git';throw new Error('git timed out');}});
  assert.equal(job.state,'failed'); assert.match(job.error,/timed out/);
});

test('runGit stops at the shared deadline and says so',()=>{
  assert.throws(()=>runGit(process.cwd(),['--version'],Date.now()-1),/git timed out/);
  assert.throws(()=>runGit(process.cwd(),['--version'],Date.now()+1),/git timed out/);
  assert.match(runGit(process.cwd(),['--version']),/git version/);
});


test('the MCP server offers open_pane only to a registered parent, never to a delegated child',()=>{
  const home=mkdtempSync(join(tmpdir(),'almux roles '));
  try {
    const db=openMailbox(home);
    try {
      initPanes(db);
      db.prepare('INSERT INTO mailbox_sessions VALUES(?,?,?,?)').run('work','parent','%3','tmux');
      registerParent(db,{profile:'work',session:'parent',feature:'f'},home,false,{});
      db.prepare('INSERT INTO mailbox_sessions VALUES(?,?,?,?)').run('work','child','%4','tmux');
    } finally {db.close();}
    const tools=(session,extra={})=>{
      const input=[{jsonrpc:'2.0',id:1,method:'initialize',params:{protocolVersion:'2025-06-18'}},{jsonrpc:'2.0',method:'notifications/initialized'},{jsonrpc:'2.0',id:2,method:'tools/list',params:{}}].map(m=>JSON.stringify(m)).join('\n')+'\n';
      const env={...process.env,ALMUX_HOME:home,ALMUX_SESSION_ID:session,ALMUX_PROFILE:'work',...extra};
      delete env.ALMUX_ROLE;
      const r=spawnSync(process.execPath,[script,'mcp'],{input,encoding:'utf8',env});
      assert.equal(r.status,0,r.stderr);
      return r.stdout.trim().split('\n').map(l=>JSON.parse(l)).find(m=>m.id===2).result.tools.map(t=>t.name);
    };
    assert.ok(tools('parent').includes('open_pane'));
    assert.equal(tools('child',{ALMUX_PARENT_SESSION:'parent'}).includes('open_pane'),false);
    assert.equal(tools('stranger').includes('open_pane'),false);
  } finally { rmSync(home,{force:true,recursive:true}); }
});
