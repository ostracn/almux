import {createHash} from 'node:crypto';

export function initOutcomes(db) {
  db.exec(`CREATE TABLE IF NOT EXISTS role_outcomes (
    id INTEGER PRIMARY KEY, profile TEXT NOT NULL, role TEXT NOT NULL,
    session TEXT NOT NULL, source TEXT NOT NULL, event_key TEXT NOT NULL,
    evidence TEXT NOT NULL, observed_revision INTEGER, addressed_revision INTEGER,
    created INTEGER NOT NULL DEFAULT(unixepoch()), UNIQUE(profile,session,source,event_key)
  );
  CREATE INDEX IF NOT EXISTS outcomes_scope ON role_outcomes(profile,role,id);`);
}

export function observe(db,ctx,source,key,evidence) {
  initOutcomes(db);
  const pins=db.prepare("SELECT 1 FROM sqlite_master WHERE type='table' AND name='role_pins'").get();
  const pin=pins && db.prepare('SELECT revision,role FROM role_pins WHERE profile=? AND session=?').get(ctx.profile,ctx.session);
  db.prepare(`INSERT INTO role_outcomes(profile,role,session,source,event_key,evidence,observed_revision)
    VALUES(?,?,?,?,?,?,?) ON CONFLICT(profile,session,source,event_key) DO NOTHING`)
    .run(ctx.profile,pin?.role || ctx.role,ctx.session,source,key,JSON.stringify(evidence),pin?.revision ?? null);
  return db.prepare('SELECT id FROM role_outcomes WHERE profile=? AND session=? AND source=? AND event_key=?').get(ctx.profile,ctx.session,source,key);
}

export function outcomes(db,ctx,before=Number.MAX_SAFE_INTEGER) {
  return db.prepare(`SELECT id,session,source,evidence,observed_revision,addressed_revision,created FROM role_outcomes
    WHERE profile=? AND role=? AND id<? ORDER BY id DESC LIMIT 25`).all(ctx.profile,ctx.role,before)
    .map(row=>({...row,evidence:JSON.parse(row.evidence)}));
}

export function reviewWorker(db,ctx,{child,verdict,reason}) {
  const job=db.prepare(`SELECT t.context,l.report FROM pane_tasks t JOIN worker_lifecycle l USING(child)
    WHERE t.child=? AND t.profile=? AND t.parent=?`).get(child,ctx.profile,ctx.session);
  if(!job?.report)throw new Error('No finished worker for this parent and profile');
  const report=JSON.parse(job.report);
  const key=createHash('sha256').update(JSON.stringify([verdict,reason])).digest('hex');
  return observe(db,{profile:ctx.profile,session:child,role:JSON.parse(job.context).role || 'generic'},
    'parent-review',key,{verdict,reason,reviewer:ctx.session,commit:report.commit,checks:report.checks});
}
