import { posix } from 'node:path';
import { observe } from './outcomes.mjs';
import { finishWorker } from './workers.mjs';

const sha=/^[0-9a-f]{7,40}$/;
const text=(value,label)=>{if(typeof value!=='string'||!value.trim())throw new Error('Invalid '+label);return value;};
const list=(value,label,item)=>{
  if(!Array.isArray(value))throw new Error('Invalid '+label);
  value.forEach(item);
  return value;
};

export function initInspections(db) {
  db.exec(`CREATE TABLE IF NOT EXISTS inspections (
    id INTEGER PRIMARY KEY, profile TEXT NOT NULL, session TEXT NOT NULL, request TEXT NOT NULL,
    verdict TEXT NOT NULL, report TEXT NOT NULL, created INTEGER NOT NULL DEFAULT(unixepoch()),
    UNIQUE(profile,session)
  )`);
}

// The report keeps the field names of almnc's inspector verdict so almnc can read it unchanged.
export function checkVerdict(input) {
  const {request,verdict,findings=[],suite=[],sources=[],runs,tests_commit}=input;
  const parts=text(request,'request').split(/ +/);
  if(parts.length!==4||parts[0]!=='INSPECT'||!/^[\w.-]+\/[\w.-]+#\d+$/.test(parts[1])||!sha.test(parts[2])||!sha.test(parts[3]))
    throw new Error('Expected request INSPECT OWNER/REPO#NUMBER BASE_SHA HEAD_SHA');
  if(!['PASS','FAIL'].includes(verdict))throw new Error('Invalid verdict');
  list(findings,'findings',f=>{
    for(const key of ['path','issue'])text(f?.[key],'finding '+key);
    if(!Number.isSafeInteger(f.line)||f.line<1)throw new Error('Invalid finding line');
    if(!['new','existing'].includes(f.origin))throw new Error('Invalid finding origin');
    for(const key of ['path','content','command'])text(f.test?.[key],'finding test '+key);
    if(/^(?:[A-Za-z]:)?[\\/]/.test(f.test.path)||posix.normalize(f.test.path.replaceAll('\\','/')).split('/').includes('..'))
      throw new Error('A finding test path must stay inside the repository');
  });
  list(suite,'suite',c=>text(c,'suite command'));
  list(sources,'sources',c=>text(c,'source'));
  if(!list(runs,'runs',r=>{
    text(r?.command,'run command');if(typeof r.output!=='string')throw new Error('Invalid run output');
    if(!Number.isSafeInteger(r.exit))throw new Error('Invalid run exit');
  }).length)throw new Error('A verdict needs the runs behind it');
  if(verdict==='PASS'&&(findings.length||!sources.length))throw new Error('A PASS has no findings and at least one source');
  if(verdict==='FAIL'&&(!findings.length||!suite.length||!/^[0-9a-f]{40}$/.test(tests_commit||'')))
    throw new Error('A FAIL needs findings, the suite commands and the full sha of the regression-test commit');
  return {request:parts.join(' '),verdict,findings,...(verdict==='FAIL'?{tests_commit}:{}),suite,sources,runs};
}

export function recordVerdict(db,ctx,input,notify) {
  if(!ctx.session)throw new Error('Record a verdict from a session');
  const report=checkVerdict(input);
  const body=JSON.stringify(report);
  db.exec('BEGIN IMMEDIATE');
  let id,fresh=false;
  try {
    const old=db.prepare('SELECT id,report FROM inspections WHERE profile=? AND session=?').get(ctx.profile,ctx.session);
    if(old){
      if(old.report!==body)throw new Error('This session already recorded a different verdict: one inspection per revision');
      id=old.id;
    } else {
      id=Number(db.prepare('INSERT INTO inspections(profile,session,request,verdict,report) VALUES(?,?,?,?,?)')
        .run(ctx.profile,ctx.session,report.request,report.verdict,body).lastInsertRowid);
      observe(db,ctx,'inspection',report.request,{id,verdict:report.verdict,findings:report.findings.length});
      fresh=true;
    }
    db.exec('COMMIT');
  } catch(error){db.exec('ROLLBACK');throw error;}
  const summary='Inspection '+report.verdict+' for '+report.request+' ('+report.findings.length+' findings)';
  if(db.prepare('SELECT 1 FROM pane_tasks WHERE profile=? AND child=?').get(ctx.profile,ctx.session))
    finishWorker(db,ctx.profile,ctx.session,'completed',summary,body,true);
  else if(fresh)notify(summary+'. Read it with: almux mailbox inspections '+JSON.stringify({id}));
  return {id,verdict:report.verdict};
}

export function inspections(db,ctx,{id}={}) {
  if(id!==undefined){
    const row=db.prepare('SELECT report FROM inspections WHERE id=? AND profile=?').get(id,ctx.profile);
    if(!row)throw new Error('Unknown inspection');
    return JSON.parse(row.report);
  }
  return db.prepare('SELECT id,session,request,verdict,created FROM inspections WHERE profile=? ORDER BY id DESC LIMIT 25').all(ctx.profile);
}
