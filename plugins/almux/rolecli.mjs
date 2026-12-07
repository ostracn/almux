import { existsSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { roleName } from './catalog.mjs';

// Owner-only commands that manage role plugins in $ALMUX_HOME/roles/<role>.
export function roleCli(home, args) {
  const [sub, name, ...rest] = args;
  const dir = r => join(home, 'roles', roleName(r));
  const opt = key => { const i = rest.indexOf('--' + key); return i < 0 ? undefined : rest[i + 1]; };
  if (sub === 'list') {
    const root = join(home, 'roles');
    return existsSync(root) ? readdirSync(root, { withFileTypes: true }).filter(e => e.isDirectory()).map(e => e.name).sort().join('\n') : '';
  }
  if (sub === 'show') {
    const root = dir(name);
    if (!existsSync(root)) throw new Error('No role ' + name + ' in ' + join(home, 'roles'));
    const files = [];
    const walk = (d, p) => { for (const e of readdirSync(d, { withFileTypes: true })) e.isDirectory() ? walk(join(d, e.name), p + e.name + '/') : files.push(p + e.name); };
    walk(root, '');
    return root + '\n' + files.sort().join('\n');
  }
  if (sub === 'new') {
    const root = dir(name);
    if (existsSync(root)) throw new Error('Role ' + name + ' already exists at ' + root);
    const description = opt('description') || 'The ' + name + ' role';
    const prompt = opt('prompt') || 'You are the ' + name + ' role. ' + description + '.';
    mkdirSync(join(root, '.claude-plugin'), { recursive: true });
    mkdirSync(join(root, 'agents'), { recursive: true });
    const plugin = 'role-' + name;
    writeFileSync(join(root, '.claude-plugin', 'plugin.json'), JSON.stringify({ name: plugin, version: '1.0.0', description }, null, 2) + '\n');
    writeFileSync(join(root, 'agents', name + '.md'), '---\nname: ' + name + '\ndescription: ' + JSON.stringify(description) + '\n---\n' + prompt + '\n');
    writeFileSync(join(root, 'startup.json'), JSON.stringify({ agent: plugin + ':' + name }, null, 2) + '\n');
    return 'Created ' + root;
  }
  throw new Error('usage: almux role list | show <role> | new <role> [--description text] [--prompt text]');
}
