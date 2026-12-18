// Regression tests for scripts/ui (Windows-only PowerShell kit).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, mkdtempSync } from 'node:fs';
import { spawnSync } from 'node:child_process';
import { join } from 'node:path';
import { tmpdir } from 'node:os';

const ui = join(import.meta.dirname, '..', 'ui');
const win = process.platform === 'win32';
const src = (f) => readFileSync(join(ui, f), 'utf8');

function ps(file, args) {
  return spawnSync('powershell', ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', join(ui, file), ...args], { encoding: 'utf8' });
}
function png(color) {
  const p = join(mkdtempSync(join(tmpdir(), 'uikit-')), 'a.png');
  const r = spawnSync('powershell', ['-NoProfile', '-Command',
    `Add-Type -AssemblyName System.Drawing; $b=New-Object System.Drawing.Bitmap 20,60; $g=[System.Drawing.Graphics]::FromImage($b); $g.Clear([System.Drawing.Color]::FromArgb(0x${color})); $b.Save('${p}'); $b.Dispose()`]);
  assert.equal(r.status, 0);
  return p;
}
function branch(name) {
  const s = src('ui-input.ps1');
  const m = s.match(new RegExp(`'${name}'\\s*\\{([\\s\\S]*?)\\n    (?:'|default)`)) || s.match(new RegExp(`'${name}'\\s*\\{([^\\n]*)\\}`));
  assert.ok(m, `branch ${name} not found`);
  return m[1];
}

test('every ui-input action that sends input re-checks the foreground guard', () => {
  for (const a of ['down', 'up', 'wheel', 'hwheel', 'key', 'type']) {
    assert.match(branch(a), /Assert-Foreground/, `'${a}' sends input without the foreground guard`);
  }
});

test('ui-input move is bounded to the target window rect', () => {
  assert.match(branch('move'), /\$r\.Rt|\$r\.B/, 'move X Y can place the cursor (and a later click) outside the target window');
});

test('ui-input key never exits with a modifier still held down', () => {
  const k = branch('key');
  for (const m of k.matchAll(/foreach\s*\([^)]*\)\s*\{([^}]*\}[^}]*)\}/g)) {
    assert.ok(!(/exit/.test(m[1]) && /keybd_event/.test(m[1])), 'a modifier is pressed before later modifiers are validated; exit 2 leaves it stuck');
  }
});

test('ui-focus unknown output matches the README form x=unknown(rrggbb)', { skip: !win }, () => {
  const r = ps('ui-focus.ps1', ['-Image', png('ff123456'), '-Xs', '5']);
  assert.equal(r.status, 0);
  assert.match(r.stdout.trim(), /^5=unknown\([0-9a-f]{6}\)$/);
});

test('ui-focus rejects an x outside the image with exit 2', { skip: !win }, () => {
  const r = ps('ui-focus.ps1', ['-Image', png('ff2a2a2a'), '-Xs', '5,9999']);
  assert.equal(r.status, 2, `exit ${r.status}, stdout ${r.stdout}`);
});
