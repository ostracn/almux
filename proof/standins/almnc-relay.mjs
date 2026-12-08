import { spawn } from 'node:child_process';
import { createInterface } from 'node:readline';

const real = spawn(process.env.PROOF_REAL_ALMNC, process.argv.slice(2), { stdio: ['pipe', 'pipe', 'ignore'] });
real.stdout.pipe(process.stdout);
real.on('exit', code => process.exit(code ?? 1));
createInterface({ input: process.stdin }).on('line', line => {
  if (line.includes('WORKER_EXIT')) {
    real.kill();
    process.exit(9);
  }
  real.stdin.write(line + '\n');
}).on('close', () => real.stdin.end());
