#!/usr/bin/env node
// Local gate: cheap checks only. Clippy and workspace tests run in CI; --full runs them here
// (only to debug a CI failure that cannot be reproduced another way).
import { existsSync } from 'node:fs';
import { spawnSync } from 'node:child_process';
import { setPriority, constants, availableParallelism } from 'node:os';
import { pathToFileURL } from 'node:url';

const PRE = [
  ['node', ['scripts/lint-quality.mjs']],
  ['node', ['--test', 'scripts/test/lints.test.mjs']],
  ['node', ['--test', 'scripts/test/ui-kit.test.mjs']],
];

export function plan({ full, hasCargo }) {
  const steps = [...PRE];
  if (hasCargo) {
    steps.push(['cargo', ['fmt', '--all', '--check']]);
    if (full) {
      steps.push(['cargo', ['clippy', '--workspace', '--all-targets', '--', '-D', 'warnings']]);
      steps.push(['cargo', ['test', '--workspace']]);
    }
  }
  return steps;
}

function main() {
  setPriority(constants.priority.PRIORITY_BELOW_NORMAL); // child processes inherit it on Windows
  const env = { ...process.env, CARGO_BUILD_JOBS: process.env.CARGO_BUILD_JOBS ?? String(Math.max(1, availableParallelism() >> 1)) };
  const full = process.argv.includes('--full');
  for (const [cmd, args] of plan({ full, hasCargo: existsSync('Cargo.toml') })) {
    console.log('> ' + cmd + ' ' + args.join(' '));
    const res = spawnSync(cmd, args, { stdio: 'inherit', shell: process.platform === 'win32', env });
    if (res.status !== 0) process.exit(res.status ?? 1);
  }
  if (!full) console.log('[check-all] clippy and workspace tests run in CI; pass --full to run them here');
  console.log('[check-all] ALL GATES PASSED');
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? '').href) main();
