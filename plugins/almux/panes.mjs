import { createHash, randomUUID } from 'node:crypto';
import { spawnSync } from 'node:child_process';
import { initWorkers, reconcileWorkers, workers } from './workers.mjs';
import { readFileSync } from 'node:fs';
import { basename, dirname, join, resolve } from 'node:path';
import { roleName } from './catalog.mjs';
import { text } from './store.mjs';
import { identityOf } from './identity.mjs';

export function initPanes(db) {
  db.exec(`CREATE TABLE IF NOT EXISTS pane_orchestrators (
    profile TEXT, session TEXT, cwd TEXT NOT NULL, config_dir TEXT NOT NULL,
    feature TEXT NOT NULL, mux_env TEXT NOT NULL, live INTEGER NOT NULL,
    PRIMARY KEY(profile,session)
  );
  CREATE TABLE IF NOT EXISTS pane_tasks (
    child TEXT PRIMARY KEY, profile TEXT NOT NULL, parent TEXT NOT NULL, task TEXT NOT NULL,
    prompt TEXT, prompt_hash TEXT NOT NULL, context TEXT NOT NULL, pane TEXT, state TEXT NOT NULL, error TEXT, UNIQUE(profile,parent,task)
  );
  CREATE TABLE IF NOT EXISTS pane_limit_events (
    id INTEGER PRIMARY KEY, profile TEXT NOT NULL, parent TEXT NOT NULL, task TEXT, kind TEXT NOT NULL,
    detail TEXT NOT NULL, created INTEGER NOT NULL DEFAULT(unixepoch())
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

export function paneLimits(home, profile, role, topLevel=false) {
  let entry={};
  try {
    const all=JSON.parse(readFileSync(join(home,'profiles.json'),'utf8'));
    if (all && typeof all==='object' && Object.hasOwn(all,profile)) entry=all[profile] ?? {};
  } catch (err) { if (err.code!=='ENOENT') throw new Error('profiles.json: '+err.message); }
  const panes=entry.panes ?? {};
  const count=(key,fallback,min)=>{
    const v=panes[key] ?? fallback;
    if (!Number.isSafeInteger(v) || v<min) throw new Error('profiles.json: panes.'+key+' must be an integer of at least '+min);
    return v;
  };
  const limits={max_concurrent:count('max_concurrent',4,1),max_depth:count('max_depth',2,1),stagger_seconds:count('stagger_seconds',60,0)};
  if (role===undefined) return limits;
  const children=entry.roles?.[role]?.children;
  if (children!==undefined && (!Array.isArray(children) || !children.every(c=>typeof c==='string')))
    throw new Error('profiles.json: roles.'+role+'.children must be a list of role names');
  return {...limits,children:children ?? (role==='orchestrator' || topLevel ? null : [])};
}

export function paneRoot(db, session) {
  let root=session;
  const seen=new Set();
  for (let id=session; id && !seen.has(id); id=identityOf(db,id)?.parent) { seen.add(id); root=id; }
  return root;
}

export function paneDepth(db, session) {
  let depth=0;
  const seen=new Set();
  for (let id=session; id && !seen.has(id); id=identityOf(db,id)?.parent) { seen.add(id); depth++; }
  return depth-1;
}

function limitEvent(db, profile, parent, task, kind, detail) {
  db.prepare('INSERT INTO pane_limit_events(profile,parent,task,kind,detail) VALUES(?,?,?,?,?)').run(profile,parent,task ?? null,kind,detail);
}

export function dispatchPane(db, request, {home, script, muxCall=runMux, git}) {
  const deadline=Date.now()+15000;
  git ??= (cwd,args)=>runGit(cwd,args,deadline);
  const {profile,parent,task,prompt}=request;
  const role=roleName(request.role===undefined?'generic':request.role);
  text(profile,'profile',4096); text(parent,'parent',256); text(prompt,'prompt',16000);
  if (typeof task!=='string' || !/^[a-zA-Z0-9_-]{1,80}$/.test(task)) throw new Error('Use a stable task name up to 80 letters, digits, hyphens or underscores');
  const parentIdentity=identityOf(db,parent);
  const depth=paneDepth(db,parent)+1;
  const limits=paneLimits(home,profile,parentIdentity?.role ?? 'orchestrator',depth===1);
  const refuse=message=>{limitEvent(db,profile,parent,task,'refused',message);throw new Error(message);};
  if (limits.children && !limits.children.includes(role))
    refuse('Limit roles.'+(parentIdentity?.role ?? 'orchestrator')+'.children: role '+role+' is not a permitted child role (allowed: '+(limits.children.join(', ') || 'none')+')');
  if (depth>limits.max_depth) refuse('Limit panes.max_depth='+limits.max_depth+' reached: a child here would be at depth '+depth);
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
    const {active}=db.prepare(`WITH RECURSIVE tree(session) AS (
      SELECT ? UNION SELECT s.session FROM session_identities s JOIN tree ON json_extract(s.identity,'$.parent')=tree.session)
      SELECT COUNT(*) AS active FROM pane_tasks WHERE profile=? AND state IN ('starting','opening','opened')
      AND parent IN (SELECT session FROM tree)`).get(paneRoot(db,parent),profile);
    if(active>=limits.max_concurrent) throw Object.assign(new Error('Limit panes.max_concurrent='+limits.max_concurrent+' reached: '+active+' delegated panes are already active in this session tree'),{limit:true});
    db.prepare("INSERT INTO pane_tasks(child,profile,parent,task,prompt,prompt_hash,context,state) VALUES(?,?,?,?,?,?,?,'opening')")
      .run(child,profile,parent,task,prompt,hash,context);
    db.exec('COMMIT');
  } catch(error) {
    db.exec('ROLLBACK');
    if (error.limit) limitEvent(db,profile,parent,task,'refused',error.message);
    throw error;
  }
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

function cacheSeen(db, session) {
  try {
    return Boolean(db.prepare('SELECT 1 FROM calls WHERE session=? AND (cache_read>0 OR cache_write>0)').get(session));
  } catch (err) { if (/no such table/.test(err.message)) return false; throw err; }
}

export async function staggerLaunch(db, job, seconds, pause=ms=>new Promise(done=>setTimeout(done,ms))) {
  const previous=db.prepare(`SELECT child,task FROM pane_tasks WHERE profile=? AND rowid<(SELECT rowid FROM pane_tasks WHERE child=?)
    ORDER BY rowid DESC LIMIT 1`).get(job.profile,job.child);
  if (!previous || seconds<=0) return null;
  const active=()=>db.prepare("SELECT 1 FROM pane_tasks WHERE child=? AND state IN ('opening','opened','starting')").get(previous.child);
  const start=Date.now();
  let reason='timeout';
  while (Date.now()-start<seconds*1000) {
    if (cacheSeen(db,previous.child)) { reason='cache'; break; }
    if (!active()) { reason='previous ended'; break; }
    await pause(250);
  }
  const waited={after:previous.task,reason,waited_ms:Date.now()-start};
  limitEvent(db,job.profile,job.parent,job.task,'staggered',JSON.stringify(waited));
  return waited;
}
