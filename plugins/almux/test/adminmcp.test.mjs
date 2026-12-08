import test from 'node:test';
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { mkdtempSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

const script = join(dirname(fileURLToPath(import.meta.url)), '..', 'mailbox.mjs');

function session(env) {
  const home = mkdtempSync(join(tmpdir(), 'almux-admin-'));
  const child = spawn(process.execPath, [script, 'admin-mcp'], { env: { ...process.env, ALMUX_HOME: home, ALMUX_ROLE: '', ALMUX_SESSION: '', ...env }, stdio: ['pipe', 'pipe', 'pipe'] });
  const waiting = new Map();
  let buf = '';
  child.stdout.on('data', d => { buf += d; let i; while ((i = buf.indexOf('\n')) >= 0) { const m = JSON.parse(buf.slice(0, i)); buf = buf.slice(i + 1); waiting.get(m.id)?.(m); } });
  let n = 0;
  const call = (method, params) => new Promise(done => { const id = ++n; waiting.set(id, done); child.stdin.write(JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n'); });
  return { call, child };
}

test('the admin server lists tools and creates a role', async () => {
  const { call, child } = session({});
  try {
    const list = await call('tools/list');
    assert.ok(list.result.tools.some(t => t.name === 'plugin_adopt'));
    const made = await call('tools/call', { name: 'role_new', arguments: { role: 'reviewer' } });
    assert.match(made.result.content[0].text, /Created/);
    const roles = await call('tools/call', { name: 'role_list', arguments: {} });
    assert.equal(roles.result.content[0].text, 'reviewer');
    const bad = await call('tools/call', { name: 'role_new', arguments: { role: 'Bad_Name' } });
    assert.equal(bad.result.isError, true);
  } finally { child.kill(); }
});

test('the admin server refuses to run inside a role session', async () => {
  const { child } = session({ ALMUX_ROLE: 'reviewer' });
  const code = await new Promise(done => child.on('exit', done));
  assert.notEqual(code, 0);
});
