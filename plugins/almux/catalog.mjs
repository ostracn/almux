import { catalogStartup } from './startup.mjs';
import { initOutcomes, observe, outcomes } from './outcomes.mjs';
import { spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { homedir, tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const manifest = '.claude-plugin/plugin.json';
const number = { type: 'integer', minimum: 0 };
const string = { type: 'string', minLength: 1 };
export const catalogTools = [
  ['catalog_outcomes','Read observed role outcomes, newest first. Use before to paginate.',{before:number},[]],
  ['catalog_inspect', 'Read the active role revision, files, recent lessons and session pin. Supply path to read a file.', { revision: number, path: string }, []],
  ['catalog_feedback', 'Record observed feedback or an improvement opportunity with evidence for future sessions.', { lesson: string, evidence: string }, ['lesson','evidence']],
  ['catalog_history', 'List the role revision history and reasons.', {}, []],
  ['catalog_revise', 'Improve your own role plugin. Apply file changes against base, and validate the plugin. The revision becomes a proposal the owner approves (checks/verify.mjs runs then); new sessions load approved revisions.', {
    outcome_ids:{type:'array',items:{type:'integer',minimum:1}}, base: number, reason: string, evidence: string,
    changes: { type:'array',minItems:1,items:{type:'object',required:['path','content'],additionalProperties:false,properties:{path:string,content:{type:['string','null']}}}}
  }, ['base','reason','evidence','changes']],
  ['catalog_rollback', 'Restore an earlier revision as a new revision, preserving history.', {base:number,target:number,reason:string}, ['base','target','reason']]
];

// Changes that run code, grant tools or permissions, or alter acceptance or escalation rules wait for the owner.
// Only Markdown and plain text activate without review: any other file may run as code or configure Claude.
// Markdown frontmatter (agent tools, skill or command allowed-tools) and inline !`command` lines also need review.
const ruleName=/accept|escalat|permission/i;
// Loose on purpose: anything Claude might read as frontmatter is everything up to the second line starting with ---.
const frontmatter=text=>{
  const lines=(text||'').split(/\r?\n/);
  if(!/^\s*---/.test(lines[0]??''))return '';
  const end=lines.findIndex((line,i)=>i>0 && /^\s*---/.test(line));
  return lines.slice(0,end<0?lines.length:end+1).join('\n');
};
// Inline !`cmd` and fenced ```! blocks both run shell commands.
const shellLine=/!`|`!/;
export function needsReview(before,after) {
  return Object.keys({...before,...after}).filter(path=>before[path]!==after[path] &&
    (!/\.(md|txt)$/i.test(path) || ruleName.test(path) || frontmatter(before[path])!==frontmatter(after[path]) || shellLine.test(after[path]||''))).sort();
}

// ALMUX_ROLE is a free-form label (for example "Inspector"); its catalog uses a lowercase form of it.
export function catalogRole(label) {
  const name=String(label||'').toLowerCase().replace(/[^a-z0-9-]+/g,'-').replace(/^[^a-z]+/,'').slice(0,48).replace(/-+$/,'');
  return name || 'generic';
}

export function roleName(role) {
  if (typeof role !== 'string' || !/^[a-z][a-z0-9-]{0,47}$/.test(role)) throw new Error('Use a lowercase role name of 1 to 48 letters, digits or hyphens');
  return role;
}

// A role with a directory under roles/ ships a plugin as its revision 0; later revisions build on it.
function shipped(role) {
  // Roles live in the owner's own almux home: $ALMUX_HOME/roles/<role> (default ~/.almux/roles/<role>), not in this repo.
  const root=join(process.env.ALMUX_HOME || join(homedir(),'.almux'),'roles',role);
  if(!existsSync(root))return null;
  const files={};
  const walk=(dir,prefix)=>{
    for(const entry of readdirSync(dir,{withFileTypes:true})) {
      const name=prefix+entry.name;
      if(entry.isDirectory())walk(join(dir,entry.name),name+'/');
      else files[name]=readFileSync(join(dir,entry.name),'utf8');
    }
  };
  walk(root,'');
  return files;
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

function runCheck(command,args,cwd,shell=false,input) {
  const result=spawnSync(command,args,{cwd,shell,input,encoding:'utf8',timeout:30000,maxBuffer:1024*1024,windowsHide:true});
  if(result.error || result.status!==0) throw new Error('Catalog check failed: '+(result.error?.message || (result.stderr+result.stdout).slice(-3000) || result.status));
}

// npm installs Claude as claude.cmd on Windows, which Node only runs through a shell; the temp path is quoted.
const claudeValidate=root=>process.platform==='win32'
  ? runCheck('claude plugin validate "'+root+'" --json',[],root,true)
  : runCheck('claude',['plugin','validate',root,'--json'],root);
export function roleCatalog(db,ctx, validatePlugin = claudeValidate, onProposal) {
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
  CREATE TABLE IF NOT EXISTS role_proposals (
    id INTEGER PRIMARY KEY, profile TEXT NOT NULL, role TEXT NOT NULL, base INTEGER NOT NULL, session TEXT,
    reason TEXT NOT NULL, evidence TEXT NOT NULL, files TEXT NOT NULL, review TEXT NOT NULL, outcomes TEXT NOT NULL DEFAULT '[]', state TEXT NOT NULL DEFAULT 'pending',
    created INTEGER NOT NULL DEFAULT(unixepoch())
  );
  CREATE TABLE IF NOT EXISTS role_lessons (
    id INTEGER PRIMARY KEY, profile TEXT,role TEXT,session TEXT,lesson TEXT,evidence TEXT,
    created INTEGER NOT NULL DEFAULT(unixepoch())
  );`);
  // Proposals made before outcome links existed have none.
  if(!db.prepare('SELECT 1 FROM pragma_table_info(?) WHERE name=?').get('role_proposals','outcomes'))
    db.exec("ALTER TABLE role_proposals ADD COLUMN outcomes TEXT NOT NULL DEFAULT '[]'");
  const head=()=>db.prepare('SELECT COALESCE(MAX(revision),0) AS rev FROM role_revisions WHERE profile=? AND role=?').get(...scope).rev;
  function filesAt(rev) {
    if(rev===0) return shipped(role) ?? {[manifest]:JSON.stringify({name:'role-'+role,description:'Evolving catalog for '+role},null,2)+'\n'};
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
  function save(base,files,reason,evidence,session=ctx.session,ids=[]) {
    db.exec('BEGIN IMMEDIATE');
    try {
      if(head()!==base)throw new Error('Role changed: inspect the latest revision before retrying');
      db.prepare('INSERT INTO role_revisions(profile,role,revision,session,reason,evidence,files) VALUES(?,?,?,?,?,?,?)')
        .run(...scope,base+1,session || null,reason,evidence,JSON.stringify(files));
      for(const id of ids) {
        if(!db.prepare('UPDATE role_outcomes SET addressed_revision=? WHERE profile=? AND role=? AND id=? AND addressed_revision IS NULL').run(base+1,...scope,id).changes)
          throw new Error('Outcome is unavailable or already addressed');
      }
      db.exec('COMMIT');
      return {role,revision:base+1};
    } catch(error){db.exec('ROLLBACK');throw error;}
  }
  // checks/verify.mjs runs only for revisions without code changes, or after the owner approves them.
  function replayOf(ids) {
    return ids.map(id=>{
      const row=db.prepare('SELECT source,evidence FROM role_outcomes WHERE profile=? AND role=? AND id=? AND addressed_revision IS NULL').get(...scope,id);
      if(!row)throw new Error('Outcome is unavailable or already addressed');
      return {id,source:row.source,evidence:JSON.parse(row.evidence)};
    });
  }
  function verify(files,replay=[]) {
    if(!Object.hasOwn(files,'checks/verify.mjs'))return;
    const root=snapshot(files);
    try { runCheck(process.execPath,['checks/verify.mjs'],root,false,JSON.stringify(replay)); } finally {discard(root);}
  }
  function propose(base,files,reason,evidence,ids=[]) {
    // Every revision waits for the owner (plan: review changes to permissions, acceptance criteria or escalation
    // rules, which no file check can recognise). review lists the changed files; risky lists those that run code or grant tools.
    const before=filesAt(base);
    const review=Object.keys({...before,...files}).filter(p=>before[p]!==files[p]).sort();
    const risky=needsReview(before,files);
    const r=db.prepare('INSERT INTO role_proposals(profile,role,base,session,reason,evidence,files,review,outcomes) VALUES(?,?,?,?,?,?,?,?,?)')
      .run(...scope,base,ctx.session || null,reason,evidence,JSON.stringify(files),JSON.stringify(review),JSON.stringify(ids));
    const proposal=Number(r.lastInsertRowid);
    onProposal?.({role,proposal,review,risky,reason});
    return {role,proposal,state:'pending',review,risky,
      next:'The owner must approve with: almux mailbox catalog-approve '+JSON.stringify({role,proposal})};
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
      return {revision:rev,root:rev||shipped(role)?snapshot(filesAt(rev)):null};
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
      replayOf(ids);
      if(ids.length && !Object.hasOwn(files,'checks/verify.mjs'))throw new Error('Outcome-linked revisions require checks/verify.mjs');
      const root=snapshot(files);
      try { validatePlugin(root); } finally {discard(root);}
      return propose(base,files,reason,evidence,ids);
    },
    // Owner-only: not offered as a tool, and the CLI refuses it inside a role session.
    approve({proposal,reject=false}) {
      const row=db.prepare("SELECT * FROM role_proposals WHERE id=? AND profile=? AND role=? AND state='pending'").get(proposal,...scope);
      if(!row)throw new Error('No pending proposal '+proposal+' for role '+role);
      if(reject){db.prepare("UPDATE role_proposals SET state='rejected' WHERE id=?").run(proposal);return {role,proposal,state:'rejected'};}
      const files=JSON.parse(row.files), ids=JSON.parse(row.outcomes || '[]');
      // The linked outcomes are replayed to checks/verify.mjs only now, and must still be unaddressed.
      verify(files,replayOf(ids));
      const saved=save(row.base,files,row.reason,row.evidence,row.session,ids);
      db.prepare("UPDATE role_proposals SET state='approved' WHERE id=?").run(proposal);
      return {...saved,proposal,state:'approved'};
    },
    catalog_rollback({base,target,reason}) {
      if(target>=base)throw new Error('Choose an earlier revision');
      if(head()!==base)throw new Error('Stale base revision');
      return propose(base,filesAt(target),reason,'Restored revision '+target);
    }
  };
}
