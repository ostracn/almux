import { existsSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { spawn, spawnSync } from 'node:child_process';
import { createInterface } from 'node:readline';
import { DatabaseSync } from 'node:sqlite';

const args = process.argv.slice(2);
const env = process.env;
if (args[0] === 'plugin' && args[1] === 'validate') {
  console.log(JSON.stringify({ success: true }));
  process.exit(0);
}
const session = env.ALMUX_SESSION_ID || 'no-session';
const pluginNames = [];
for (let i = 0; i < args.length; i++) {
  if (args[i] !== '--plugin-dir') continue;
  const manifest = join(args[i + 1], '.claude-plugin', 'plugin.json');
  pluginNames.push(existsSync(manifest) ? JSON.parse(readFileSync(manifest, 'utf8')).name : '(no manifest)');
}
const headers = (env.ANTHROPIC_CUSTOM_HEADERS || '').split(/\r?\n/).filter(Boolean);
const record = {
  argv: args,
  pluginNames,
  cwd: process.cwd(),
  env: Object.fromEntries(['CLAUDE_CONFIG_DIR', 'ANTHROPIC_BASE_URL', 'ALMUX_SESSION_ID', 'ALMUX_PROFILE', 'ALMUX_ROLE',
    'ALMUX_PARENT_SESSION', 'ALT_BUDGET_5H', 'ALT_BUDGET_7D', 'ALMUX_FEATURE', 'ALMUX_MAILBOX_LIVE', 'ALMUX_LEAD_SESSION', 'ALMUX_ATTEMPT', 'ALMUX_SESSION'].map(k => [k, env[k] ?? null])),
  customHeaders: headers.map(h => h.replace(/^(x-almux-startup:\s*).*/i, '$1<token>')),
  actions: []
};
let mcp;
async function connect() {
  const server = JSON.parse(args[args.indexOf('--mcp-config') + 1]).mcpServers['almux-mailbox'];
  const child = spawn(server.command, server.args, { env, stdio: ['pipe', 'pipe', 'inherit'] });
  const waiting = new Map();
  createInterface({ input: child.stdout }).on('line', line => {
    const msg = JSON.parse(line);
    waiting.get(msg.id)?.(msg);
  });
  let next = 0;
  const request = (method, params) => new Promise(done => {
    const id = ++next;
    waiting.set(id, done);
    child.stdin.write(JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n');
  });
  await request('initialize', { protocolVersion: '2025-06-18', capabilities: {}, clientInfo: { name: 'stand-in', version: '1' } });
  child.stdin.write(JSON.stringify({ jsonrpc: '2.0', method: 'notifications/initialized' }) + '\n');
  return { request, close: () => child.stdin.end() };
}
const almux = async (tool, input) => {
  mcp ??= await connect();
  const reply = await mcp.request('tools/call', { name: tool, arguments: input });
  return { isError: Boolean(reply.result.isError), text: reply.result.content[0].text };
};
const workers = async () => JSON.parse((await almux('workers', {})).text);
const sleep = ms => new Promise(done => setTimeout(done, ms));

async function request() {
  const sent = { 'content-type': 'application/json', 'x-claude-code-session-id': session, 'anthropic-version': '2023-06-01' };
  for (const h of headers) { const i = h.indexOf(':'); sent[h.slice(0, i).trim()] = h.slice(i + 1).trim(); }
  const body = { model: 'claude-proof', max_tokens: 16, stream: true, messages: [{ role: 'user', content: 'stand-in hello' }] };
  if (env.STANDIN_REQUEST_EDIT === '1') {
    body.tools = [{ name: 'Edit', description: 'edit a file', input_schema: { type: 'object' } }];
    body.messages[0].content = 'stand-in hello EDIT_REPLY src/' + (env.ALMUX_ROLE || 'lead') + '.rs';
  }
  const res = await fetch(env.ANTHROPIC_BASE_URL + '/v1/messages', { method: 'POST', headers: sent, body: JSON.stringify(body) });
  record.actions.push({ request: 'POST /v1/messages via ANTHROPIC_BASE_URL', status: res.status });
  await res.text();
}
if (env.STANDIN_ALT_HOOK === '1') {
  const settings = JSON.parse(args[args.indexOf('--settings') + 1] || '{}');
  const command = (settings.hooks?.PostToolUse ?? []).flatMap(h => h.hooks).map(h => h.command).find(c => / hook claude$/.test(c));
  const ran = command && spawnSync(command, { shell: true, env, input: env.STANDIN_ALT_INPUT || '{}', encoding: 'utf8' });
  record.actions.push({ alt_hook: command ? { command, output: ran.stdout.trim() } : 'no ALT hook in --settings' });
}
if (env.STANDIN_REQUEST === '1') await request();

if (env.STANDIN_PLAN === 'orchestrator') {
  record.actions.push({ open_pane: 'finish-me', result: await almux('open_pane', { task: 'finish-me', prompt: 'FINISH: write the report' }) });
  record.actions.push({ open_pane: 'vanish', result: await almux('open_pane', { task: 'vanish', prompt: 'VANISH: this pane closes at once' }) });
  record.actions.push({ open_pane: 'finish-me (repeat, same prompt)', result: await almux('open_pane', { task: 'finish-me', prompt: 'FINISH: write the report' }) });
  record.actions.push({ open_pane: 'finish-me (changed prompt)', result: await almux('open_pane', { task: 'finish-me', prompt: 'something else' }) });
  for (let i = 0; i < 150 && !(await workers()).find(w => w.task === 'finish-me')?.report; i++) await sleep(100);
  record.actions.push({ workers_before_grace: await workers() });
  const db = new DatabaseSync(join(env.ALMUX_HOME, 'almux.db'));
  db.exec('UPDATE worker_lifecycle SET created=created-60');
  db.close();
  record.actions.push({ note: 'worker_lifecycle.created moved back 60 s so the 30 s launch grace has passed' });
  record.actions.push({ workers_after_grace: await workers() });
}

if (env.STANDIN_PLAN === 'learn') {
  mcp ??= await connect();
  record.actions.push({ tools: (await mcp.request('tools/list', {})).result.tools.map(t => t.name) });
  record.actions.push({ catalog_revise: await almux('catalog_revise', JSON.parse(env.STANDIN_REVISE)) });
}

if (env.STANDIN_PLAN === 'inspect') {
  record.actions.push({ catalog_inspect: await almux('catalog_inspect', {}) });
  record.actions.push({ checklist: await almux('catalog_inspect', { path: 'skills/checklist/SKILL.md' }) });
}

if (env.STANDIN_PLAN === 'identity') {
  record.actions.push({ open_pane: 'build', result: await almux('open_pane', { task: 'build', role: 'builder', prompt: 'FINISH: build feature A' }) });
  for (let i = 0; i < 150 && !(await workers()).find(w => w.task === 'build')?.report; i++) await sleep(100);
}

if (env.STANDIN_PLAN === 'limits') {
  for (const task of ['first', 'second', 'third'])
    record.actions.push({ open_pane: task + ' (builder)', result: await almux('open_pane', { task, role: 'builder', prompt: 'CACHE ' + task }) });
  record.actions.push({ open_pane: 'review (reviewer)', result: await almux('open_pane', { task: 'review', role: 'reviewer', prompt: 'CACHE review' }) });
  writeFileSync(join(env.STANDIN_OUT, 'go'), '');
  for (let i = 0; i < 300 && (await workers()).filter(w => w.report).length < 2; i++) await sleep(100);
}

if (env.STANDIN_PLAN === 'tree-lead') {
  record.actions.push({ open_pane: 'a (builder)', result: await almux('open_pane', { task: 'a', role: 'builder', prompt: 'CACHE a' }) });
}

if (env.STANDIN_PLAN === 'tree-child') {
  for (const task of ['b', 'c'])
    record.actions.push({ open_pane: task + ' (builder)', result: await almux('open_pane', { task, role: 'builder', prompt: 'CACHE ' + task }) });
}

if (env.STANDIN_PLAN === 'limits-depth') {
  record.actions.push({ open_pane: 'grandchild (builder)', result: await almux('open_pane', { task: 'grandchild', role: 'builder', prompt: 'CACHE grandchild' }) });
}

if (env.ALMUX_PARENT_SESSION && args.at(-1)?.startsWith('CACHE')) {
  for (let i = 0; i < 600 && !existsSync(join(env.STANDIN_OUT, 'go')); i++) await sleep(100);
  await sleep(1000);
  await request();
  await sleep(1000);
  record.actions.push({ finish_worker: await almux('finish_worker', { state: 'completed', summary: 'Cached', checks: 'none' }) });
}

if (env.ALMUX_PARENT_SESSION && args.at(-1)?.startsWith('FINISH')) {
  record.actions.push({ finish_worker: await almux('finish_worker', { state: 'completed', summary: 'Report written', checks: 'node --version: exit 0' }) });
}

mcp?.close();
writeFileSync(join(env.STANDIN_OUT, session + '.json'), JSON.stringify(record, null, 2));
