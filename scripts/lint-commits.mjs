#!/usr/bin/env node
import { readFileSync } from 'node:fs';
import { execFileSync } from 'node:child_process';
import { pathToFileURL } from 'node:url';

const CONVENTIONAL_RE =
  /^(feat|fix|test|refactor|chore|ci|docs|perf|build|style)(\([a-z0-9][a-z0-9._/-]*\))?!?: [a-z0-9].{2,}$/;

export function validateCommitMessage(raw) {
  const errors = [];
  const firstLine = String(raw ?? '')
    .split(/\r?\n/)
    .find((line) => line.trim() !== '' && !line.trimStart().startsWith('#'));

  if (!firstLine) {
    errors.push('Commit message is empty.');
    return errors;
  }
  const subject = firstLine.trim();
  if (/^(fixup!|squash!|amend!)/i.test(subject)) {
    errors.push(`Disallowed autosquash commit subject: "${subject}"`);
  }
  if (subject.length > 72) {
    errors.push(
      `Commit subject exceeds 72 characters (${subject.length}): "${subject}"`,
    );
  }
  if (subject.endsWith('.')) {
    errors.push(`Commit subject must not end with a period: "${subject}"`);
  }
  if (/\bWIP\b/i.test(subject)) {
    errors.push(`Commit subject must not contain WIP: "${subject}"`);
  }
  if (!CONVENTIONAL_RE.test(subject)) {
    errors.push(
      `Commit subject must follow Conventional Commits (<type>(<scope>): <lowercase summary>): "${subject}"`,
    );
  }
  return errors;
}

function main() {
  const args = process.argv.slice(2);
  let failures = [];

  if (args[0] === '--file' && args[1]) {
    const msg = readFileSync(args[1], 'utf8');
    const errs = validateCommitMessage(msg);
    if (errs.length) failures.push({ ref: args[1], errs });
  } else {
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
    for (const rev of revs) {
      const msg = execFileSync('git', ['log', '-1', '--pretty=%B', rev], {
        encoding: 'utf8',
      });
      const errs = validateCommitMessage(msg);
      if (errs.length) failures.push({ ref: rev.slice(0, 8), errs });
    }
  }

  if (failures.length) {
    for (const f of failures) {
      for (const e of f.errs) console.error(`[commit-lint] ${f.ref}: ${e}`);
    }
    process.exit(1);
  }
  console.log('[commit-lint] OK');
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? '').href) {
  main();
}
