import { readFileSync, mkdtempSync, rmSync } from 'node:fs';
import { homedir, tmpdir } from 'node:os';
import { isAbsolute, join, resolve } from 'node:path';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { randomUUID } from 'node:crypto';

function object(value, label) {
  if (!value || typeof value !== 'object' || Array.isArray(value)) throw new Error('Invalid '+label);
  return value;
}

function merge(base, override, path='') {
  const result = {...base};
  for (const [name,value] of Object.entries(override)) {
    if (['__proto__','prototype','constructor'].includes(name)) throw new Error('Invalid startup key');
    result[name] = value && typeof value === 'object' && !Array.isArray(value)
      ? merge(result[name] || {}, value, path+'.'+name)
      : (path+'.'+name).endsWith('.permissions.deny') && Array.isArray(value) && Array.isArray(result[name])
        ? [...new Set([...result[name],...value])] : value;
  }
  return result;
}

function validateRewrite(value) {
  const shape={
    startup:{agent_chars:0,sub_skill_chars:0,force_agents:false,strip_spawn_rule:false,force_agents_skip:[],sub_cold:[],sub_ttl:'',system_prefix:false},
    skills:{enabled:true,stub_chars:0,max_full:0,always_full:[],on_demand:[],skill_window:0},
    tools:{enabled:true,cold:[],hot:[],promote_after:0}
  };
  for(const [section,fields] of Object.entries(object(value,'rewrite'))) {
    if(!Object.hasOwn(shape,section))throw new Error('Unknown rewrite section '+section);
    for(const [name,setting] of Object.entries(object(fields,section))) {
      const expected=shape[section][name];
      const valid=Object.hasOwn(shape[section],name) && (Array.isArray(expected)
        ? Array.isArray(setting) && setting.every(v=>typeof v==='string')
        : typeof setting===typeof expected && (typeof expected!=='number' || Number.isSafeInteger(setting) && setting>=0));
      if(!valid || name==='sub_ttl' && !['','1h'].includes(setting))throw new Error('Invalid rewrite setting '+section+'.'+name);
    }
  }
}

export const pythonCommand=env=>env.ALMUX_PYTHON || (process.platform==='win32'?'python':'python3');

export function catalogStartup(source) {
  const policy=object(JSON.parse(source),'catalog startup.json');
  for(const name of Object.keys(policy)) {
    if(!['agent','instructions','rewrite','settings'].includes(name))throw new Error('Unknown role catalog startup field '+name);
  }
  validateRewrite(policy.rewrite ?? {});
  object(policy.settings ?? {},'settings');
  if(policy.instructions!==undefined && typeof policy.instructions!=='string')throw new Error('Expected startup instructions text');
  if(policy.agent!==undefined && !/^[a-z][a-z0-9-]*:[a-z][a-z0-9-]*$/.test(policy.agent))throw new Error('Expected a plugin agent as plugin:agent');
  return policy;
}

export function pinStartup(db, home, profile, role, session, catalogPolicy={}, inheritedDir) {
  db.exec(`CREATE TABLE IF NOT EXISTS startup_sessions (
    profile TEXT, session TEXT, role TEXT NOT NULL, token TEXT NOT NULL UNIQUE, policy TEXT NOT NULL,
    PRIMARY KEY(profile,session))`);
  const read = () => db.prepare('SELECT * FROM startup_sessions WHERE profile=? AND session=?').get(profile,session);
  let row = read();
  if (!row) {
    if (!/^[a-zA-Z0-9_-]{1,64}$/.test(profile)) throw new Error('Expected a named startup profile');
    let profiles = {};
    try { profiles = object(JSON.parse(readFileSync(join(home,'profiles.json'),'utf8')), 'profiles.json'); }
    catch (err) { if (err.code !== 'ENOENT') throw err; }
    if (!Object.hasOwn(profiles,profile) && profile !== 'default') throw new Error('Unknown startup profile '+profile);
    const entry = Object.hasOwn(profiles,profile) ? object(profiles[profile],'profile') : {};
    const roles = object(entry.roles ?? {}, 'roles');
    const defaults = merge(object(entry.defaults ?? {},'defaults'), Object.hasOwn(roles,role) ? object(roles[role],'role settings') : {});
    const policy = merge(defaults,catalogPolicy);
    if(policy.instructions !== undefined && typeof policy.instructions !== 'string') throw new Error('Expected instructions text');
    if(policy.filter) {
      for(const [name,list] of Object.entries(object(policy.filter,'filter'))) {
        if (!['off_plugins','off_hooks','off_skills'].includes(name) || !Array.isArray(list) || !list.every(v=>typeof v==='string'))
          throw new Error('Invalid profile filter '+name);
      }
    }
    validateRewrite(policy.rewrite ?? {});
    policy.cwd = process.cwd();
    policy.memoryHome ??= resolve(process.env.ALMNC_HOME || join(homedir(),'.almnc'));
    if(!isAbsolute(policy.memoryHome)) throw new Error('memoryHome must be absolute');
    policy.configDir = inheritedDir ?? entry.configDir ?? (profile === 'default' ? resolve(process.env.CLAUDE_CONFIG_DIR || join(homedir(),'.claude')) : null);
    if (typeof policy.configDir !== 'string' || !isAbsolute(policy.configDir)) throw new Error('Set an absolute configDir for '+profile);
    for (const key of ['nativeHttps','codeMode','scanOnLaunch']) {
      if(policy[key] !== undefined && typeof policy[key] !== 'boolean') throw new Error('Expected boolean '+key);
    }
    if (policy.memory !== undefined && typeof policy.memory !== 'boolean') throw new Error('Expected boolean memory');
    object(policy.settings ?? {}, 'Claude settings');
    if (!Array.isArray(policy.plugins ?? []) || !(policy.plugins ?? []).every(p=>typeof p === 'string' && isAbsolute(p))) throw new Error('plugins requires absolute paths');
    db.prepare('INSERT OR IGNORE INTO startup_sessions VALUES(?,?,?,?,?)').run(profile,session,role,randomUUID(),JSON.stringify(policy));
    row = read();
  }
  if (row.role !== role) throw new Error('Session belongs to role '+row.role);
  return {...JSON.parse(row.policy),token:row.token};
}

export function configureStartup(policy, env, config, flags, settings, port) {
  env.CLAUDE_CONFIG_DIR=policy.configDir;
  env.ANTHROPIC_BASE_URL='http://127.0.0.1:'+port;
  const bypass=[env.no_proxy,env.NO_PROXY,'127.0.0.1','localhost','::1'].filter(Boolean).join(',');
  env.NO_PROXY=bypass;
  env.no_proxy=bypass;
  const headers=(env.ANTHROPIC_CUSTOM_HEADERS || '').split(/\r?\n/).filter(h=>h && !/^x-almux-startup\s*:/i.test(h));
  env.ANTHROPIC_CUSTOM_HEADERS=[...headers,'x-almux-startup: '+policy.token].join('\n');
  env._CLAUDE_CODE_ASSUME_FIRST_PARTY_BASE_URL ??= '1';
  if (policy.memory) {
    env.ALMNC_HOME=policy.memoryHome;
    config.mcpServers.almnc={command:'almnc',args:['mcp'],env:{ALMNC_HOME:policy.memoryHome}};
    settings.hooks={...settings.hooks,SessionStart:[...(settings.hooks?.SessionStart || []),
      {matcher:'startup|resume|clear|compact',hooks:[{type:'command',command:'almnc memory banner',timeout:10}]}]};
  }
  if (policy.agent) flags.push('--agent',policy.agent);
  if (policy.instructions) flags.push('--append-system-prompt',policy.instructions);
  for(const path of policy.plugins ?? []) flags.push('--plugin-dir',path);
}


export function prepareSettings(policy,env,flags,words) {
  if(!policy.filter && !policy.scanOnLaunch) return {settings:structuredClone(policy.settings || {})};
  if(policy.filter && words.some(word=>['--settings','--setting-sources','--bare','--restricted'].includes(word.split('=')[0])))
    throw new Error('Explicit Claude settings conflict with the selected profile filter');
  const root=mkdtempSync(join(tmpdir(),'almux-profile-'));
  try {
    const prep=spawnSync(pythonCommand(env),['-B','-m','startup.prepare',root],{
      cwd:fileURLToPath(new URL('.',import.meta.url)),env:{...env,CLAUDE_CONFIG_DIR:policy.configDir},
      input:JSON.stringify(policy),encoding:'utf8',stdio:['pipe','pipe','inherit'],timeout:30000
    });
    if(prep.error || prep.status!==0) throw new Error('Failed to prepare the selected startup profile');
    if(policy.filter) flags.push('--add-dir',root,'--setting-sources','project,local');
    return {settings:merge(JSON.parse(prep.stdout),policy.settings || {}),root};
  } catch(error) {rmSync(root,{recursive:true,force:true});throw error;}
}
