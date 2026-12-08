import { cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { createHash } from 'node:crypto';
import { spawnSync } from 'node:child_process';
import { join, resolve } from 'node:path';
import { needsReview } from './catalog.mjs';

const manifest = '.claude-plugin/plugin.json';
const skip = new Set(['.git', 'node_modules']);
const textFile = /\.(md|txt|json|mjs|js|sh|py|ps1|toml|ya?ml)$/i;

function readTree(root) {
  const files = {};
  const walk = (dir, prefix) => {
    for (const e of readdirSync(dir, { withFileTypes: true })) {
      if (skip.has(e.name)) continue;
      const full = join(dir, e.name);
      if (e.isDirectory()) walk(full, prefix + e.name + '/');
      else files[prefix + e.name] = readFileSync(full);
    }
  };
  walk(root, '');
  return files;
}

// Digest of every path and content, so the pin changes if anything in the plugin changes.
export function pinOf(files) {
  const h = createHash('sha256');
  for (const p of Object.keys(files).sort()) { h.update(p + '\0'); h.update(files[p]); h.update('\0'); }
  return h.digest('hex');
}

// What the owner should read before trusting a plugin: code that runs, tools it grants, hooks and MCP servers.
export function scan(files) {
  const after = {};
  for (const [p, b] of Object.entries(files)) after[p] = textFile.test(p) ? b.toString('utf8') : 'binary';
  const notes = needsReview({}, after).map(p => p + ': ' + (/\.(md|txt)$/i.test(p) ? 'frontmatter or inline command' : 'runs code or configures Claude'));
  for (const p of Object.keys(files)) if (/(^|\/)(hooks\.json|\.mcp\.json)$/.test(p)) notes.push(p + ': registers hooks or MCP servers');
  return [...new Set(notes)].sort();
}

const gitUrl = /^(https?:\/\/|ssh:\/\/|file:\/\/|git@)[^\s#]+$/i;
const shorthand = /^[\w.-]+\/[\w.-]+$/;
const gitRef = /^[\w][\w./@^~+-]*$/;

function remoteSpec(source) {
  const hash = source.indexOf('#');
  const url = hash < 0 ? source : source.slice(0, hash);
  const ref = hash < 0 ? '' : source.slice(hash + 1);
  if (!gitUrl.test(url) && !shorthand.test(url)) return null;
  if (hash >= 0 && !gitRef.test(ref)) throw new Error('Invalid git ref after #: ' + ref);
  return { url: shorthand.test(url) ? 'https://github.com/' + url + '.git' : url, ref };
}

function git(cwd, args) {
  const r = spawnSync('git', args, { cwd, encoding: 'utf8', env: { ...process.env, GIT_TERMINAL_PROMPT: '0' } });
  if (r.error) throw new Error('git is required to adopt a remote plugin: ' + r.error.message);
  if (r.status !== 0) throw new Error('git ' + args[0] + ' failed: ' + (r.stderr || r.stdout).trim());
  return r.stdout.trim();
}

// Shallow-fetch one commit of a remote repository into dir and return the commit it resolved to.
function fetchRemote(dir, { url, ref }) {
  git(dir, ['init', '--quiet']);
  git(dir, ['fetch', '--quiet', '--depth', '1', '--no-tags', url, ref || 'HEAD']);
  git(dir, ['checkout', '--quiet', '--detach', 'FETCH_HEAD']);
  return git(dir, ['rev-parse', 'HEAD']);
}

// Adopt a local plugin directory, or a git source (https, ssh, file URL or owner/repo) with an optional #ref.
export function adopt(home, source, name) {
  const remote = existsSync(resolve(source)) ? null : remoteSpec(source);
  if (!remote) return adoptDir(home, resolve(source), name, {});
  mkdirSync(join(home, 'quarantine'), { recursive: true });
  const tmp = mkdtempSync(join(home, 'quarantine', '.fetch-'));
  try {
    const commit = fetchRemote(tmp, remote);
    return adoptDir(home, tmp, name, { origin: remote.url, ...(remote.ref ? { ref: remote.ref } : {}), commit });
  } finally {
    rmSync(tmp, { recursive: true, force: true });
  }
}

// Copy a plugin into quarantine, scan it, then pin it into the shared catalog with its provenance.
function adoptDir(home, src, name, provenance) {
  if (!existsSync(join(src, manifest))) throw new Error('Not a Claude plugin: ' + join(src, manifest) + ' is missing');
  const meta = JSON.parse(readFileSync(join(src, manifest), 'utf8'));
  const id = name || meta.name;
  if (!/^[a-z][a-z0-9-]{0,47}$/.test(id || '')) throw new Error('Use a lowercase plugin name of 1 to 48 letters, digits or hyphens');
  const dest = join(home, 'catalog', id);
  if (existsSync(dest)) throw new Error('Plugin ' + id + ' is already adopted; run almux unadopt ' + id + ' first');
  const quarantine = join(home, 'quarantine', id);
  rmSync(quarantine, { recursive: true, force: true });
  mkdirSync(join(home, 'quarantine'), { recursive: true });
  cpSync(src, quarantine, { recursive: true, filter: s => !skip.has(s.split(/[\\/]/).pop()) });
  const files = readTree(quarantine);
  const record = { name: id, origin: src, ...provenance, pinned: pinOf(files), files: Object.keys(files).length, findings: scan(files), adoptedAt: new Date().toISOString() };
  mkdirSync(join(home, 'catalog'), { recursive: true });
  renameSync(quarantine, dest);
  writeFileSync(join(home, 'catalog', id + '.provenance.json'), JSON.stringify(record, null, 2) + '\n');
  return record;
}

export function unadopt(home, name) {
  const dest = join(home, 'catalog', name);
  if (!existsSync(dest)) throw new Error('No adopted plugin ' + name);
  rmSync(dest, { recursive: true, force: true });
  rmSync(join(home, 'catalog', name + '.provenance.json'), { force: true });
  return 'Removed ' + name;
}

// Re-hash the catalog copy against its pin, so a change after adoption is visible.
export function verify(home, name) {
  const dest = join(home, 'catalog', name);
  const prov = join(home, 'catalog', name + '.provenance.json');
  if (!existsSync(dest) || !existsSync(prov)) throw new Error('No adopted plugin ' + name);
  const pinned = JSON.parse(readFileSync(prov, 'utf8')).pinned;
  const now = pinOf(readTree(dest));
  return { name, pinned, now, ok: now === pinned };
}

export function listAdopted(home) {
  const root = join(home, 'catalog');
  if (!existsSync(root)) return [];
  return readdirSync(root).filter(n => n.endsWith('.provenance.json')).map(n => JSON.parse(readFileSync(join(root, n), 'utf8')));
}

// Add or remove an adopted plugin's catalog path in one role's plugins list in profiles.json.
export function assign(home, profile, role, name, remove = false) {
  const dest = join(home, 'catalog', name);
  if (!existsSync(dest)) throw new Error('No adopted plugin ' + name);
  const file = join(home, 'profiles.json');
  const profiles = existsSync(file) ? JSON.parse(readFileSync(file, 'utf8')) : {};
  const r = ((profiles[profile] ??= {}).roles ??= {})[role] ??= {};
  const plugins = new Set(r.plugins || []);
  if (remove) plugins.delete(dest); else plugins.add(dest);
  r.plugins = [...plugins];
  writeFileSync(file, JSON.stringify(profiles, null, 2) + '\n');
  return (remove ? 'Removed ' : 'Added ') + name + (remove ? ' from ' : ' to ') + profile + '/' + role;
}
