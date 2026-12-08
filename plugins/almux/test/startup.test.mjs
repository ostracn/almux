import test from 'node:test';
import assert from 'node:assert/strict';
import {mkdtempSync,writeFileSync,rmSync,mkdirSync,existsSync,readFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {pathToFileURL,fileURLToPath} from 'node:url';
import {spawnSync} from 'node:child_process';
import {openMailbox} from '../store.mjs';
import {prepareSettings,pythonCommand} from '../startup.mjs';
import {roleCatalog} from '../catalog.mjs';
import {initPanes,registerParent,dispatchPane} from '../panes.mjs';

test('primary, delegated and resumed Claude launches use the selected profile and pinned role startup',t=>{
  const home=mkdtempSync(join(tmpdir(),'almux startup '));
  const db=openMailbox(home);
  initPanes(db);
  t.after(()=>{db.close();rmSync(home,{recursive:true,force:true});});
  const roles={lead:{settings:{model:'lead-model'},memory:true},reviewer:{settings:{model:'review-model'}}};
  const save=()=>writeFileSync(join(home,'profiles.json'),JSON.stringify({work:{configDir:home,defaults:{settings:{language:'English'}},roles}}));
  save();
  writeFileSync(join(home,'serve.json'),JSON.stringify({port:7878,key:'test-key'}));
  const shim=join(home,'shim.mjs');
  writeFileSync(shim,`import cp from 'node:child_process';import {syncBuiltinESMExports} from 'node:module';import {createHash} from 'node:crypto';
    globalThis.fetch=async(url,opt)=>new Response(JSON.stringify({upstreamHash:createHash('sha256').update('https://api.anthropic.com').digest('hex'),
      proof:createHash('sha256').update('almux-startup-v1/'+opt.headers['x-almux-challenge']+'/test-key').digest('hex')}));
    cp.spawnSync=(cmd,args,{env})=>{if(cmd==='claude')console.log(JSON.stringify({args,dir:env.CLAUDE_CONFIG_DIR,headers:env.ANTHROPIC_CUSTOM_HEADERS,
      session:env.ALMUX_SESSION_ID,parent:env.ALMUX_PARENT_SESSION}));return {status:0,stdout:''};};syncBuiltinESMExports();`);
  const script=fileURLToPath(new URL('../mailbox.mjs',import.meta.url));
  function launch(...args) {
    const env={...process.env,ALMUX_HOME:home,ALMUX_PROFILE:'work',ALMUX_MUX:'tmux',TMUX_PANE:'%1',ANTHROPIC_CUSTOM_HEADERS:'example: unchanged'};
    delete env.ANTHROPIC_BASE_URL;
    const child=spawnSync(process.execPath,['--import',pathToFileURL(shim).href,script,...args],{env,encoding:'utf8'});
    assert.equal(child.status,0,child.stderr);
    const result=JSON.parse(child.stdout);
    const at=result.args.indexOf('--settings');
    result.settings=at<0?{}:JSON.parse(result.args[at+1]);
    return result;
  }
  const lead=launch('profile-run','work','lead','--','original prompt');
  assert.equal(lead.dir,home);
  assert.equal(lead.args[lead.args.indexOf('--plugin-dir')+1],fileURLToPath(new URL('..',import.meta.url)).replace(/[\\/]$/,''));
  assert.ok(JSON.parse(lead.args[lead.args.indexOf('--mcp-config')+1]).mcpServers['almux-mailbox']);
  assert.equal(lead.args.at(-1),'original prompt');
  assert.equal(lead.settings.model,'lead-model');
  assert.ok(lead.settings.hooks.SessionStart.length);
  assert.match(lead.headers,/example: unchanged\nx-almux-startup: /);
  const bare=launch('profile-run','default','orchestrator');
  assert.ok(bare.args.includes('--plugin-dir'));
  assert.ok(JSON.parse(bare.args[bare.args.indexOf('--mcp-config')+1]).mcpServers['almux-mailbox']);
  roles.lead.settings.model='later-model'; save();
  const resumed=launch('profile-run','work','lead','--resume',lead.session);
  assert.deepEqual(resumed.settings,lead.settings);
  assert.equal(resumed.headers,lead.headers);
  const reviewer=roleCatalog(db,{profile:'work',role:'reviewer'},()=>{});
  const {proposal}=reviewer.catalog_revise({
    base:0,reason:'Include observed failures',evidence:'review feedback',changes:[
      {path:'startup.json',content:JSON.stringify({instructions:'Report observed failures.'})}]});
  reviewer.approve({proposal});
  const parent={profile:'work',session:lead.session,feature:'one'};
  db.prepare('UPDATE mailbox_sessions SET mux=?,pane=? WHERE profile=? AND session=?').run('tmux','%1','work',lead.session);
  registerParent(db,parent,home,false,{});
  const job=dispatchPane(db,{profile:'work',parent:lead.session,role:'reviewer',task:'review',prompt:'Inspect the diff'},
    {home,script,git:()=>{throw new Error('not a repo');},muxCall:(_mux,args)=>args[0]==='show-options'?JSON.stringify(['work',lead.session]):'%2'});
  const child=launch('pane-child',job.child,home);
  assert.equal(child.parent,lead.session);
  const resumedChild=launch('profile-run','work','reviewer','--resume',job.child);
  assert.equal(resumedChild.parent,lead.session);
  assert.equal(resumedChild.headers,child.headers);
  const mailboxResume=launch('run','--resume',job.child);
  assert.equal(mailboxResume.parent,lead.session);
  assert.equal(mailboxResume.headers,child.headers);
  assert.equal(child.settings.model,'review-model');
  assert.equal(child.args[child.args.indexOf('--append-system-prompt')+1],'Report observed failures.');
  assert.equal(child.settings.language,'English');
  assert.equal(child.settings.hooks,undefined);
  assert.notEqual(child.headers,lead.headers);
  assert.equal(launch('profile-run','work','lead').settings.model,'later-model');
});


test('profile filters retain unrelated settings and hooks and leave the source profile intact',t=>{
  const source=mkdtempSync(join(tmpdir(),'almux source '));
  t.after(()=>rmSync(source,{recursive:true,force:true}));
  const hooks={SessionStart:[{hooks:[{command:'skip-me'},{command:'keep-me'}]}]};
  const original=JSON.stringify({hooks,language:'English',enabledPlugins:{'keep@local':true}});
  writeFileSync(join(source,'settings.json'),original);
  mkdirSync(join(source,'skills','enabled'),{recursive:true});
  mkdirSync(join(source,'skills','disabled'),{recursive:true});
  const flags=[];
  const {settings,root}=prepareSettings({configDir:source,filter:{off_plugins:['skip@local'],off_hooks:['skip-me'],off_skills:['disabled']},
    settings:{model:'role-model'}},process.env,flags,[]);
  t.after(()=>rmSync(root,{recursive:true,force:true}));
  assert.equal(settings.language,'English');
  assert.equal(settings.model,'role-model');
  assert.deepEqual(settings.hooks.SessionStart[0].hooks,[{command:'keep-me'}]);
  assert.deepEqual(settings.enabledPlugins,{'keep@local':true,'skip@local':false});
  assert.ok(existsSync(join(root,'.claude','skills','enabled')));
  assert.ok(!existsSync(join(root,'.claude','skills','disabled')));
  assert.equal(readFileSync(join(source,'settings.json'),'utf8'),original);
});

test('the Python command defaults to the name the platform installs and ALMUX_PYTHON overrides it',()=>{
  assert.equal(pythonCommand({}),process.platform==='win32'?'python':'python3');
  assert.equal(pythonCommand({ALMUX_PYTHON:'/opt/py'}),'/opt/py');
});
