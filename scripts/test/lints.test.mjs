import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, mkdirSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { validateCommitMessage } from '../lint-commits.mjs';
import { checkCommitDiffHasTests } from '../lint-commit-tests.mjs';
import { scanSourceText, scanDirectory } from '../lint-quality.mjs';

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
    addedLines: ['# almux'],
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

  const dir = mkdtempSync(join(tmpdir(), 'almux-lint-'));
  mkdirSync(join(dir, 'crates', 'core', 'src'), { recursive: true });
  writeFileSync(join(dir, 'crates', 'core', 'src', 'lib.rs'), cleanRust);
  assert.deepEqual(scanDirectory(dir), []);
});
