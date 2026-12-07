import { existsSync, readFileSync, writeFileSync, appendFileSync } from 'node:fs';
import { spawn } from 'node:child_process';

const args = process.argv.slice(2);
const file = process.env.PROOF_MUX_STATE;
const state = existsSync(file) ? JSON.parse(readFileSync(file, 'utf8')) : { next: 2, splits: 0, panes: { '%1': '' } };
const save = () => writeFileSync(file, JSON.stringify(state));
const flag = name => args[args.indexOf(name) + 1];
appendFileSync(file + '.log', JSON.stringify(args) + '\n');
const [command] = args;
if (command === 'set-option') {
  state.panes[flag('-t')] = args.at(-1);
  save();
} else if (command === 'show-options') {
  process.stdout.write(state.panes[flag('-t')] ?? '');
} else if (command === 'split-window') {
  const pane = '%' + state.next++;
  state.splits++;
  const argv = args.slice(args.indexOf('--') + 1);
  if (state.splits === 1 || process.env.PROOF_MUX_LAUNCH_ALL) {
    state.panes[pane] = '';
    const child = spawn(argv[0], argv.slice(1), { cwd: flag('-c'), detached: true, stdio: 'ignore', windowsHide: true,
      env: { ...process.env, PSMUX_PANE: pane, TMUX_PANE: '' } });
    child.unref();
  }
  save();
  process.stdout.write(pane);
} else if (command === 'list-panes') {
  process.stdout.write(Object.entries(state.panes).map(([id, marker]) => (id + ' ' + marker).trim()).join('\n'));
}
