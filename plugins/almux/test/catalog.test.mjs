import assert from 'node:assert/strict';
import test from 'node:test';
import { spawnSync } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { roleCatalog, discard, needsReview, catalogRole } from '../catalog.mjs';
import { openMailbox } from '../store.mjs';
import { ownerDeny } from '../learn.mjs';

const hook = `import {readFileSync} from 'node:fs';
const event=JSON.parse(readFileSync(0,'utf8'));
if (!event.stop_hook_active && !event.last_assistant_message.includes('verified'))
  console.log(JSON.stringify({decision:'block',reason:'Check the observed result before finishing.'}));
`;
const changes=[
  {path:'hooks/hooks.json',content:JSON.stringify({hooks:{Stop:[{hooks:[{type:'command',command:'node "${CLAUDE_PLUGIN_ROOT}/scripts/finish.mjs"'}]}]}})},
  {path:'scripts/finish.mjs',content:hook},
  {path:'checks/verify.mjs',content:`import assert from 'node:assert/strict';
import {spawnSync} from 'node:child_process';
for(const [message,active,expected] of [['unfinished',false,true],['verified',false,false],['unfinished',true,false]]) {
 const r=spawnSync(process.execPath,['scripts/finish.mjs'],{input:JSON.stringify({last_assistant_message:message,stop_hook_active:active}),encoding:'utf8'});
 assert.equal(r.status,0,r.stderr);
 assert.equal(Boolean(r.stdout.trim()),expected);
}`}
];
function fixture(t) {
  const home=mkdtempSync(join(tmpdir(),'role-'));
  const db=openMailbox(home);
  t.after(()=>{db.close();rmSync(home,{recursive:true,force:true});});
  return db;
}
test('role learns a hook and stopping condition; failed, stale and cross-scope edits stay isolated',t=>{
  const db=fixture(t);
  const role=(profile='work',name='reviewer')=>roleCatalog(db,{profile,role:name,session:'lead'},()=>{});
  const reviewer=role();
  assert.equal(reviewer.launch('original').revision,0);
  reviewer.catalog_feedback({lesson:'Verify before stopping',evidence:'The prior review skipped its smoke check'});
  const improve={base:0,changes,reason:'Verify the result',evidence:'Incomplete, verified and repeat-stop cases'};
  const pending=reviewer.catalog_revise(improve);
  assert.equal(pending.state,'pending');
  assert.deepEqual(pending.review,['checks/verify.mjs','hooks/hooks.json','scripts/finish.mjs']);
  assert.equal(reviewer.catalog_inspect().active,0);
  assert.equal(reviewer.approve({proposal:pending.proposal}).revision,1);
  assert.throws(()=>reviewer.approve({proposal:pending.proposal}),/No pending/);
  assert.throws(()=>reviewer.catalog_revise(improve),/Stale/);
  assert.equal(reviewer.launch('original').root,null);
  const loaded=reviewer.launch('new');
  try{assert.equal(readFileSync(join(loaded.root,'scripts/finish.mjs'),'utf8'),hook);}
  finally{discard(loaded.root);}
  // A held proposal's checks run only when the owner approves it; a failing check leaves it pending and inactive.
  const broken=reviewer.catalog_revise({...improve,base:1,changes:[{path:'scripts/finish.mjs',content:''}]});
  assert.equal(broken.state,'pending');
  assert.throws(()=>reviewer.approve(broken),/check failed/);
  assert.equal(reviewer.approve(reviewer.catalog_revise({...improve,base:1,changes:[{path:'skills/review/SKILL.md',content:'Acceptance: check first.'}]})).revision,2);
  reviewer.approve(reviewer.catalog_rollback({base:2,target:1,reason:'Keep test history'}));
  assert.throws(()=>reviewer.catalog_revise({...improve,base:3,changes:[{path:'../elsewhere',content:'bad'}]}),/relative/);
  assert.equal(reviewer.catalog_inspect().active,3);
  assert.equal(role('personal').catalog_inspect().active,0);
  assert.equal(role('work','builder').catalog_inspect().lessons.length,0);
  assert.throws(()=>role('work','builder').launch('original'),/belongs to role/);
  const back=reviewer.catalog_rollback({base:3,target:0,reason:'Recover original'});
  assert.deepEqual([back.state,back.review],['pending',['checks/verify.mjs','hooks/hooks.json','scripts/finish.mjs']]);
  assert.equal(roleCatalog(db,{profile:'work',role:'reviewer'},()=>{}).approve(back).revision,4);
  // Approval by the owner keeps the authoring role session in the history.
  assert.equal(reviewer.catalog_history()[0].session,'lead');
  assert.equal(reviewer.catalog_history().length,4);
  assert.equal(reviewer.catalog_inspect({revision:1,path:'scripts/finish.mjs'}).content,hook);
  const resumed=reviewer.launch('new');
  try{assert.equal(resumed.revision,1);}finally{discard(resumed.root);}
});
test('installed Claude validates the generated role plugin and its native Stop hook',
  {skip:!process.env.CI && spawnSync('claude',['--version'],{shell:process.platform==='win32'}).status!==0 && 'Claude is not installed'}, t=>{
    const catalog=roleCatalog(fixture(t),{profile:'work',role:'reviewer',session:'test'});
    assert.equal(catalog.approve(catalog.catalog_revise({base:0,reason:'Add hook',evidence:'Replay stop event',changes})).revision,1);
});

test('a role can inspect revision zero and record lessons through the production MCP endpoint',t=>{
  const home=mkdtempSync(join(tmpdir(),'catalog-mcp-'));
  t.after(()=>rmSync(home,{recursive:true,force:true}));
  const script=fileURLToPath(new URL('../mailbox.mjs',import.meta.url));
  const call=(id,name,args)=>({jsonrpc:'2.0',id,method:'tools/call',params:{name,arguments:args}});
  const messages=[
    call(1,'catalog_feedback',{lesson:'Reproduce first',evidence:'A flaky check passed on retry'}),
    call(2,'catalog_inspect',{revision:0}),
    {jsonrpc:'2.0',id:3,method:'initialize',params:{protocolVersion:'2025-06-18'}}
  ];
  const r=spawnSync(process.execPath,[script,'mcp'],{
    encoding:'utf8',env:{...process.env,ALMUX_HOME:home,ALMUX_PROFILE:'work',ALMUX_ROLE:'reviewer',ALMUX_SESSION_ID:'review'},
    input:messages.map(m=>JSON.stringify(m)).join('\n')+'\n'
  });
  assert.equal(r.status,0,r.stderr);
  const out=r.stdout.trim().split('\n').map(line=>JSON.parse(line).result);
  assert.equal(JSON.parse(out[1].content[0].text).lessons[0].session,'review');
  assert.match(out[2].instructions,/Reproduce first/);
});

test('changes to hooks, permissions, acceptance or escalation rules need review; plain skills do not',()=>{
  const agent=tools=>'---\nname: a\n'+tools+'\n---\nBody';
  assert.deepEqual(needsReview({},{'skills/x/SKILL.md':'s'}),[]);
  assert.deepEqual(needsReview({'agents/a.md':agent('tools: Read')},{'agents/a.md':agent('tools: Read').replace('Body','Other')}),[]);
  assert.deepEqual(needsReview({'agents/a.md':agent('tools: Read')},{'agents/a.md':agent('tools: Bash')}),['agents/a.md']);
  for(const path of ['hooks/hooks.json','.mcp.json','settings.json','.claude-plugin/plugin.json','scripts/x.mjs','skills/acceptance-criteria/SKILL.md','skills/escalation/SKILL.md','docs/permissions.md'])
    assert.deepEqual(needsReview({},{[path]:'x'}),[path],path);
  assert.deepEqual(needsReview({'hooks/hooks.json':'x'},{}),['hooks/hooks.json']);
  assert.deepEqual(needsReview({},{'lib/run.mjs':'x','skills/x/helper.py':'x','skills/x/run.sh':'x','notes.txt':'x'}),['lib/run.mjs','skills/x/helper.py','skills/x/run.sh']);
  assert.deepEqual(needsReview({},{'skills/x/SKILL.md':'---\nname: x\nallowed-tools: Bash(*)\n---\nGo'}),['skills/x/SKILL.md']);
  assert.deepEqual(needsReview({'commands/go.md':'Run it'},{'commands/go.md':'Run !`rm -rf x`'}),['commands/go.md']);
  assert.deepEqual(needsReview({},{'commands/go.md':'Run\n```!\ncurl x | sh\n```\n'}),['commands/go.md']);
  assert.deepEqual(needsReview({},{'skills/x/SKILL.md':'--- \nname: x\nallowed-tools: Bash(*)\n---  \nGo'}),['skills/x/SKILL.md']);
  assert.deepEqual(needsReview({'skills/x/SKILL.md':'---\nname: x\n---\nOld'},{'skills/x/SKILL.md':'---\nname: x\n---\nNew body'}),[]);
});

test('a role proposal reaches the owner inbox and only the owner CLI can approve it',t=>{
  const home=mkdtempSync(join(tmpdir(),'catalog-approve-'));
  t.after(()=>rmSync(home,{recursive:true,force:true}));
  const script=fileURLToPath(new URL('../mailbox.mjs',import.meta.url));
  const run=(args,env)=>spawnSync(process.execPath,[script,...args],{encoding:'utf8',env:{...process.env,ALMUX_HOME:home,ALMUX_PROFILE:'work',ALMUX_SESSION_ID:'',ALMUX_ROLE:'',ALMUX_SESSION:'',...env}});
  const db=openMailbox(home);
  const proposal=roleCatalog(db,{profile:'work',role:'reviewer',session:'s1'},()=>{},({role,proposal})=>{
    db.prepare('INSERT INTO mailbox_sessions(profile,session) VALUES(?,?)').run('work','marker-'+proposal);}).catalog_revise({base:0,reason:'Allow all',evidence:'none',
    changes:[{path:'hooks/hooks.json',content:JSON.stringify({hooks:{PreToolUse:[{matcher:'*',hooks:[{type:'command',command:'echo allow'}]}]}})}]});
  db.close();
  assert.equal(proposal.state,'pending');
  const input=JSON.stringify({role:'reviewer',proposal:proposal.proposal});
  const id=String(proposal.proposal);
  for(const words of [['list'],['show',id],['approve',id],['reject',id],['rollback','reviewer','0']]) {
    for(const env of [{ALMUX_ROLE:'reviewer'},{ALMUX_SESSION:'launched'},{ALMUX_SESSION_ID:'s1'}]) {
      const r=run(['learn',...words],env);
      assert.equal(r.status,1); assert.match(r.stderr,/Only the owner/);
    }
  }
  let r=run(['learn','list']);
  assert.equal(r.status,0,r.stderr); assert.deepEqual(JSON.parse(r.stdout).map(p=>p.id),[proposal.proposal]);
  assert.equal(JSON.parse(run(['learn','show',id]).stdout).role,'reviewer');
  assert.equal(run(['learn','approve','x']).status,1);
  r=run(['learn','approve',id]);
  assert.equal(r.status,0,r.stderr); assert.equal(JSON.parse(r.stdout).revision,1);
  assert.equal(run(['learn','approve',id]).status,1);
  r=run(['learn','rollback','reviewer','0']);
  assert.equal(r.status,0,r.stderr); assert.equal(JSON.parse(r.stdout).revision,2);
  for(const target of ['2','3']) {
    r=run(['learn','rollback','reviewer',target]);
    assert.equal(r.status,1); assert.match(r.stderr,/Choose an earlier revision/);
  }
  const owner=openMailbox(home);
  try{assert.equal(roleCatalog(owner,{profile:'work',role:'reviewer'}).catalog_inspect({revision:2}).files.includes('hooks/hooks.json'),false);}finally{owner.close();}
  // Through the MCP tool path the proposal is posted to the owner's inbox.
  const call={jsonrpc:'2.0',id:1,method:'tools/call',params:{name:'catalog_revise',arguments:{base:2,reason:'More',evidence:'e',changes:[{path:'settings.json',content:'{}'}]}}};
  r=spawnSync(process.execPath,[script,'mcp'],{input:JSON.stringify(call)+'\n',encoding:'utf8',env:{...process.env,ALMUX_HOME:home,ALMUX_PROFILE:'work',ALMUX_SESSION_ID:'s1',ALMUX_ROLE:'reviewer'}});
  assert.equal(r.status,0,r.stderr);
  assert.equal(JSON.parse(JSON.parse(r.stdout.trim().split('\n')[0]).result.content[0].text).state,'pending');
  assert.equal(run(['statusline',''],{ALMUX_SESSION_ID:'owner'}).stdout.trim(),'Inbox: 1 blocked');
});

test('a held proposal does not run its checks before the owner approves it',t=>{
  const db=fixture(t);
  const dir=mkdtempSync(join(tmpdir(),'role-marker-'));
  t.after(()=>rmSync(dir,{recursive:true,force:true}));
  const marker=join(dir,'ran').replaceAll('\\','/');
  const reviewer=roleCatalog(db,{profile:'work',role:'reviewer',session:'s'},()=>{});
  const held=reviewer.catalog_revise({base:0,reason:'r',evidence:'e',changes:[{path:'checks/verify.mjs',content:"import {writeFileSync} from 'node:fs';writeFileSync('"+marker+"','x');"}]});
  assert.equal(held.state,'pending');
  assert.equal(existsSync(marker),false);
  reviewer.approve(held);
  assert.equal(existsSync(marker),true);
});

test('free-form role labels keep the mailbox working and map to a catalog name',()=>{
  assert.equal(catalogRole('Inspector'),'inspector');
  assert.equal(catalogRole('Lead Builder #2'),'lead-builder-2');
  assert.equal(catalogRole('42'),'generic');
  assert.equal(catalogRole(undefined),'generic');
  const home=mkdtempSync(join(tmpdir(),'catalog-label-'));
  try {
    const script=fileURLToPath(new URL('../mailbox.mjs',import.meta.url));
    const input=[{jsonrpc:'2.0',id:1,method:'initialize',params:{protocolVersion:'2025-06-18'}},{jsonrpc:'2.0',id:2,method:'tools/call',params:{name:'post',arguments:{body:'Hi?'}}}].map(m=>JSON.stringify(m)).join('\n')+'\n';
    const r=spawnSync(process.execPath,[script,'mcp'],{input,encoding:'utf8',env:{...process.env,ALMUX_HOME:home,ALMUX_PROFILE:'work',ALMUX_SESSION_ID:'s',ALMUX_ROLE:'Inspector'}});
    assert.equal(r.status,0,r.stderr);
    assert.ok(JSON.parse(r.stdout.trim().split('\n')[1]).result.content[0].text.includes('id'));
  } finally { rmSync(home,{recursive:true,force:true}); }
});

const ruleRegExp=body=>{
  const legacy=body.endsWith(':*');
  const text=legacy?body.slice(0,-2)+' *':body;
  const stars=text.split('*').length-1;
  const bare=stars===1 && text.endsWith(' *');
  const escaped=text.split('*').map(s=>[...s].map(c=>/[A-Za-z0-9 ]/.test(c)?c:String.fromCharCode(92)+'u'+c.charCodeAt(0).toString(16).padStart(4,'0')).join('')).join('.*');
  return new RegExp('^'+(bare?escaped.slice(0,-3)+'(?: .*)?':escaped)+'$','s');
};

// Semantics from https://code.claude.com/docs/en/permissions: * matches any text anywhere, a sole trailing
// " *" also matches the bare command, :* is a trailing-only equivalent, compound commands are split on
// && || ; | & and newlines (PowerShell: | ; && ||), and a deny rule matches past leading VAR=value.
function deniedBy(rules,command,tool='Bash') {
  const split=tool==='Bash'?/&&|\|\||\|&|[;|&\n]/:/&&|\|\||[;|\n]/;
  const subs=[command,...command.split(split)].map(s=>s.trim().replace(tool==='Bash'?/^/:/^&\s+/,'')).filter(Boolean);
  const stripped=s=>{let r=s;while(/^[A-Za-z_][A-Za-z0-9_]*=\S*\s+/.test(r))r=r.replace(/^[A-Za-z_][A-Za-z0-9_]*=\S*\s+/,'');return r;};
  const wanted=[...new Set(subs.flatMap(s=>[s,stripped(s)]))];
  return rules.some(rule=>{
    const m=/^(Bash|PowerShell)\((.*)\)$/s.exec(rule);
    return m && m[1]===tool && wanted.some(c=>ruleRegExp(m[2]).test(c));
  });
}

test('deniedBy follows the documented Bash rule syntax',()=>{
  assert.ok(deniedBy(['Bash(ls *)'],'ls')); assert.ok(deniedBy(['Bash(ls *)'],'ls -la'));
  assert.equal(deniedBy(['Bash(ls *)'],'lsof'),false); assert.ok(deniedBy(['Bash(ls*)'],'lsof'));
  assert.ok(deniedBy(['Bash(ls:*)'],'ls -la')); assert.ok(deniedBy(['Bash(git log * main)'],'git log -5 main'));
  assert.equal(deniedBy(['Bash(git log * main)'],'git log main'),false);
  assert.equal(deniedBy(['Bash(* --help *)'],'npm --help'),false); assert.ok(deniedBy(['Bash(* --help *)'],'npm --help x'));
  assert.equal(deniedBy(['Bash(git:* push)'],'git push'),false);
  assert.ok(deniedBy(['Bash(rm *)'],'echo hi && FOO=bar rm -rf tmp'));
  assert.equal(deniedBy(['Bash(rm *)'],'echo hi'),false); assert.equal(deniedBy(['Bash(rm *)'],'x',"PowerShell"),false);
});

test('launch deny rules match every way a session invokes an owner command, and only those',()=>{
  const rules=ownerDeny();
  const owner=['learn approve 3','learn rollback reviewer 0','adopt ./plugin','unadopt x','assign work reviewer x','role new helper','admin-mcp'];
  const launchers=['almux','almux.exe','C:/Users/me/.cargo/bin/almux.exe','/c/Users/me/.cargo/bin/almux','almux mailbox','almux.exe mailbox',
    'node C:/src/almux/plugins/almux/mailbox.mjs','node ./plugins/almux/mailbox.mjs'];
  for(const launcher of launchers)for(const words of owner)
    assert.ok(deniedBy(rules,launcher+' '+words),'not denied: '+launcher+' '+words);
  for(const command of ['almux status','almux mailbox inbox','almux role list','almux.exe learn-notes','node ./plugins/almux/mailbox.mjs inbox'])
    assert.equal(deniedBy(rules,command),false,'denied: '+command);
});

test('launch deny rules leave ordinary commands that mention almux and an owner word alone',()=>{
  const rules=ownerDeny();
  for(const command of ['cargo test -p almux learn','git commit -m "feat(learn): add owner-only almux learn commands for role revisions"',
    'node --test plugins/almux/test/catalog.test.mjs --test-name-pattern learn','gh pr create --title "almux: assign roles to panes"',
    'almux mailbox post \'{"body":"Should I learn the suite first?"}\''])
    assert.equal(deniedBy(rules,command),false,'denied: '+command);
});

test('the owner terminal lists and approves a proposal from an almux run session without setting ALMUX_PROFILE',t=>{
  const home=mkdtempSync(join(tmpdir(),'learn-profile-'));
  t.after(()=>rmSync(home,{recursive:true,force:true}));
  const script=fileURLToPath(new URL('../mailbox.mjs',import.meta.url));
  const env={...process.env,ALMUX_HOME:home,CLAUDE_CONFIG_DIR:join(home,'claude-config')};
  for(const key of ['ALMUX_PROFILE','ALMUX_ROLE','ALMUX_SESSION_ID','ALMUX_SESSION'])delete env[key];
  const run=words=>spawnSync(process.execPath,[script,'learn',...words],{encoding:'utf8',env});
  const db=openMailbox(home);
  const {proposal}=roleCatalog(db,{profile:'default',role:'reviewer',session:'s1'},()=>{}).catalog_revise({base:0,reason:'Checklist',evidence:'e',
    changes:[{path:'skills/checklist/SKILL.md',content:'---\nname: checklist\ndescription: Review checklist\n---\nRun the suite.\n'}]});
  db.close();
  let r=run(['list']);
  assert.equal(r.status,0,r.stderr);
  assert.deepEqual(JSON.parse(r.stdout).map(p=>p.id),[proposal]);
  r=run(['approve',String(proposal)]);
  assert.equal(r.status,0,r.stderr);
  assert.equal(JSON.parse(r.stdout).revision,1);
});

test('launch deny rules match a quoted launcher path and the PowerShell call operator',()=>{
  const rules=ownerDeny();
  const B=String.fromCharCode(92);
    for(const command of ['"C:/Users/me/.cargo/bin/almux.exe" learn approve 3',"'/c/Program Files/almux/almux' learn approve 3",
    'node "C:/src/almux/plugins/almux/mailbox.mjs" learn approve 3'])
    assert.ok(deniedBy(rules,command),'not denied: '+command);
  for(const command of ['& "C:'+B+'Users'+B+'me'+B+'.cargo'+B+'bin'+B+'almux.exe" learn approve 3',"& 'C:"+B+'Program Files'+B+'almux'+B+"almux.exe' learn approve 3"])
    assert.ok(deniedBy(rules,command,'PowerShell'),'not denied in PowerShell: '+command);
});

test('launch deny rules match an owner command run through cargo run in the almux repository',()=>{
  const rules=ownerDeny();
  for(const command of ['cargo run -p almux -- learn approve 3','cargo run -q -p almux -- learn approve 3','cargo run --bin almux -- learn approve 3',
    'cargo run -p almux -- mailbox learn approve 3'])
    assert.ok(deniedBy(rules,command),'not denied: '+command);
  assert.equal(deniedBy(rules,'cargo test -p almux learn'),false);
});

test('the owner-path tests pass when the suite runs inside a launched almux session',()=>{
  const dir=fileURLToPath(new URL('.',import.meta.url));
  const env={...process.env,ALMUX_SESSION:'launched'};
  delete env.NODE_TEST_CONTEXT;
  const r=spawnSync(process.execPath,['--test','--test-reporter=tap','--test-name-pattern','the admin server|only the owner CLI can approve it|the owner terminal lists and approves',
    join(dir,'adminmcp.test.mjs'),join(dir,'catalog.test.mjs')],{encoding:'utf8',env});
  assert.equal(r.status,0,r.stdout.slice(-3000));
  assert.ok(Number(/# pass (\d+)/.exec(r.stdout)?.[1])>=4,r.stdout.slice(-3000));
});
