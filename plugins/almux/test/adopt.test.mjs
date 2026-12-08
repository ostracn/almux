import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, mkdirSync, writeFileSync, readFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { spawnSync } from 'node:child_process';
import { pathToFileURL } from 'node:url';
import { adopt, assign, listAdopted, unadopt, verify } from '../adopt.mjs';

function plugin(root, name, extra = {}) {
  mkdirSync(join(root, '.claude-plugin'), { recursive: true });
  writeFileSync(join(root, '.claude-plugin', 'plugin.json'), JSON.stringify({ name }));
  for (const [p, t] of Object.entries(extra)) { mkdirSync(join(root, p, '..'), { recursive: true }); writeFileSync(join(root, p), t); }
  return root;
}

test('adopt pins a plugin, flags risky files, verify catches tampering, assign edits one role', () => {
  const home = mkdtempSync(join(tmpdir(), 'almux-adopt-'));
  const src = plugin(mkdtempSync(join(tmpdir(), 'src-')), 'helper', { 'hooks/hooks.json': '{}', 'skills/a/SKILL.md': 'hello' });
  const rec = adopt(home, src);
  assert.equal(rec.name, 'helper');
  assert.ok(rec.findings.some(f => f.includes('hooks/hooks.json')));
  assert.equal(listAdopted(home).length, 1);
  assert.equal(verify(home, 'helper').ok, true);
  writeFileSync(join(home, 'catalog', 'helper', 'skills', 'a', 'SKILL.md'), 'changed');
  assert.equal(verify(home, 'helper').ok, false);
  assert.throws(() => adopt(home, src), /already adopted/);
  assert.throws(() => adopt(home, join(home, 'nope')), /Not a Claude plugin/);
  assign(home, 'work', 'reviewer', 'helper');
  assign(home, 'work', 'builder', 'helper');
  assign(home, 'work', 'builder', 'helper', true);
  const p = JSON.parse(readFileSync(join(home, 'profiles.json'), 'utf8')).work.roles;
  assert.equal(p.reviewer.plugins.length, 1);
  assert.deepEqual(p.builder.plugins, []);
  assert.throws(() => assign(home, 'work', 'x', 'missing'), /No adopted plugin/);
  unadopt(home, 'helper');
  assert.equal(listAdopted(home).length, 0);
});

test('adopt clones a git source shallowly, pins its commit, honours #ref and refuses a bad ref', () => {
  const git = (cwd, ...a) => { const r = spawnSync('git', ['-c', 'user.name=t', '-c', 'user.email=t@t', ...a], { cwd, encoding: 'utf8' }); assert.equal(r.status, 0, r.stderr); return r.stdout.trim(); };
  const work = plugin(mkdtempSync(join(tmpdir(), 'work-')), 'remote-helper', { 'skills/a/SKILL.md': 'one' });
  git(work, 'init', '-q', '-b', 'main');
  git(work, 'add', '.');
  git(work, 'commit', '-q', '-m', 'one');
  git(work, 'tag', 'v1');
  const first = git(work, 'rev-parse', 'HEAD');
  writeFileSync(join(work, 'skills', 'a', 'SKILL.md'), 'two');
  git(work, 'commit', '-q', '-am', 'two');
  const second = git(work, 'rev-parse', 'HEAD');
  const bare = join(mkdtempSync(join(tmpdir(), 'bare-')), 'remote.git');
  git(work, 'clone', '-q', '--bare', work, bare);
  const url = pathToFileURL(bare).href;
  const home = mkdtempSync(join(tmpdir(), 'almux-adopt-'));
  const rec = adopt(home, url);
  assert.equal(rec.name, 'remote-helper');
  assert.equal(rec.origin, url);
  assert.equal(rec.commit, second);
  assert.equal(readFileSync(join(home, 'catalog', 'remote-helper', 'skills', 'a', 'SKILL.md'), 'utf8'), 'two');
  assert.equal(verify(home, 'remote-helper').ok, true);
  unadopt(home, 'remote-helper');
  const old = adopt(home, url + '#v1');
  assert.equal(old.commit, first);
  assert.equal(old.ref, 'v1');
  assert.equal(readFileSync(join(home, 'catalog', 'remote-helper', 'skills', 'a', 'SKILL.md'), 'utf8'), 'one');
  unadopt(home, 'remote-helper');
  assert.throws(() => adopt(home, url + '#--upload-pack=x'), /Invalid git ref/);
  assert.throws(() => adopt(home, url + '#nosuchref'), /git fetch failed/);
  assert.equal(listAdopted(home).length, 0);
});
