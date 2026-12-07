import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, mkdirSync, writeFileSync, readFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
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
