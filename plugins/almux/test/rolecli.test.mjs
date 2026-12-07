import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, existsSync, readFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { roleCli } from '../rolecli.mjs';

test('role new creates a plugin, list and show see it, and bad or duplicate names are refused', () => {
  const home = mkdtempSync(join(tmpdir(), 'almux-role-'));
  assert.equal(roleCli(home, ['list']), '');
  roleCli(home, ['new', 'reviewer', '--description', 'Reviews diffs']);
  assert.equal(roleCli(home, ['list']), 'reviewer');
  assert.ok(existsSync(join(home, 'roles', 'reviewer', '.claude-plugin', 'plugin.json')));
  assert.equal(JSON.parse(readFileSync(join(home, 'roles', 'reviewer', 'startup.json'), 'utf8')).agent, 'role-reviewer:reviewer');
  assert.match(roleCli(home, ['show', 'reviewer']), /agents\/reviewer\.md/);
  assert.throws(() => roleCli(home, ['new', 'reviewer']), /already exists/);
  assert.throws(() => roleCli(home, ['new', 'Bad_Name']), /lowercase role name/);
  assert.throws(() => roleCli(home, ['show', 'nope']), /No role nope/);
});
