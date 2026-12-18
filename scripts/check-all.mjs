#!/usr/bin/env node
// Push gate: only what must hold before code leaves the machine: no secrets, and each changed file lints clean. Everything else is CI.
// shortcut: checks the commits about to be pushed, not the working tree; no type check (needs cargo, CI runs it)
import { existsSync, readFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { execFileSync, spawnSync } from 'node:child_process';
import { pathToFileURL } from 'node:url';
import { SECRET_PATTERNS } from './lint-quality.mjs';

const EMPTY_TREE = '4b825dc642cb6eb9a060e54bf8d69288fbee4904';

function defaultGit(args, cwd) {
  return execFileSync('git', args, { cwd, encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'], maxBuffer: 64 * 1024 * 1024 }).trim();
}

export function parseAddedLines(patch) {
  const out = [];
  let path = null;
  let line = 0;
  let inHunk = false;
  for (const raw of patch.split('\n')) {
    if (raw.startsWith('diff ')) { inHunk = false; path = null; continue; }
    if (!inHunk && raw.startsWith('+++ ')) {
      const p = raw.slice(4).replace(/\r$/, '');
      path = p === '/dev/null' ? null : p.replace(/^b\//, '');
      continue;
    }
    const h = /^@@ -\d+(?:,\d+)? \+(\d+)(?:,(\d+))? @@/.exec(raw);
    if (h) { inHunk = true; line = Number(h[1]); continue; }
    if (!inHunk || path === null) continue;
    if (raw.startsWith('+')) {
      out.push({ path, line, text: raw.slice(1).replace(/\r$/, '') });
      line++;
    }
  }
  return out;
}

export function findSecrets(patch, patterns = SECRET_PATTERNS) {
  const found = [];
  for (const { path, line, text } of parseAddedLines(patch)) {
    if (path.startsWith('scripts/test/') || path === 'scripts/lint-quality.mjs') continue;
    for (const { name, re } of patterns) {
      if (re.test(text)) found.push(path + ':' + line + ': possible leaked secret (' + name + ')');
    }
  }
  return found;
}

export function diffBase(cwd = process.cwd(), git = defaultGit) {
  for (const args of [['merge-base', 'origin/main', 'HEAD'], ['rev-parse', 'HEAD~1']]) {
    try {
      const r = git(args, cwd);
      if (r) return args[0] === 'rev-parse' ? 'HEAD~1' : r;
    } catch { /* try next */ }
  }
  return EMPTY_TREE;
}

export function secretsInRange(base, cwd = process.cwd()) {
  return findSecrets(defaultGit(['diff', '--unified=0', '--no-color', '--no-ext-diff', '--no-textconv', base, 'HEAD'], cwd));
}

export function changedFiles(base, cwd = process.cwd()) {
  return defaultGit(['diff', '--name-only', '--diff-filter=AMR', base, 'HEAD'], cwd)
    .split('\n').map((f) => f.replace(/\r$/, '')).filter((f) => f && existsSync(join(cwd, f)));
}

export function rustEdition(file, cwd = process.cwd()) {
  const root = resolve(cwd);
  let dir = dirname(resolve(cwd, file));
  for (;;) {
    const toml = join(dir, 'Cargo.toml');
    if (existsSync(toml)) {
      const m = /^edition\s*=\s*"(\d+)"/m.exec(readFileSync(toml, 'utf8'));
      if (m) return m[1];
    }
    if (dir === root || dirname(dir) === dir) break;
    dir = dirname(dir);
  }
  return '2021';
}

function defaultRun(cmd, args, cwd) {
  const r = spawnSync(cmd, args, { cwd, encoding: 'utf8', timeout: 15000 });
  return { status: r.status, error: r.error, output: (r.stdout ?? '') + (r.stderr ?? '') };
}

export function lintFile(file, cwd = process.cwd(), run = defaultRun) {
  const ext = file.slice(file.lastIndexOf('.')).toLowerCase();
  let r;
  if (ext === '.rs') r = run('rustfmt', ['--check', '--color', 'never', '--edition', rustEdition(file, cwd), file], cwd);
  else if (['.mjs', '.js', '.cjs'].includes(ext)) r = run('node', ['--check', file], cwd);
  else if (ext === '.json') {
    try { JSON.parse(readFileSync(join(cwd, file), 'utf8')); return null; } catch (e) { return e.message; }
  } else return null;
  // fail open: a tool that cannot start (ENOENT) must not block the push
  if (r.error && r.error.code === 'ENOENT') return null;
  if (r.status === 0) return null;
  return r.output.split('\n').slice(0, 20).join('\n');
}

export function lintFiles(files, cwd, run) {
  const out = [];
  for (const f of files) {
    const m = lintFile(f, cwd, run);
    if (m !== null) out.push(f + ': ' + m);
  }
  return out;
}

function main() {
  const base = diffBase();
  const secrets = secretsInRange(base);
  const files = changedFiles(base);
  const lint = lintFiles(files);
  if (secrets.length || lint.length) {
    for (const e of [...secrets, ...lint]) console.error('[check-all] ' + e);
    console.error('[check-all] push blocked: fix the lines above (a pushed secret cannot be taken back), then push again');
    process.exit(1);
  }
  console.log('[check-all] OK: no secrets, ' + files.length + ' changed files lint clean');
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? '').href) main();
