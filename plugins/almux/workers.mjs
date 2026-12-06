import { observe } from './outcomes.mjs';
import { spawnSync } from 'node:child_process';

export function initWorkers(db) {
  db.exec(`CREATE TABLE IF NOT EXISTS worker_lifecycle (
    child TEXT PRIMARY KEY, created INTEGER NOT NULL DEFAULT(unixepoch()), report TEXT
  );
  CREATE TRIGGER IF NOT EXISTS track_worker AFTER INSERT ON pane_tasks BEGIN
    INSERT OR IGNORE INTO worker_lifecycle(child) VALUES(NEW.child);
  END;
  INSERT OR IGNORE INTO worker_lifecycle(child) SELECT child FROM pane_tasks;`);
}

function git(cwd,args) {
  const r=spawnSync('git',['-C',cwd,...args],{encoding:'utf8',timeout:4000,windowsHide:true});
  return r.status===0?r.stdout.trim() || null:null;
}

export function finishWorker(db,profile,child,state,summary,checks='',explicit=false) {
  const task=db.prepare('SELECT * FROM pane_tasks WHERE profile=? AND child=?').get(profile,child);
  if(!task)throw new Error('Unknown delegated worker');
  const ctx=JSON.parse(task.context);
  const commit=git(ctx.cwd,['rev-parse','HEAD']);
  const branch=git(ctx.cwd,['branch','--show-current']);
  db.exec('BEGIN IMMEDIATE');
  try {
    const old=db.prepare('SELECT report FROM worker_lifecycle WHERE child=?').get(child);
    if(old?.report) {
      const saved=JSON.parse(old.report);
      if(explicit && (saved.state!==state || saved.summary!==summary || saved.checks!==checks))
        throw new Error('Worker already has a different terminal report');
      db.exec('COMMIT');
      return saved;
    }
    const report={task:task.task,child,state,summary,branch,commit,checks};
    const body=JSON.stringify(report);
    observe(db,{profile,session:child,role:ctx.role || 'generic'},'worker-result',child,report);
    db.prepare('UPDATE pane_tasks SET state=?,error=? WHERE child=?').run(state,state==='failed'?summary:null,child);
    db.prepare('UPDATE worker_lifecycle SET report=? WHERE child=?').run(body,child);
    db.prepare("INSERT INTO mailbox_items(profile,sender,recipient,role,feature,kind,body) VALUES(?,?,?,?,?,'update',?)")
      .run(profile,child,task.parent,ctx.role || 'generic',ctx.feature || task.task,body);
    db.exec('COMMIT');
    return report;
  } catch(error){db.exec('ROLLBACK');throw error;}
}

export function workers(db,profile,parent) {
  return db.prepare(`SELECT t.task,t.child,t.pane,
    CASE WHEN t.state IN ('starting','opened') AND EXISTS(
      SELECT 1 FROM mailbox_items m WHERE m.profile=t.profile AND m.sender=t.child
      AND m.recipient='owner' AND m.kind='question' AND m.answer IS NULL
    ) THEN 'waiting-on-owner' ELSE t.state END AS state,l.report,t.error
    FROM pane_tasks t JOIN worker_lifecycle l USING(child)
    WHERE t.profile=? AND t.parent=? ORDER BY t.rowid DESC`).all(profile,parent)
    .map(r=>({...r,report:r.report?JSON.parse(r.report):null}));
}

export function reconcileWorkers(db,profile,parent,muxCall) {
  const tasks=db.prepare(`SELECT t.child,t.pane,t.state FROM pane_tasks t JOIN worker_lifecycle l USING(child)
    WHERE t.profile=? AND t.parent=? AND l.report IS NULL AND l.created<unixepoch()-30
    AND t.state IN ('starting','opening','opened','launch-unknown')`).all(profile,parent);
  if(!tasks.length)return;
  const binding=db.prepare('SELECT mux_env FROM pane_orchestrators WHERE profile=? AND session=?').get(profile,parent);
  const mux=db.prepare('SELECT mux FROM mailbox_sessions WHERE profile=? AND session=?').get(profile,parent)?.mux;
  if(!binding || !['tmux','psmux'].includes(mux))return;
  let panes;
  try {
    const raw=muxCall(mux,['list-panes','-a','-F','#{pane_id} #{@almux_mailbox}'],{...process.env,...JSON.parse(binding.mux_env)});
    if (!raw.trim()) return; // A successful empty listing cannot establish the parent server identity.
    panes=new Map(raw.split(/\r?\n/).filter(Boolean).map(line=>{
      const m=/^(%\d+)(?: (.*))?$/.exec(line);
      if(!m)throw new Error('Unexpected pane listing');
      return [m[1],m[2] || ''];
    }));
  }catch{return;} // A disconnected client cannot prove that a worker died.
  if (![...panes.values()].includes(JSON.stringify([profile,parent]))) return;
  for(const task of tasks){
    const marker=JSON.stringify([profile,task.child]);
    if([...panes.values()].includes(marker))continue;
    if(task.pane && panes.has(task.pane) && !panes.get(task.pane))continue;
    finishWorker(db,profile,task.child,'disappeared','Worker pane is absent or reassigned');
  }
}
