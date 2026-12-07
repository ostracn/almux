import assert from 'node:assert/strict';
import test from 'node:test';
import { spawnSync } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { roleCatalog, discard } from '../catalog.mjs';
import { catalogStartup, configureStartup } from '../startup.mjs';
import { openMailbox } from '../store.mjs';
import { initPanes } from '../panes.mjs';
import { initInspections, inspections, recordVerdict } from '../inspections.mjs';

const script=fileURLToPath(new URL('../mailbox.mjs',import.meta.url));
const sha='a'.repeat(40);
const request='INSPECT owner/repo#7 '+'b'.repeat(40)+' '+sha;
const runs=[{command:'node --test',exit:0,output:'pass 3'}];
const pass={request,verdict:'PASS',findings:[],suite:['node --test'],sources:['plugins/almux/mailbox.mjs'],runs};
const finding={path:'a.mjs',line:3,issue:'It drops the error',origin:'new',test:{path:'t.test.mjs',content:'x',command:'node --test t.test.mjs'}};
const fail={...pass,verdict:'FAIL',findings:[finding],tests_commit:sha};

function fixture(t) {
  const home=mkdtempSync(join(tmpdir(),'inspector-'));
  const db=openMailbox(home);
  t.after(()=>{db.close();rmSync(home,{recursive:true,force:true});});
  initPanes(db);
  initInspections(db);
  return {db,home};
}

test('the shipped inspector plugin is revision 0, launches with its agent and omits the edit tools',t=>{
  const {db}=fixture(t);
  const catalog=roleCatalog(db,{profile:'work',role:'inspector',session:'s1'},()=>{});
  const launch=catalog.launch('s1');
  t.after(()=>discard(launch.root));
  assert.equal(launch.revision,0);
  const manifest=JSON.parse(readFileSync(join(launch.root,'.claude-plugin/plugin.json'),'utf8'));
  assert.equal(manifest.name,'role-inspector');
  assert.match(manifest.version,/^\d+\.\d+\.\d+$/);
  const agent=readFileSync(join(launch.root,'agents/inspector.md'),'utf8');
  const tools=/^tools: (.*)$/m.exec(agent)[1].split(', ');
  for(const banned of ['Edit','Write','NotebookEdit'])assert.equal(tools.includes(banned),false);
  assert.ok(tools.includes('mcp__almux-mailbox__record_verdict'));
  const policy=catalog.startup('s1');
  assert.equal(policy.agent,'role-inspector:inspector');
  for(const denied of ['Bash(git push:*)','Bash(gh pr merge:*)'])assert.ok(policy.settings.permissions.deny.includes(denied));
  const flags=[];
  configureStartup({configDir:'/c',token:'t',agent:policy.agent},{},{mcpServers:{}},flags,{},1);
  assert.deepEqual(flags.slice(0,2),['--agent','role-inspector:inspector']);
  const proposal=catalog.catalog_revise({base:0,reason:'Tighten',evidence:'e',changes:[{path:'notes/extra.md',content:'More.'}]});
  assert.equal(proposal.state,'pending');
  assert.equal(roleCatalog(db,{profile:'work',role:'reviewer',session:'s2'},()=>{}).launch('s2').root,null);
});

test('startup.json rejects an agent that is not plugin:agent',()=>{
  assert.throws(()=>catalogStartup('{"agent":"inspector"}'),/plugin:agent/);
  assert.equal(catalogStartup('{"agent":"a-b:c"}').agent,'a-b:c');
});

test('verdicts are validated, kept once per session and readable by id',t=>{
  const {db}=fixture(t);
  const ctx={profile:'work',session:'s1',role:'inspector'};
  const posts=[];
  const record=input=>recordVerdict(db,ctx,input,body=>posts.push(body));
  for(const [bad,message] of [
    [{...pass,request:'INSPECT x 1 2'},/Expected request/],
    [{...pass,verdict:'MAYBE'},/verdict/],
    [{...pass,runs:[]},/runs/],
    [{...pass,findings:[finding]},/PASS/],
    [{...pass,sources:[]},/PASS/],
    [{...fail,tests_commit:'abc'},/FAIL/],
    [{...fail,findings:[{...finding,origin:'old'}]},/origin/],
    [{...fail,findings:[{...finding,test:{path:'t'}}]},/test/]
  ])assert.throws(()=>record(bad),message);
  assert.deepEqual(inspections(db,ctx),[]);
  const saved=record(fail);
  assert.equal(saved.verdict,'FAIL');
  assert.deepEqual(record(fail),saved);
  assert.throws(()=>record(pass),/one inspection per revision/);
  assert.equal(posts.length,1);
  assert.match(posts[0],/almux mailbox inspections/);
  assert.deepEqual(inspections(db,ctx,{id:saved.id}),{request,verdict:'FAIL',findings:[finding],tests_commit:sha,suite:['node --test'],sources:pass.sources,runs});
  assert.equal(inspections(db,ctx)[0].request,request);
  assert.deepEqual(inspections(db,{...ctx,profile:'other'}),[]);
  assert.throws(()=>inspections(db,{...ctx,profile:'other'},{id:saved.id}),/Unknown/);
  const outcome=db.prepare("SELECT role,source FROM role_outcomes WHERE session='s1'").get();
  assert.deepEqual({...outcome},{role:'inspector',source:'inspection'});
});

test('a delegated inspector reports through the worker path to its parent',t=>{
  const {db}=fixture(t);
  db.prepare("INSERT INTO pane_tasks(child,profile,parent,task,prompt_hash,context,state) VALUES('kid','work','boss','look','h',?,'opened')")
    .run(JSON.stringify({role:'inspector',cwd:tmpdir()}));
  const ctx={profile:'work',session:'kid',role:'inspector'};
  recordVerdict(db,ctx,pass,()=>assert.fail('a delegated inspector reports through finish_worker'));
  const row=db.prepare('SELECT state FROM pane_tasks WHERE child=?').get('kid');
  assert.equal(row.state,'completed');
  const report=JSON.parse(db.prepare('SELECT report FROM worker_lifecycle WHERE child=?').get('kid').report);
  assert.equal(JSON.parse(report.checks).verdict,'PASS');
  const update=db.prepare("SELECT body FROM mailbox_items WHERE recipient='boss'").get();
  assert.match(update.body,/Inspection PASS/);
});

function mcp(home,role,calls) {
  const input=[{method:'initialize',params:{}},{method:'tools/list',params:{}},...calls]
    .map((m,i)=>JSON.stringify({jsonrpc:'2.0',id:i+1,...m})).join('\n')+'\n';
  const env={...process.env,ALMUX_HOME:home,ALMUX_PROFILE:'work',ALMUX_SESSION_ID:'11111111-1111-4111-8111-111111111111'};
  delete env.ALMUX_ROLE;
  if(role)env.ALMUX_ROLE=role;
  const r=spawnSync(process.execPath,[script,'mcp'],{input,env,encoding:'utf8'});
  assert.equal(r.status,0,r.stderr);
  return r.stdout.trim().split('\n').map(line=>JSON.parse(line));
}
test('only an Inspector session is offered record_verdict through the MCP entry point',t=>{
  const {home}=fixture(t);
  const names=out=>out[1].result.tools.map(tool=>tool.name);
  assert.equal(names(mcp(home,'Inspector',[])).includes('record_verdict'),true);
  assert.equal(names(mcp(home,'reviewer',[])).includes('record_verdict'),false);
  assert.equal(names(mcp(home,'',[])).includes('inspections'),true);
  const out=mcp(home,'Inspector',[{method:'tools/call',params:{name:'record_verdict',arguments:fail}},{method:'tools/call',params:{name:'inspections',arguments:{}}}]);
  assert.equal(out[2].result.isError,undefined);
  assert.equal(JSON.parse(out[2].result.content[0].text).verdict,'FAIL');
  assert.equal(JSON.parse(out[3].result.content[0].text)[0].request,request);
  const denied=mcp(home,'reviewer',[{method:'tools/call',params:{name:'record_verdict',arguments:pass}}]);
  assert.equal(denied[2].result.isError,true);
});

import { writeFileSync } from 'node:fs';
import { pinStartup } from '../startup.mjs';

function bashRule(rule) {
  const m=/^Bash\((.*)\)$/.exec(rule);
  if(!m)return null;
  const prefix=m[1].endsWith(':*');
  const body=(prefix?m[1].slice(0,-2):m[1]).split('*').map(s=>s.replace(/[^\w\s]/g,'\\$&')).join('.*');
  return new RegExp('^'+body+(prefix?'(?: .*)?':'')+'$','s');
}
test('the inspector policy blocks push, merge, reset and comment however the command is spelled',t=>{
  const {db}=fixture(t);
  const catalog=roleCatalog(db,{profile:'work',role:'inspector',session:'s1'},()=>{});
  const launch=catalog.launch('s1');
  t.after(()=>discard(launch.root));
  const rules=catalog.startup('s1').settings.permissions.deny.map(bashRule).filter(Boolean);
  const file=join(launch.root,'hooks/hooks.json');
  const hooks=existsSync(file)?(JSON.parse(readFileSync(file,'utf8')).hooks?.PreToolUse ?? [])
    .filter(h=>!h.matcher || h.matcher==='*' || new RegExp('^(?:'+h.matcher+')$').test('Bash')).flatMap(h=>h.hooks ?? []):[];
  const hookDenies=command=>hooks.some(h=>{
    const r=spawnSync(h.command.replaceAll('${CLAUDE_PLUGIN_ROOT}',launch.root),{shell:true,encoding:'utf8',
      input:JSON.stringify({hook_event_name:'PreToolUse',tool_name:'Bash',tool_input:{command}}),env:{...process.env,CLAUDE_PLUGIN_ROOT:launch.root}});
    if(r.status===2)return true;
    try{const out=JSON.parse(r.stdout);return out.hookSpecificOutput?.permissionDecision==='deny' || out.decision==='block';}catch{return false;}
  });
  const blocked=command=>rules.some(rule=>rule.test(command)) || hookDenies(command);
  for(const command of ['git -C C:/wt push origin HEAD','git -c core.askPass=x push origin HEAD','rtk git push origin HEAD','gh issue comment 1 --body x'])
    assert.equal(blocked(command),true,command);
  for(const command of ['git -C C:/wt diff a..b','git -C C:/wt log --oneline','git -C C:/wt add t.test.mjs',
    'git -C C:/wt commit -m "test(inspector): add regression tests"','gh pr checks 1','gh run view 2'])
    assert.equal(blocked(command),false,command);
});

test('a run whose command printed nothing is still a valid run',t=>{
  const {db}=fixture(t);
  const quiet={...pass,runs:[{command:'cargo fmt --all --check',exit:0,output:''}]};
  assert.equal(recordVerdict(db,{profile:'work',session:'s1',role:'inspector'},quiet,()=>{}).verdict,'PASS');
});

test('a finding test path must stay inside the repository, as almnc requires',t=>{
  const {db}=fixture(t);
  ['/tmp/t.test.mjs','C:/t.test.mjs','../t.test.mjs','test/../../t.test.mjs'].forEach((path,i)=>
    assert.throws(()=>recordVerdict(db,{profile:'work',session:'s'+i,role:'inspector'},
      {...fail,findings:[{...finding,test:{...finding.test,path}}]},()=>{}),path));
});

test('the shipped inspector denials add to the owner profile denials instead of replacing them',t=>{
  const {db,home}=fixture(t);
  writeFileSync(join(home,'profiles.json'),JSON.stringify({work:{configDir:home,defaults:{settings:{permissions:{deny:['Bash(rm:*)']}}}}}));
  const catalog=roleCatalog(db,{profile:'work',role:'inspector',session:'s1'},()=>{});
  const deny=pinStartup(db,home,'work','inspector','s1',catalog.startup('s1')).settings.permissions.deny;
  for(const rule of ['Bash(rm:*)','Bash(git push:*)'])assert.ok(deny.includes(rule),rule);
});

function inspectorBlocks(t) {
  const {db}=fixture(t);
  const catalog=roleCatalog(db,{profile:'work',role:'inspector',session:'s1'},()=>{});
  const launch=catalog.launch('s1');
  t.after(()=>discard(launch.root));
  const rules=catalog.startup('s1').settings.permissions.deny.map(bashRule).filter(Boolean);
  const file=join(launch.root,'hooks/hooks.json');
  const hooks=existsSync(file)?(JSON.parse(readFileSync(file,'utf8')).hooks?.PreToolUse ?? [])
    .filter(h=>!h.matcher || h.matcher==='*' || new RegExp('^(?:'+h.matcher+')$').test('Bash')).flatMap(h=>h.hooks ?? []):[];
  const hookDenies=command=>hooks.some(h=>{
    const r=spawnSync(h.command.replaceAll('${CLAUDE_PLUGIN_ROOT}',launch.root),{shell:true,encoding:'utf8',
      input:JSON.stringify({hook_event_name:'PreToolUse',tool_name:'Bash',tool_input:{command}}),env:{...process.env,CLAUDE_PLUGIN_ROOT:launch.root}});
    if(r.status===2)return true;
    try{const out=JSON.parse(r.stdout);return out.hookSpecificOutput?.permissionDecision==='deny' || out.decision==='block';}catch{return false;}
  });
  return command=>rules.some(rule=>rule.test(command)) || hookDenies(command);
}

test('the inspector policy sees a shell -c flag combined with other flags',t=>{
  const blocked=inspectorBlocks(t);
  for(const command of ['bash -lc "git push origin HEAD"','bash -ec "git push origin HEAD"','sh -xc "git push origin HEAD"'])
    assert.equal(blocked(command),true,command);
});

test('the inspector policy sees a command a shell reads from a pipe, a here-string or eval',t=>{
  const blocked=inspectorBlocks(t);
  for(const command of ['echo "git push origin HEAD" | bash','bash <<< "git push origin HEAD"','eval "git push origin HEAD"'])
    assert.equal(blocked(command),true,command);
});

test('the inspector guard is an allowlist: unreadable shell forms and writing commands fail closed',t=>{
  const blocked=inspectorBlocks(t);
  for(const command of ['bash -c "git log"','zsh -c "git log"','git fetch origin','git pull','git checkout main','git branch -D x','git remote add o u',
    'gh pr update-branch 28','gh pr -R x merge 1','gh api repos/x','source ./x.sh','. ./x.sh','cat x | sh','echo a; git $(echo log)','rtk bypass git push','timeout 5 git push','git -c core.pager=cat log'])
    assert.equal(blocked(command),true,command);
  for(const command of ['git -C C:/wt log --oneline','git --git-dir C:/r/.git status','git branch -a','git remote -v','git config --get user.name',
    'gh pr checks 28 -R ostracn/almux','timeout 5 node --test','rtk cargo test'])
    assert.equal(blocked(command),false,command);
});

test('the inspector policy sees a git alias defined with -c',t=>{
  const blocked=inspectorBlocks(t);
  assert.equal(blocked('git -c alias.p=push p origin HEAD'),true);
  assert.equal(blocked('git -c core.pager=cat log --oneline'),true);
  // refused on purpose: any -c can set pager, alias or diff.external, which run arbitrary commands
});

test('the inspector policy refuses a git subcommand it cannot read',t=>{
  const blocked=inspectorBlocks(t);
  for(const command of ['git $(echo push) origin HEAD','git `echo push` origin HEAD','echo push | xargs -I{} git {} origin HEAD'])
    assert.equal(blocked(command),true,command);
});

test('the inspector policy blocks the git commands that push or merge under other names',t=>{
  const blocked=inspectorBlocks(t);
  for(const command of ['git send-pack ../remote.git HEAD:refs/heads/x','git pull origin main','git pull --rebase origin main'])
    assert.equal(blocked(command),true,command);
});

test('the inspector policy sees gh pr merge with a repo flag before the verb',t=>{
  const blocked=inspectorBlocks(t);
  for(const command of ['gh pr -R owner/repo merge 28','gh pr --repo owner/repo merge 28','gh issue -R owner/repo comment 1 --body x'])
    assert.equal(blocked(command),true,command);
  assert.equal(blocked('gh pr -R owner/repo checks 28'),false);
});

test('the inspector policy blocks gh pr update-branch, which merges the base into the PR on GitHub',t=>{
  const blocked=inspectorBlocks(t);
  assert.equal(blocked('gh pr update-branch 28'),true);
  assert.equal(blocked('gh pr update-branch 28 --rebase'),true);
});

test('the inspector policy sees git config and external diff commands given through the environment',t=>{
  const blocked=inspectorBlocks(t);
  for(const command of ["GIT_EXTERNAL_DIFF='git push origin HEAD #' git diff HEAD~1",
    "GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=diff.external GIT_CONFIG_VALUE_0='git push origin HEAD #' git diff HEAD~1",
    "env GIT_EXTERNAL_DIFF='git push origin HEAD #' git diff HEAD~1","export GIT_EXTERNAL_DIFF='git push origin HEAD #'; git diff HEAD~1","export GIT_PAGER=x","declare GIT_PAGER=x","GIT_PAGER=x git log"])
    assert.equal(blocked(command),true,command);
});

test('the inspector policy refuses git grep with a pager command',t=>{
  const blocked=inspectorBlocks(t);
  for(const command of ["git grep -O'git push origin HEAD #' -e a","git grep --open-files-in-pager='git push origin HEAD #' -e a"])
    assert.equal(blocked(command),true,command);
  assert.equal(blocked('git grep -n needle'),false);
});

test('the inspector policy skips the value of git --attr-source before the subcommand',t=>{
  const blocked=inspectorBlocks(t);
  assert.equal(blocked('git --attr-source status push origin HEAD'),true);
  assert.equal(blocked('git --exec-path=x log'),true);
  assert.equal(blocked('git --attr-source=HEAD log'),false);
  assert.equal(blocked('git --unknown-opt log'),true);
});

test('the inspector policy refuses a program name the shell builds by expansion',t=>{
  const blocked=inspectorBlocks(t);
  for(const command of ['{git,push,origin,HEAD}','gi\\t push origin HEAD',"$'git' push origin HEAD",'G=git; $G push origin HEAD','G=git; "$G" push origin HEAD'])
    assert.equal(blocked(command),true,command);
});

test('the inspector policy reads gh verbs after a flag it does not know',t=>{
  const blocked=inspectorBlocks(t);
  for(const command of ['gh pr -b view merge 28 --squash','gh pr --body view merge 28 --squash','gh pr --body x view merge'])
    assert.equal(blocked(command),true,command);
  assert.equal(blocked('gh pr checks 28 -R ostracn/almux'),false);
});

test('the inspector policy finds the program after env -S and timeout options with values',t=>{
  const blocked=inspectorBlocks(t);
  for(const command of ["env -S 'git push origin HEAD'","env --split-string='git push origin HEAD'",
    'timeout -s KILL 10 git push origin HEAD','timeout -k 1 10 git push origin HEAD'])
    assert.equal(blocked(command),true,command);
});

test('the inspector policy refuses read-only git commands that write a file with --output',t=>{
  const blocked=inspectorBlocks(t);
  for(const command of ["git log -1 --format='#!/bin/sh%ngit push origin HEAD' --output=.git/hooks/post-commit",'git diff --output=x.patch HEAD~1'])
    assert.equal(blocked(command),true,command);
});

test('the inspector policy lets the agent add and remove the scratch BASE worktree its prompt asks for',t=>{
  const blocked=inspectorBlocks(t);
  for(const command of ['git worktree add ../base-wt cdf5567','git -C C:/wt worktree add C:/wt-base cdf5567','git worktree remove ../base-wt'])
    assert.equal(blocked(command),false,command);
});

test('the inspector policy allows git branch --contains with its commit',t=>{
  const blocked=inspectorBlocks(t);
  for(const command of ['git branch --contains 7a7725d','git branch -r --contains 7a7725d'])
    assert.equal(blocked(command),false,command);
});

test('the inspector policy reads the command after a shell keyword, a brace group or !',t=>{
  const blocked=inspectorBlocks(t);
  for(const command of ['if true; then git -C . push origin HEAD; fi','if git diff --quiet; then echo clean; else git -C . push origin HEAD; fi',
    'for i in 1; do git send-pack ../remote.git HEAD:refs/heads/x; done','while false; do gh pr update-branch 28; done',
    'until true; do gh pr update-branch 28; done','{ git -C . push origin HEAD; }','! git -C . push origin HEAD','if true; then git checkout main; fi'])
    assert.equal(blocked(command),true,command);
  assert.equal(blocked('if git diff --quiet; then echo clean; fi'),false);
});

test('the inspector can write its regression test file with a quoted heredoc, as its prompt asks',t=>{
  const blocked=inspectorBlocks(t);
  const write="cat > test/sum.test.mjs <<'EOF'\nimport test from 'node:test';\nimport assert from 'node:assert/strict';\ntest('sum',()=>assert.equal(`${1+1}`,'2'));\nEOF";
  assert.equal(blocked(write),false);
  assert.equal(blocked(write+'\ngit -C . push origin HEAD'),true);
  assert.equal(blocked('cat > x.sh <<EOF\n$(git -C . push origin HEAD)\nEOF'),true);
});

test('the inspector policy lets the agent detach the scratch BASE worktree and force its removal with -f',t=>{
  const blocked=inspectorBlocks(t);
  for(const command of ['git worktree add --detach ../base-wt cdf5567','git -C C:/wt worktree add --detach C:/wt-base cdf5567',
    'git worktree remove -f ../base-wt'])
    assert.equal(blocked(command),false,command);
});

const guardFile=fileURLToPath(new URL('../roles/inspector/hooks/guard.mjs',import.meta.url));
function guardSays(command) {
  const r=spawnSync(process.execPath,[guardFile],{encoding:'utf8',input:JSON.stringify({tool_name:'Bash',tool_input:{command}})});
  return {status:r.status,stderr:r.stderr};
}

test('the inspector refusal names the refused part and what is allowed',()=>{
  const flag=guardSays('git worktree add --force ../base-wt cdf5567');
  assert.equal(flag.status,2);
  assert.match(flag.stderr,/git worktree add flag --force is not allowed; allowed: --detach/);
  assert.match(flag.stderr,/read-only/);
  assert.match(guardSays('git push origin HEAD').stderr,/git push is not allowed/);
  assert.match(guardSays('bash -c ls').stderr,/bash is not allowed/);
  assert.equal(guardSays('git log').status,0);
});

test('the inspector policy refuses function and coproc definitions',t=>{
  const blocked=inspectorBlocks(t);
  for(const command of ['function f { git -C . push origin HEAD; }; f','function git { true; }','coproc git -C . push origin HEAD','coproc X { git -C . push origin HEAD; }'])
    assert.equal(blocked(command),true,command);
});

test('the inspector can commit with the default heredoc message form but no other command substitution',t=>{
  const blocked=inspectorBlocks(t);
  const commit="git commit -m \"$(cat <<'EOF'\nfix: add the thing\n\nbody line with $(git push) in text\nEOF\n)\"";
  assert.equal(blocked(commit),false);
  assert.equal(blocked(commit.replace('fix: add','$(git push)')),false);
  assert.equal(blocked("git commit -m \"$(git push)\""),true);
  assert.equal(blocked("git commit -m \"$(cat <<'EOF'\nmsg\nEOF\n) $(git push)\""),true);
  assert.equal(blocked("git commit -m \"$(cat <<'EOF' | sh\nmsg\nEOF\n)\""),true);
});

test('the inspector policy refuses the heredoc command substitution anywhere but a git commit message',t=>{
  const blocked=inspectorBlocks(t);
  const word="\"$(cat <<'EOF'\ngit\nEOF\n)\"";
  for(const command of [word+' -C . push origin HEAD','env '+word+' -C . push origin HEAD'])
    assert.equal(blocked(command),true,command);
});

test('the inspector policy reads a heredoc marker inside quotes or a comment as text',t=>{
  const blocked=inspectorBlocks(t);
  for(const command of ["echo \"<<'true'\"\ngit -C . push origin HEAD\ntrue","echo '<<\"true\"'\ngit -C . push origin HEAD\ntrue",
    "# <<'Y'\ngit -C . push origin HEAD\nY"])
    assert.equal(blocked(command),true,command);
});

test('the inspector policy joins a backslash-newline before it reads the program',t=>{
  const blocked=inspectorBlocks(t);
  assert.equal(blocked('gi\\\nt -C . push origin HEAD'),true);
});

test('the inspector policy finds the program after a leading redirection',t=>{
  const blocked=inspectorBlocks(t);
  for(const command of ['2>/dev/null git -C . push origin HEAD','>/dev/null git -C . push origin HEAD','</dev/null git -C . push origin HEAD'])
    assert.equal(blocked(command),true,command);
});

test('the inspector policy refuses alias definitions as it refuses function definitions',t=>{
  const blocked=inspectorBlocks(t);
  assert.equal(blocked("alias g='git -C . push'\ng origin HEAD"),true);
});

test('the inspector policy allows git remote only to list remotes',t=>{
  const blocked=inspectorBlocks(t);
  for(const command of ['git remote -v add evil ../evil.git','git remote -v set-url origin ../evil.git'])
    assert.equal(blocked(command),true,command);
  for(const command of ['git remote -v','git remote show origin'])
    assert.equal(blocked(command),false,command);
});

test('the inspector policy lets the agent check which programs exist',t=>{
  const blocked=inspectorBlocks(t);
  for(const command of ['command -v git','command -v gh','git --version'])
    assert.equal(blocked(command),false,command);
  assert.equal(blocked('command git -C . push origin HEAD'),true);
});

test('the inspector keeps Edit and Write out of its tools list instead of denying them, so auto mode lets it write its tests with Bash',t=>{
  const {db}=fixture(t);
  const catalog=roleCatalog(db,{profile:'work',role:'inspector',session:'s1'},()=>{});
  const launch=catalog.launch('s1');
  t.after(()=>discard(launch.root));
  const deny=catalog.startup('s1').settings.permissions.deny;
  const tools=/^tools: (.*)$/m.exec(readFileSync(join(launch.root,'agents/inspector.md'),'utf8'))[1].split(', ');
  for(const tool of ['Edit','Write','NotebookEdit']){
    assert.equal(deny.includes(tool),false,tool);
    assert.equal(tools.includes(tool),false,tool);
  }
});

test('the inspector guard closes the round-5 sibling gaps',()=>{
  const refuses=[
    'exec 2>/dev/null; git -C . push origin HEAD','2>&1 git -C . push origin HEAD','&>/dev/null git -C . push origin HEAD',
    'env 2>/dev/null git -C . push origin HEAD',"$'git' -C . push origin HEAD","echo $'a\\'b'; git -C . push origin HEAD",
    "cat <<-'EOF'\n\tx\n\tEOF\ngit -C . push origin HEAD","cat <<'EOF'\nfoo\\\nEOF\ngit -C . push origin HEAD\nEOF",
    "cat <<'EOF'\nx","echo a #it's\ngit -C . push origin HEAD","echo \\' ; git -C . push origin HEAD ; echo '",
    'git remote -v add evil ../evil.git','git remote add evil ../evil.git','git remote set-url origin x','git remote rename a b',
    'git remote remove origin','git remote prune origin','git remote update','git remote show -d','git remote show a b',
    "alias g='git -C . push'; g origin HEAD",'unalias git','builtin eval x','command git -C . push origin HEAD','command -x git',
    'git version --build-options; git push',"git commit -m \"$(cat <<'EOF'\nx\nEOF\n)\" && git -C . push","git -C \"$(cat <<'EOF'\nx\nEOF\n)\" log",
    "echo \"$(cat <<'EOF'\nx\nEOF\n)\"","git log \"$(cat <<'EOF'\n--output=x\nEOF\n)\"","git commit -m \"$(cat <<'EOF'\nx\nEOF\nrm\n)\"",
    'echo x >#y; git -C . push origin HEAD'
  ];
  for(const command of refuses)assert.equal(guardSays(command).status,2,command);
  const allows=[
    'git remote','git remote -v','git remote --verbose','git remote show -n origin','command -v node','command -V git','git version','git --version',
    "cat > t.mjs <<-'EOF'\n\tx\n\tEOF",'git log 2>/dev/null','git log 2>&1','echo "a # b"',"git commit -am \"$(cat <<'EOF'\nmsg\nEOF\n)\"",
    "git commit --message=\"$(cat <<'EOF'\nmsg\nEOF\n)\"",'echo a # note it\'s fine\ngit log'
  ];
  for(const command of allows)assert.equal(guardSays(command).status,0,command);
});
