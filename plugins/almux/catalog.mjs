import { catalogStartup } from './startup.mjs';
import { initOutcomes, observe, outcomes } from './outcomes.mjs';
import { spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';

const manifest = '.claude-plugin/plugin.json';
const number = { type: 'integer', minimum: 0 };
const string = { type: 'string', minLength: 1 };
export const catalogTools = [
  ['catalog_outcomes','Read observed role outcomes, newest first. Use before to paginate.',{before:number},[]],
  ['catalog_inspect', 'Read the active role revision, files, recent lessons and session pin. Supply path to read a file.', { revision: number, path: string }, []],
  ['catalog_feedback', 'Record observed feedback or an improvement opportunity with evidence for future sessions.', { lesson: string, evidence: string }, ['lesson','evidence']],
  ['catalog_history', 'List the role revision history and reasons.', {}, []],
  ['catalog_revise', 'Improve your own role plugin. Apply file changes against base, validate the plugin, run checks/verify.mjs if present, and activate atomically. New sessions load it.', {
    outcome_ids:{type:'array',items:{type:'integer',minimum:1}}, base: number, reason: string, evidence: string,
    changes: { type:'array',minItems:1,items:{type:'object',required:['path','content'],additionalProperties:false,properties:{path:string,content:{type:['string','null']}}}}
  }, ['base','reason','evidence','changes']],
  ['catalog_rollback', 'Restore an earlier revision as a new revision, preserving history.', {base:number,target:number,reason:string}, ['base','target','reason']]
];

export function roleName(role) {
  if (typeof role !== 'string' || !/^[a-z][a-z0-9-]{0,47}$/.test(role)) throw new Error('Use a lowercase role name of 1 to 48 letters, digits or hyphens');
  return role;
}

function fileName(path) {
  if (typeof path !== 'string' || path.length>240 || path.split('/').some(part =>
    !/^[A-Za-z0-9_.-]+$/.test(part) || part.endsWith('.') || ['.git','__proto__','constructor','prototype'].includes(part.toLowerCase()) ||
    /^(con|prn|aux|nul|com[1-9]|lpt[1-9])(\.|$)/i.test(part))) throw new Error('Invalid relative catalog path');
  return path;
}

function snapshot(files) {
  const root=mkdtempSync(join(tmpdir(),'almux-role-'));
  try {
    for (const [name,content] of Object.entries(files)) {
      const dest=join(root,fileName(name));
      mkdirSync(dirname(dest),{recursive:true});
      writeFileSync(dest,content,{flag:'wx',mode:0o700});
    }
    return root;
  } catch(error) { discard(root); throw error; }
}
export function discard(root) { if(root) rmSync(root,{recursive:true,force:true}); }

function runCheck(command,args,cwd,input) {
  const result=spawnSync(command,args,{cwd,input,encoding:'utf8',timeout:30000,maxBuffer:1024*1024,windowsHide:true});
  if(result.error || result.status!==0) throw new Error('Catalog check failed: '+(result.error?.message || (result.stderr+result.stdout).slice(-3000) || result.status));
}

export function roleCatalog(db,ctx, validatePlugin = root=>runCheck('claude',['plugin','validate',root,'--json'],root)) {
  initOutcomes(db);
  const role=roleName(ctx.role), scope=[ctx.profile,role];
  db.exec(`CREATE TABLE IF NOT EXISTS role_revisions (
    profile TEXT NOT NULL, role TEXT NOT NULL, revision INTEGER NOT NULL,
    session TEXT, reason TEXT NOT NULL, evidence TEXT NOT NULL, files TEXT NOT NULL,
    created INTEGER NOT NULL DEFAULT(unixepoch()), PRIMARY KEY(profile,role,revision)
  );
  CREATE TABLE IF NOT EXISTS role_pins (
    profile TEXT,session TEXT,role TEXT,revision INTEGER NOT NULL, PRIMARY KEY(profile,session)
  );
  CREATE TABLE IF NOT EXISTS role_lessons (
    id INTEGER PRIMARY KEY, profile TEXT,role TEXT,session TEXT,lesson TEXT,evidence TEXT,
    created INTEGER NOT NULL DEFAULT(unixepoch())
  );`);
  const head=()=>db.prepare('SELECT COALESCE(MAX(revision),0) AS rev FROM role_revisions WHERE profile=? AND role=?').get(...scope).rev;
  function filesAt(rev) {
    if(rev===0) return {[manifest]:JSON.stringify({name:'role-'+role,description:'Evolving catalog for '+role},null,2)+'\n'};
    const row=db.prepare('SELECT files FROM role_revisions WHERE profile=? AND role=? AND revision=?').get(...scope,rev);
    if(!row)throw new Error('Unknown role revision');
    return JSON.parse(row.files);
  }
  function pin(session) {
    db.prepare(`INSERT INTO role_pins(profile,session,role,revision) SELECT ?,?,?,COALESCE(MAX(revision),0)
      FROM role_revisions WHERE profile=? AND role=? ON CONFLICT(profile,session) DO NOTHING`).run(ctx.profile,session,role,...scope);
    const row=db.prepare('SELECT role,revision FROM role_pins WHERE profile=? AND session=?').get(ctx.profile,session);
    if(row.role!==role)throw new Error('Session belongs to role '+row.role);
    return row.revision;
  }
  function save(base,files,reason,evidence,ids=[]) {
    db.exec('BEGIN IMMEDIATE');
    try {
      if(head()!==base)throw new Error('Role changed: inspect the latest revision before retrying');
      db.prepare('INSERT INTO role_revisions(profile,role,revision,session,reason,evidence,files) VALUES(?,?,?,?,?,?,?)')
        .run(...scope,base+1,ctx.session || null,reason,evidence,JSON.stringify(files));
      for(const id of ids) {
        if(!db.prepare('UPDATE role_outcomes SET addressed_revision=? WHERE profile=? AND role=? AND id=? AND addressed_revision IS NULL').run(base+1,...scope,id).changes)
          throw new Error('Outcome is unavailable or already addressed');
      }
      db.exec('COMMIT');
      return {role,revision:base+1};
    } catch(error){db.exec('ROLLBACK');throw error;}
  }
  return {
    catalog_outcomes({before}={}) {return outcomes(db,ctx,before);},
    pinnedRole(session) {
      return db.prepare('SELECT role FROM role_pins WHERE profile=? AND session=?').get(ctx.profile,session)?.role;
    },
    pin,
    startup(session) {
      const source=filesAt(pin(session))['startup.json'];
      return source === undefined ? {} : catalogStartup(source);
    },
    launch(session) {
      const rev=pin(session);
      return {revision:rev,root:rev?snapshot(filesAt(rev)):null};
    },
    catalog_inspect({revision=head(),path}={}) {
      const files=filesAt(revision);
      if(path!==undefined) {
        if(!Object.hasOwn(files,fileName(path)))throw new Error('Unknown file');
        return {revision,path,content:files[path]};
      }
      const pinned=db.prepare('SELECT revision FROM role_pins WHERE profile=? AND session=? AND role=?').get(ctx.profile,ctx.session || '',role);
      const lessons=db.prepare('SELECT id,session,lesson,evidence,created FROM role_lessons WHERE profile=? AND role=? ORDER BY id DESC LIMIT 25').all(...scope);
      const recentOutcomes=outcomes(db,ctx);
      return {role,active:head(),revision,recentOutcomes,pinned:pinned?.revision??null,files:Object.keys(files).sort(),lessons};
    },
    catalog_feedback({lesson,evidence}) {
      db.exec('BEGIN IMMEDIATE');
      try {
      const r=db.prepare('INSERT INTO role_lessons(profile,role,session,lesson,evidence) VALUES(?,?,?,?,?)').run(...scope,ctx.session || null,lesson,evidence);
      const id=Number(r.lastInsertRowid);
      if(ctx.session)observe(db,ctx,'feedback',String(id),{lesson,evidence});
      db.exec('COMMIT');
      return {id};
      } catch(error){db.exec('ROLLBACK');throw error;}
    },
    catalog_history() {
      return db.prepare('SELECT revision,session,reason,evidence,created FROM role_revisions WHERE profile=? AND role=? ORDER BY revision DESC').all(...scope);
    },
    catalog_revise({base,changes,reason,evidence,outcome_ids:ids=[]}) {
      if(head()!==base)throw new Error('Stale base revision');
      if(!Array.isArray(changes)||!changes.length)throw new Error('Supply file changes');
      const files=filesAt(base);
      for(const change of changes) {
        const path=fileName(change?.path);
        if(change.content===null)delete files[path];
        else if(typeof change.content==='string')files[path]=change.content;
        else throw new Error('File content must be text or null');
      }
      if(JSON.parse(files[manifest] || '{}').name!=='role-'+role)throw new Error('Keep the role plugin name role-'+role);
      const seen=new Set();
      for(const path of Object.keys(files)){
        const key=path.toLowerCase();
        if(seen.has(key))throw new Error('Case-colliding catalog paths');
        seen.add(key);
        if(key.endsWith('.json'))JSON.parse(files[path]);
      }
      if(Object.hasOwn(files,'startup.json'))catalogStartup(files['startup.json']);
      if(!Array.isArray(ids) || ids.length>25 || ids.some(id=>!Number.isSafeInteger(id) || id<1) || new Set(ids).size!==ids.length)throw new Error('Invalid outcome IDs');
      const replay=ids.map(id=>{
        const row=db.prepare('SELECT source,evidence FROM role_outcomes WHERE profile=? AND role=? AND id=? AND addressed_revision IS NULL').get(...scope,id);
        if(!row)throw new Error('Outcome is unavailable or already addressed');
        return {id,source:row.source,evidence:JSON.parse(row.evidence)};
      });
      if(ids.length && !Object.hasOwn(files,'checks/verify.mjs'))throw new Error('Outcome-linked revisions require checks/verify.mjs');
      const root=snapshot(files);
      try {
        validatePlugin(root);
        if(Object.hasOwn(files,'checks/verify.mjs'))runCheck(process.execPath,['checks/verify.mjs'],root,JSON.stringify(replay));
      } finally {discard(root);}
      return save(base,files,reason,evidence,ids);
    },
    catalog_rollback({base,target,reason}) {
      if(target>=base)throw new Error('Choose an earlier revision');
      return save(base,filesAt(target),reason,'Restored revision '+target);
    }
  };
}
