import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, mkdirSync, writeFileSync } from 'node:fs';
import { execFileSync, spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { validateCommitMessage } from '../lint-commits.mjs';
import { checkCommitDiffHasTests } from '../lint-commit-tests.mjs';
import { scanSourceText, scanDirectory } from '../lint-quality.mjs';
import { parseAddedLines, findSecrets, lintFile, lintFiles, rustEdition, changedFiles, secretsInRange, diffBase } from '../check-all.mjs';

test('commit linter accepts valid conventional commits', () => {
  for (const msg of [
    'feat(pty): add ConPTY session resize handling',
    'fix(proxy): retry next healthy login on 429',
    'test(inspector): add regression tests',
    'ci: add commit, quality, and test-per-commit gates',
    'refactor(sidebar)!: simplify workspace card state',
  ]) {
    assert.deepEqual(validateCommitMessage(msg), []);
  }
});

test('commit linter rejects non-conventional, WIP, trailing period, and long subjects', () => {
  assert.ok(validateCommitMessage('added some stuff').length > 0);
  assert.ok(validateCommitMessage('feat(ui): WIP stuff').length > 0);
  assert.ok(validateCommitMessage('fix(core): trailing period.').length > 0);
  assert.ok(
    validateCommitMessage('feat(ui): ' + 'a'.repeat(80)).length > 0,
  );
  assert.ok(validateCommitMessage('fixup! feat(ui): something').length > 0);
});

test('per-commit test gate rejects production src edits without test coverage', () => {
  const res = checkCommitDiffHasTests({
    subject: 'feat(pty): add spawn',
    files: ['crates/pty/src/lib.rs'],
    addedLines: ['pub fn spawn() {}'],
    removedLines: [],
  });
  assert.equal(res.ok, false);
  assert.match(res.errors.join('\n'), /without accompanying tests/i);
});

test('per-commit test gate accepts production src edits paired with test files or inline #[test]', () => {
  const withTestFile = checkCommitDiffHasTests({
    subject: 'feat(pty): add spawn',
    files: ['crates/pty/src/lib.rs', 'crates/pty/tests/spawn.rs'],
    addedLines: ['pub fn spawn() {}', '#[test] fn spawns() {}'],
    removedLines: [],
  });
  assert.equal(withTestFile.ok, true);

  const withInlineTest = checkCommitDiffHasTests({
    subject: 'feat(pty): add spawn',
    files: ['crates/pty/src/lib.rs'],
    addedLines: ['pub fn spawn() {}', '#[test]', 'fn spawns() {}'],
    removedLines: [],
  });
  assert.equal(withInlineTest.ok, true);
});

test('per-commit test gate allows pure docs or ci commits with no src changes', () => {
  const docsOnly = checkCommitDiffHasTests({
    subject: 'docs: update readme',
    files: ['README.md'],
    addedLines: ['# zmux'],
    removedLines: [],
  });
  assert.equal(docsOnly.ok, true);
});

test('per-commit test gate rejects newly added #[ignore] or .skip() unless explicitly justified', () => {
  const ignored = checkCommitDiffHasTests({
    subject: 'fix(proxy): flaky test',
    files: ['crates/proxy/tests/proxy.rs'],
    addedLines: ['#[ignore]', 'fn something() {}'],
    removedLines: [],
  });
  assert.equal(ignored.ok, false);
  assert.match(ignored.errors.join('\n'), /skipped|ignore/i);

  const justified = checkCommitDiffHasTests({
    subject: 'fix(proxy): gate live test\n\nAllow-Skip-Test: requires live network',
    files: ['crates/proxy/tests/proxy.rs'],
    addedLines: ['#[ignore]', 'fn live_check() {}'],
    removedLines: [],
  });
  assert.equal(justified.ok, true);
});

test('quality linter catches dbg!, todo!, unimplemented!, unwrap in prod, and leaked secrets', () => {
  const badRust = [
    'pub fn run() {',
    '  dbg!(42);',
    '  let x: Option<i32> = None;',
    '  let _ = x.unwrap();',
    '  todo!();',
    '}',
  ].join('\n');
  const findings = scanSourceText('crates/core/src/lib.rs', badRust);
  assert.ok(findings.some((f) => /dbg!/.test(f)));
  assert.ok(findings.some((f) => /todo!/.test(f)));
  assert.ok(findings.some((f) => /unwrap/.test(f)));

  const secretFindings = scanSourceText(
    'crates/core/src/auth.rs',
    'const KEY: &str = "sk-ant-api03-1234567890abcdef";',
  );
  assert.ok(secretFindings.some((f) => /secret/i.test(f)));
});

test('quality linter allows unwrap inside #[cfg(test)] and clean prod code passes', () => {
  const cleanRust = [
    'pub fn add(a: i32, b: i32) -> i32 { a + b }',
    '#[cfg(test)]',
    'mod tests {',
    '  #[test]',
    '  fn works() { assert_eq!(Some(1).unwrap(), 1); }',
    '}',
  ].join('\n');
  assert.deepEqual(scanSourceText('crates/core/src/math.rs', cleanRust), []);

  const dir = mkdtempSync(join(tmpdir(), 'zmux-lint-'));
  mkdirSync(join(dir, 'crates', 'core', 'src'), { recursive: true });
  writeFileSync(join(dir, 'crates', 'core', 'src', 'lib.rs'), cleanRust);
  assert.deepEqual(scanDirectory(dir), []);
});

test('quality linter catches leaked Anthropic OAuth access and refresh tokens across prod, scripts, and tests', () => {
  const oauthAccess = 'sk-ant-' + 'oat01-9f8e7d6c5b4a3210fedcba9876543210';
  const oauthRefresh = 'sk-ant-' + 'ort01-0123456789abcdef0123456789abcdef';
  const apiKey = 'sk-ant-' + 'api03-abcdef0123456789abcdef0123456789';

  const cases = [
    ['crates/creds/src/credentials.rs', `const TOKEN: &str = "${oauthAccess}";`],
    ['crates/creds/src/refresh.rs', `const REFRESH: &str = "${oauthRefresh}";`],
    ['crates/proxy/src/server.rs', `#[cfg(test)]\nmod t { const K: &str = "${oauthAccess}"; }`],
    ['crates/proxy/tests/proxy.rs', `const LEAKED: &str = "${oauthAccess}";`],
    ['scripts/check-all.mjs', `const token = '${oauthRefresh}';`],
    ['crates/creds/src/lib.rs', `const KEY: &str = "${apiKey}";`],
  ];

  for (const [relPath, source] of cases) {
    const findings = scanSourceText(relPath, source);
    assert.ok(
      findings.some((f) => /secret/i.test(f)),
      `expected secret finding for ${relPath}, got: ${JSON.stringify(findings)}`,
    );
  }

  // Non-secret dummy test strings must remain allowed.
  assert.deepEqual(
    scanSourceText(
      'crates/creds/tests/credentials.rs',
      'const TOKEN: &str = "test-oauth-access-token-fixture";',
    ),
    [],
  );

  // End-to-end scanDirectory must catch leaked OAuth tokens on disk.
  const dir = mkdtempSync(join(tmpdir(), 'zmux-oauth-leak-'));
  mkdirSync(join(dir, 'crates', 'creds', 'src'), { recursive: true });
  writeFileSync(
    join(dir, 'crates', 'creds', 'src', 'leak.rs'),
    `pub const ACCESS: &str = "${oauthAccess}";\npub const REFRESH: &str = "${oauthRefresh}";\n`,
  );
  const dirFindings = scanDirectory(dir);
  assert.ok(
    dirFindings.length >= 2 && dirFindings.every((f) => /secret/i.test(f)),
    `expected scanDirectory to catch both OAuth tokens, got: ${JSON.stringify(dirFindings)}`,
  );
});

// ---- push gate (scripts/check-all.mjs) ----
const GATE = fileURLToPath(new URL('../check-all.mjs', import.meta.url));
const ANT = 'sk-ant-' + 'api03-abcdef0123456789abcdef0123456789';
const GOOG = 'AIza' + 'SyA0123456789abcdefghijkl';
const GH = 'ghp_' + 'abcdefghijklmnopqrstuvwxyz0123';
const PEM = '-----BEGIN ' + 'RSA PRIVATE KEY-----';
const mk = (p) => mkdtempSync(join(tmpdir(), p));

const TWO_FILES = [
  'diff --git a/src/a.rs b/src/a.rs',
  '--- a/src/a.rs',
  '+++ b/src/a.rs',
  '@@ -1,2 +10,3 @@',
  '+one',
  '+two',
  '-gone',
  '@@ -20 +30 @@',
  '+three',
  'diff --git a/docs/b c.md b/docs/b c.md',
  '--- a/docs/b c.md',
  '+++ b/docs/b c.md',
  '@@ -0,0 +1 @@',
  '+four',
  '',
].join('\n');

test('parseAddedLines gives path and new-file line numbers across hunks and files', () => {
  assert.deepEqual(parseAddedLines(TWO_FILES), [
    { path: 'src/a.rs', line: 10, text: 'one' },
    { path: 'src/a.rs', line: 11, text: 'two' },
    { path: 'src/a.rs', line: 30, text: 'three' },
    { path: 'docs/b c.md', line: 1, text: 'four' },
  ]);
});

test('parseAddedLines ignores deletions of files and strips CRLF', () => {
  const del = 'diff --git a/x b/x\n--- a/x\n+++ /dev/null\n@@ -1 +0,0 @@\n-old\n';
  assert.deepEqual(parseAddedLines(del), []);
  const crlf = 'diff --git a/x b/x\r\n--- a/x\r\n+++ b/x\r\n@@ -0,0 +5 @@\r\n+hi\r\n';
  assert.deepEqual(parseAddedLines(crlf), [{ path: 'x', line: 5, text: 'hi' }]);
});

test('parseAddedLines: header-looking content inside a hunk does not change the path', () => {
  const patch = [
    'diff --git a/real.txt b/real.txt',
    '--- a/real.txt',
    '+++ b/real.txt',
    '@@ -0,0 +1,2 @@',
    '+++ something',
    '+' + ANT,
    '',
  ].join('\n');
  assert.deepEqual(parseAddedLines(patch), [
    { path: 'real.txt', line: 1, text: '++ something' },
    { path: 'real.txt', line: 2, text: ANT },
  ]);
  assert.deepEqual(findSecrets(patch), ['real.txt:2: possible leaked secret (Anthropic API key)']);
});

test('findSecrets reports every pattern with path:line, never the secret text', () => {
  const cases = [
    [ANT, 'Anthropic API key'],
    [GOOG, 'Google API key'],
    [GH, 'GitHub token'],
    [PEM, 'Private key header'],
  ];
  for (const [secret, name] of cases) {
    const patch = 'diff --git a/k.txt b/k.txt\n+++ b/k.txt\n@@ -0,0 +7 @@\n+x = ' + secret + '\n';
    const res = findSecrets(patch);
    assert.deepEqual(res, ['k.txt:7: possible leaked secret (' + name + ')']);
    assert.ok(!res[0].includes(secret));
  }
});

test('findSecrets skips test and linter files, removed lines; reports two files', () => {
  const hdr = (f) => 'diff --git a/' + f + ' b/' + f + '\n+++ b/' + f + '\n@@ -0,0 +1 @@\n+' + ANT + '\n';
  assert.deepEqual(findSecrets(hdr('scripts/test/x.mjs')), []);
  assert.deepEqual(findSecrets(hdr('scripts/lint-quality.mjs')), []);
  assert.deepEqual(findSecrets('diff --git a/r b/r\n+++ b/r\n@@ -1 +0,0 @@\n-' + ANT + '\n'), []);
  assert.equal(findSecrets(hdr('a.txt') + hdr('b.txt')).length, 2);
});

test('lintFile calls the right tool per extension and maps results', () => {
  const calls = [];
  const ok = (cmd, args, cwd) => { calls.push([cmd, args]); return { status: 0, output: '' }; };
  const dir = mk('zmux-lint-rs-');
  assert.equal(lintFile('a.rs', dir, ok), null);
  assert.deepEqual(calls[0], ['rustfmt', ['--check', '--color', 'never', '--edition', '2021', 'a.rs']]);
  for (const f of ['a.mjs', 'a.js', 'a.cjs']) assert.equal(lintFile(f, dir, ok), null);
  assert.deepEqual(calls.slice(1), ['a.mjs', 'a.js', 'a.cjs'].map((f) => ['node', ['--check', f]]));
  const bad = () => ({ status: 1, output: Array.from({ length: 50 }, (_, i) => 'l' + i).join('\n') });
  const msg = lintFile('a.mjs', dir, bad);
  assert.equal(typeof msg, 'string');
  assert.ok(msg.split('\n').length <= 20);
  assert.equal(lintFile('a.rs', dir, () => ({ status: null, error: { code: 'ENOENT' }, output: '' })), null);
  assert.equal(lintFiles(['a.mjs', 'b.mjs'], dir, bad).length, 2);
  assert.ok(lintFiles(['a.mjs'], dir, bad)[0].startsWith('a.mjs: '));
});

test('lintFile validates json and skips other files without running tools', () => {
  const dir = mk('zmux-lint-json-');
  writeFileSync(join(dir, 'bad.json'), '{ nope');
  writeFileSync(join(dir, 'good.json'), '{"a":1}');
  const boom = () => { throw new Error('run must not be called'); };
  assert.equal(typeof lintFile('bad.json', dir, boom), 'string');
  assert.equal(lintFile('good.json', dir, boom), null);
  assert.equal(lintFile('README.md', dir, boom), null);
  assert.equal(lintFile('Makefile', dir, boom), null);
});

test('rustEdition reads the crate, then the parent, then defaults to 2021', () => {
  const dir = mk('zmux-edition-');
  mkdirSync(join(dir, 'crates', 'a', 'src'), { recursive: true });
  mkdirSync(join(dir, 'crates', 'b', 'src'), { recursive: true });
  writeFileSync(join(dir, 'crates', 'a', 'Cargo.toml'), '[package]\nedition = "2024"\n');
  writeFileSync(join(dir, 'crates', 'b', 'Cargo.toml'), '[package]\nedition.workspace = true\n');
  writeFileSync(join(dir, 'Cargo.toml'), '[workspace.package]\nedition = "2018"\n');
  assert.equal(rustEdition('crates/a/src/lib.rs', dir), '2024');
  assert.equal(rustEdition('crates/b/src/lib.rs', dir), '2018');
  assert.equal(rustEdition('x.rs', mk('zmux-edition-none-')), '2021');
});

function gitRepo(files1, files2) {
  const dir = mk('zmux-gate-');
  const g = (...a) => execFileSync('git', a, { cwd: dir, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();
  g('init', '-q');
  g('config', 'user.name', 't');
  g('config', 'user.email', 't@example.com');
  g('config', 'commit.gpgsign', 'false');
  g('config', 'core.autocrlf', 'false');
  const commit = (files, msg) => {
    for (const [f, c] of Object.entries(files)) writeFileSync(join(dir, f), c);
    g('add', '-A');
    g('commit', '-q', '-m', msg);
  };
  commit(files1, 'one');
  const sha1 = g('rev-parse', 'HEAD');
  commit(files2, 'two');
  return { dir, sha1 };
}
const runGate = (dir) => spawnSync('node', [GATE], { cwd: dir, encoding: 'utf8' });

test('git range: secrets and changed files are found; clean range is empty', () => {
  const bad = gitRepo({ 'a.txt': 'hi\n' }, { 'leak.txt': 'key = ' + ANT + '\n' });
  assert.deepEqual(secretsInRange(bad.sha1, bad.dir), ['leak.txt:1: possible leaked secret (Anthropic API key)']);
  assert.deepEqual(changedFiles(bad.sha1, bad.dir), ['leak.txt']);
  assert.equal(diffBase(bad.dir), 'HEAD~1');
  const clean = gitRepo({ 'a.txt': 'hi\n' }, { 'b.txt': 'ok\n' });
  assert.deepEqual(secretsInRange(clean.sha1, clean.dir), []);
});

test('gate exits 1 on a secret without echoing it, 0 on a clean push', () => {
  const bad = gitRepo({ 'a.txt': 'hi\n' }, { 'leak.txt': 'key = ' + ANT + '\n' });
  const r = runGate(bad.dir);
  assert.equal(r.status, 1);
  assert.ok(r.stderr.includes('possible leaked secret'));
  assert.ok(!r.stderr.includes(ANT) && !r.stdout.includes(ANT));
  const clean = gitRepo({ 'a.txt': 'hi\n' }, { 'b.txt': 'ok\n' });
  assert.equal(runGate(clean.dir).status, 0);
});

test('gate exits 1 on bad json and on a broken mjs, naming the file', () => {
  const j = gitRepo({ 'a.txt': 'hi\n' }, { 'broken.json': '{ nope' });
  const rj = runGate(j.dir);
  assert.equal(rj.status, 1);
  assert.ok(rj.stderr.includes('broken.json'));
  const m = gitRepo({ 'a.txt': 'hi\n' }, { 'broken.mjs': 'const = ;\n' });
  const rm = runGate(m.dir);
  assert.equal(rm.status, 1);
  assert.ok(rm.stderr.includes('broken.mjs'));
});
