import { createInterface } from 'node:readline';
import { roleCli } from './rolecli.mjs';
import { adopt, assign, listAdopted, unadopt, verify } from './adopt.mjs';

const str = { type: 'string', minLength: 1 };
const defs = [
  ['role_list', 'List the owner\'s roles.', {}, [], () => roleCli(home, ['list'])],
  ['role_show', 'Show the files of one role.', { role: str }, ['role'], a => roleCli(home, ['show', a.role])],
  ['role_new', 'Create a role plugin.', { role: str, description: { type: 'string' }, prompt: { type: 'string' } }, ['role'],
    a => roleCli(home, ['new', a.role, ...(a.description ? ['--description', a.description] : []), ...(a.prompt ? ['--prompt', a.prompt] : [])])],
  ['plugin_list', 'List adopted plugins with pins and scan findings.', {}, [], () => listAdopted(home)],
  ['plugin_adopt', 'Adopt a plugin into quarantine and pin it. The source is a local directory or a git source (https, ssh, file URL or owner/repo, optional #ref) pinned to its commit.', { source: str, name: { type: 'string' } }, ['source'], a => adopt(home, a.source, a.name)],
  ['plugin_verify', 'Check an adopted plugin against its pin.', { name: str }, ['name'], a => verify(home, a.name)],
  ['plugin_unadopt', 'Remove an adopted plugin.', { name: str }, ['name'], a => unadopt(home, a.name)],
  ['plugin_assign', 'Add (or remove) an adopted plugin to one role of one profile.', { profile: str, role: str, name: str, remove: { type: 'boolean' } }, ['profile', 'role', 'name'],
    a => assign(home, a.profile, a.role, a.name, a.remove === true)]
];
let home;

// Owner-only MCP server. It is never added to a launch: the owner registers it with claude mcp add.
export async function adminMcp(almuxHome, env) {
  if (env.ALMUX_ROLE || env.ALMUX_SESSION || env.ALMUX_SESSION_ID) throw new Error('Only the owner can run the admin server, not a role session');
  home = almuxHome;
  const tools = defs.map(([name, description, properties, required]) => ({ name, description, inputSchema: { type: 'object', properties, required, additionalProperties: false } }));
  const send = m => process.stdout.write(JSON.stringify({ jsonrpc: '2.0', ...m }) + '\n');
  for await (const line of createInterface({ input: process.stdin, crlfDelay: Infinity })) {
    let msg;
    try { msg = JSON.parse(line); } catch { send({ id: null, error: { code: -32700, message: 'Invalid JSON' } }); continue; }
    if (!msg || msg.jsonrpc !== '2.0' || typeof msg.method !== 'string') { send({ id: null, error: { code: -32600, message: 'Invalid request' } }); continue; }
    if (msg.id == null) continue;
    let result;
    if (msg.method === 'initialize') result = { protocolVersion: msg.params?.protocolVersion || '2025-06-18', serverInfo: { name: 'almux-admin', version: '0.1.0' }, capabilities: { tools: {} } };
    else if (msg.method === 'ping') result = {};
    else if (msg.method === 'tools/list') result = { tools };
    else if (msg.method === 'tools/call') {
      const def = defs.find(d => d[0] === msg.params?.name);
      if (!def) { send({ id: msg.id, error: { code: -32602, message: 'Unknown tool' } }); continue; }
      try {
        const out = def[4](msg.params.arguments || {});
        result = { content: [{ type: 'text', text: typeof out === 'string' ? out : JSON.stringify(out, null, 2) }] };
      } catch (error) { result = { isError: true, content: [{ type: 'text', text: error.message }] }; }
    } else { send({ id: msg.id, error: { code: -32601, message: 'Method not found' } }); continue; }
    send({ id: msg.id, result });
  }
}
