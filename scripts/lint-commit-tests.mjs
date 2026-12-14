#!/usr/bin/env node
import { execFileSync } from 'node:child_process';
import { pathToFileURL } from 'node:url';

function isProdSource(file) {
  const norm = file.replaceAll('\\', '/');
  if (norm.startsWith('crates/') && norm.includes('/src/')) return true;
  if (norm.startsWith('scripts/') && norm.endsWith('.mjs') && !norm.startsWith('scripts/test/')) {
    return true;
  }
  return false;
}

function isTestFile(file) {
  const norm = file.replaceAll('\\', '/');
  return (
    norm.includes('/tests/') ||
    norm.startsWith('scripts/test/') ||
    norm.startsWith('tear/') ||
    /\.test\.(m?js|ts)$/.test(norm) ||
    /\.tear\.ts$/.test(norm)
  );
}

export function checkCommitDiffHasTests({ subject, files, addedLines, removedLines }) {
  const errors = [];
  const allowSkip = /^Allow-Skip-Test:\s+\S+/im.test(String(subject ?? ''));

  const touchesProd = files.some(isProdSource);
  const touchesTestFile = files.some(isTestFile);
  const addsInlineTest = addedLines.some((line) =>
    /^\s*(#\[test\]|#\[tokio::test\]|test\s*\(|it\s*\()/.test(line),
  );

  if (touchesProd && !touchesTestFile && !addsInlineTest) {
    errors.push(
      'Commit modifies production source files without accompanying tests (test-first policy).',
    );
  }

  if (!allowSkip) {
    const addsSkip = addedLines.some((line) =>
      /^\s*(#\[ignore(\(.*\))?\]|test\.skip\(|it\.skip\()/.test(line),
    );
    if (addsSkip) {
      errors.push(
        'Commit introduces skipped/ignored tests (#[ignore] or .skip()). Add an Allow-Skip-Test: <reason> trailer if genuinely required.',
      );
    }
  }

  // Flag pure test deletions when no replacement tests are added.
  const removedTests = removedLines.filter((line) =>
    /^\s*(#\[test\]|#\[tokio::test\]|test\s*\(|it\s*\()/.test(line),
  ).length;
  const addedTests = addedLines.filter((line) =>
    /^\s*(#\[test\]|#\[tokio::test\]|test\s*\(|it\s*\()/.test(line),
  ).length;
  if (removedTests > 0 && addedTests === 0 && !allowSkip) {
    errors.push(
      `Commit removes ${removedTests} test(s) without adding replacement tests.`,
    );
  }

  return { ok: errors.length === 0, errors };
}

function inspectRevision(rev) {
  const subject = execFileSync('git', ['log', '-1', '--pretty=%B', rev], {
    encoding: 'utf8',
  });
  const filesRaw = execFileSync(
    'git',
    ['diff-tree', '--no-commit-id', '--name-only', '-r', '--root', rev],
    { encoding: 'utf8' },
  ).trim();
  const files = filesRaw ? filesRaw.split(/\r?\n/) : [];
  const patch = execFileSync(
    'git',
    ['show', '--format=', '--unified=0', rev],
    { encoding: 'utf8', maxBuffer: 20 * 1024 * 1024 },
  );
  const addedLines = [];
  const removedLines = [];
  for (const line of patch.split(/\r?\n/)) {
    if (line.startsWith('+++') || line.startsWith('---')) continue;
    if (line.startsWith('+')) addedLines.push(line.slice(1));
    else if (line.startsWith('-')) removedLines.push(line.slice(1));
  }
  return checkCommitDiffHasTests({ subject, files, addedLines, removedLines });
}

function main() {
  const args = process.argv.slice(2);
  const range = args[0] === '--range' && args[1] ? args[1] : 'HEAD~1..HEAD';
  let revs = [];
  try {
    const out = execFileSync('git', ['rev-list', '--no-merges', range], {
      encoding: 'utf8',
    }).trim();
    revs = out ? out.split(/\r?\n/) : [];
  } catch {
    const head = execFileSync('git', ['rev-parse', 'HEAD'], {
      encoding: 'utf8',
    }).trim();
    revs = [head];
  }

  let failed = false;
  for (const rev of revs) {
    const res = inspectRevision(rev);
    if (!res.ok) {
      failed = true;
      for (const e of res.errors) {
        console.error(`[commit-tests] ${rev.slice(0, 8)}: ${e}`);
      }
    }
  }
  if (failed) process.exit(1);
  console.log('[commit-tests] OK');
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? '').href) {
  main();
}
