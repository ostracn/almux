import { createHash, randomUUID } from 'node:crypto';
import { spawnSync } from 'node:child_process';
import { initWorkers, reconcileWorkers, workers } from './workers.mjs';
import { basename, dirname, join, resolve } from 'node:path';
import { roleName } from './catalog.mjs';
import { text } from './store.mjs';

export function initPanes(db) {
  db.exec(`CREATE TABLE IF NOT EXISTS pane_orchestrators (
    profile TEXT, session TEXT, cwd TEXT NOT NULL, config_dir TEXT NOT NULL,
    feature TEXT NOT NULL, mux_env TEXT NOT NULL, live INTEGER NOT NULL,
    PRIMARY KEY(profile,session)
  );
  CREATE TABLE IF NOT EXISTS pane_tasks (
    child TEXT PRIMARY KEY, profile TEXT NOT NULL, parent TEXT NOT NULL, task TEXT NOT NULL,
    prompt TEXT, prompt_hash TEXT NOT NULL, context TEXT NOT NULL, pane TEXT, state TEXT NOT NULL, error TEXT, UNIQUE(profile,parent,task)
  );`);
  initWorkers(db);
}

export function registerParent(db, ctx, configDir, live, env) {
  const muxEnv = {};
  for (const name of ['TMUX','TMUX_PANE','PSMUX_PANE','PSMUX_SESSION','PSMUX_SERVER']) {
    if (env[name]) muxEnv[name] = env[name];
  }
  db.prepare(`INSERT OR REPLACE INTO pane_orchestrators
    (profile,session,cwd,config_dir,feature,mux_env,live) VALUES(?,?,?,?,?,?,?)`)
    .run(ctx.profile, ctx.session, process.cwd(), configDir, ctx.feature, JSON.stringify(muxEnv), Number(live));
}

function runMux(binary,args,env) {
  const r=spawnSync(binary,args,{env,encoding:'utf8',timeout:8000,windowsHide:true});
  if (r.error || r.status!==0) throw new Error(r.error?.message || r.stderr.trim() || 'Pane manager failed');
  return r.stdout.trim();
}

export function workerStatus(db,profile,parent) {
  reconcileWorkers(db,profile,parent,runMux);
  return workers(db,profile,parent);
}

// The proxy kills the whole dispatch after 25 s; Git gets what is left of 15 s so the 8 s split still fits
// and a slow checkout ends as a failed task, not a row stuck in 'opening'.
export function runGit(cwd,args,deadline=Date.now()+15000) {
  const timeout=deadline-Date.now();
  if (timeout<=0) throw new Error('git timed out');
  const r=spawnSync('git',['-C',cwd,...args],{encoding:'utf8',timeout,killSignal:'SIGKILL',windowsHide:true});
  if (r.error?.code==='ETIMEDOUT') throw new Error('git timed out');
  if (r.error || r.status!==0) throw new Error(r.error?.message || r.stderr.trim() || 'git failed');
  return r.stdout.trim();
}

// Each child edits its own worktree: <repo>-wt/<branch with / replaced by ->, beside the main checkout.
// Outside a Git repository the child shares the orchestrator's directory.
export function allocateWorktree(cwd,task,git=runGit) {
  let common;
  try { common=git(cwd,['rev-parse','--path-format=absolute','--git-common-dir']); } catch { return {cwd}; }
  // A submodule or separate Git directory names its checkout in core.worktree; otherwise it holds .git.
  let tree='';
  try { tree=git(cwd,['--git-dir='+common,'config','core.worktree']); } catch {}
  const repo=tree ? resolve(common,tree) : dirname(common);
  const branch='pane/'+task;
  const path=join(dirname(repo),basename(repo)+'-wt',branch.replaceAll('/','-'));
  git(cwd,['worktree','add','-b',branch,path,'HEAD']);
  return {cwd:path,branch};
}

export function dispatchPane(db, request, {home, script, muxCall=runMux, git}) {
  const deadline=Date.now()+15000;
  git ??= (cwd,args)=>runGit(cwd,args,deadline);
  const {profile,parent,task,prompt}=request;
  const role=roleName(request.role===undefined?'generic':request.role);
  if(role==='orchestrator')throw new Error('Delegated roles cannot open more panes');
  text(profile,'profile',4096); text(parent,'parent',256); text(prompt,'prompt',16000);
  if (typeof task!=='string' || !/^[a-zA-Z0-9_-]{1,80}$/.test(task)) throw new Error('Use a stable task name up to 80 letters, digits, hyphens or underscores');
  const binding=db.prepare(`SELECT p.*,s.pane,s.mux FROM pane_orchestrators p
    JOIN mailbox_sessions s USING(profile,session) WHERE profile=? AND session=?`).get(profile,parent);
  if (!binding || !['tmux','psmux'].includes(binding.mux) || !/^%\d+$/.test(binding.pane)) throw new Error('Start the orchestrator inside a tmux or psmux pane');
  const env={...process.env,...JSON.parse(binding.mux_env)};
  const marker=muxCall(binding.mux,['show-options','-pqv','-t',binding.pane,'@almux_mailbox'],env);
  if (marker!==JSON.stringify([profile,parent])) throw new Error('Orchestrator pane is closed or reassigned');
  reconcileWorkers(db,profile,parent,muxCall);
  const lookup=()=>db.prepare('SELECT child,task,pane,state,error FROM pane_tasks WHERE profile=? AND parent=? AND task=?').get(profile,parent,task);
  const child=randomUUID();
  const hash=createHash('sha256').update(role==='generic'?prompt:JSON.stringify([role,prompt])).digest('hex');
  const context=JSON.stringify({role,cwd:binding.cwd,config_dir:binding.config_dir,feature:binding.feature,mux:binding.mux,live:binding.live});
  db.exec('BEGIN IMMEDIATE');
  try {
    const existing=db.prepare('SELECT prompt_hash FROM pane_tasks WHERE profile=? AND parent=? AND task=?').get(profile,parent,task);
    if (existing) {
      if (existing.prompt_hash!==hash) throw new Error('Task name already used with a different prompt');
      const result=lookup();
      db.exec('COMMIT');
      return result;
    }
    const {active}=db.prepare("SELECT COUNT(*) AS active FROM pane_tasks WHERE profile=? AND parent=? AND state IN ('starting','opening','opened')").get(profile,parent);
    if(active>=4) throw new Error('Four delegated panes are already active');
    db.prepare("INSERT INTO pane_tasks(child,profile,parent,task,prompt,prompt_hash,context,state) VALUES(?,?,?,?,?,?,?,'opening')")
      .run(child,profile,parent,task,prompt,hash,context);
    db.exec('COMMIT');
  } catch(error) {db.exec('ROLLBACK');throw error;}
  let cwd;
  try {
    const tree=allocateWorktree(binding.cwd,task,git);
    cwd=tree.cwd;
    db.prepare('UPDATE pane_tasks SET context=? WHERE child=?').run(JSON.stringify({...JSON.parse(context),...tree}),child);
  } catch (err) {
    db.prepare("UPDATE pane_tasks SET state='failed',error=? WHERE child=?").run('Worktree: '+err.message,child);
    return lookup();
  }
  try {
    const pane=muxCall(binding.mux,['split-window','-d','-P','-F','#{pane_id}','-t',binding.pane,'-c',cwd,
      '--',process.execPath,script,'pane-child',child,home],env);
    if (!/^%\d+$/.test(pane)) throw new Error('Pane manager did not return a pane ID');
    db.prepare("UPDATE pane_tasks SET pane=?,state=CASE WHEN state='opening' THEN 'opened' ELSE state END WHERE child=?").run(pane,child);
  } catch (err) {
    db.prepare("UPDATE pane_tasks SET state='launch-unknown',error=? WHERE child=? AND state='opening'").run(err.message,child);
  }
  return lookup();
}

export function claimPane(db, child) {
  db.exec('BEGIN IMMEDIATE');
  try {
    const job=db.prepare("SELECT * FROM pane_tasks WHERE child=? AND state IN ('opened','opening','launch-unknown') AND prompt IS NOT NULL").get(child);
    if (!job) throw new Error('Unknown or already claimed pane task');
    db.prepare("UPDATE pane_tasks SET state='starting',prompt=NULL,error=NULL WHERE child=?").run(child);
    db.exec('COMMIT');
    return {...job,...JSON.parse(job.context)};
  } catch (error) {db.exec('ROLLBACK'); throw error;}
}
