#!/usr/bin/env node
import { spawn, spawnSync } from 'node:child_process';
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { homedir, tmpdir } from 'node:os';
import { basename, delimiter, dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { setTimeout as sleep } from 'node:timers/promises';
import { DatabaseSync } from 'node:sqlite';

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const PLATFORM = process.platform === 'win32' ? 'windows' : process.platform;
const SNAPSHOT_ROOT = join(ROOT, 'proof', 'snapshots');
const SNAPSHOTS = PLATFORM === 'windows' ? SNAPSHOT_ROOT : join(SNAPSHOT_ROOT, PLATFORM);
const SLOW = process.argv.includes('--slow');
const ONLY = process.argv.find(a => a.startsWith('--only='))?.slice(7).split(',');
const EXE = process.platform === 'win32' ? '.exe' : '';
const TMP = realpathSync.native(mkdtempSync(join(tmpdir(), 'almux-proof-')));
const BINDIR = join(TMP, 'bin');
const SHIMS = join(TMP, 'standins');
const STANDIN_OUT = join(TMP, 'standin-out');
const TARGET = process.env.CARGO_TARGET_DIR || join(ROOT, 'target');
const BIN = join(TARGET, 'debug', 'almux' + EXE);
const children = [];

function must(result, what) {
  if (result.status !== 0) throw new Error(what + ' failed:\n' + result.stdout + result.stderr);
}

function prepare() {
  must(spawnSync('cargo', ['build', '-p', 'almux', '--quiet'], { cwd: ROOT, encoding: 'utf8' }), 'cargo build');
  mkdirSync(BINDIR, { recursive: true });
  mkdirSync(STANDIN_OUT, { recursive: true });
  must(spawnSync('rustc', ['-O', join(ROOT, 'proof', 'shim.rs'), '-o', join(BINDIR, 'shim' + EXE)], { cwd: TMP, encoding: 'utf8' }), 'rustc shim');
  for (const name of ['claude', 'psmux', 'almnc', 'alt', 'almnc-relay']) copyFileSync(join(BINDIR, 'shim' + EXE), join(BINDIR, name + EXE));
  mkdirSync(SHIMS, { recursive: true });
  for (const name of readdirSync(join(ROOT, 'proof', 'standins'))) copyFileSync(join(ROOT, 'proof', 'standins', name), join(SHIMS, name));
  copyFileSync(join(ROOT, 'crates', 'proxy', 'tests', 'fake_almnc.py'), join(SHIMS, 'almnc.py'));
}

function baseEnv(home, extra = {}) {
  const env = {};
  for (const [k, v] of Object.entries(process.env)) {
    if (!/^(ALMUX_|ALMNC_|ANTHROPIC_|CLAUDE_|TMUX|PSMUX|NO_COLOR)/i.test(k)) env[k] = v;
  }
  const pathKey = Object.keys(env).find(k => k.toLowerCase() === 'path') || 'PATH';
  env[pathKey] = BINDIR + delimiter + env[pathKey];
  return {
    ...env,
    ALMUX_HOME: home,
    ALMUX_ALT: 'off',
    ALMUX_MUX: 'psmux',
    ALMUX_CLAUDE: join(BINDIR, 'claude' + EXE),
    ALMUX_ALMNC: join(TMP, 'no-almnc'),
    ALMNC_HOME: join(TMP, 'almnc-home'),
    ALMUX_MAILBOX_DIR: join(ROOT, 'plugins', 'almux'),
    PROOF_SHIM_DIR: SHIMS,
    PROOF_MUX_STATE: join(home, 'mux-state.json'),
    STANDIN_OUT,
    NO_COLOR: '1',
    NODE_NO_WARNINGS: '1',
    ...extra
  };
}

function launch(args, env, cwd) {
  return new Promise(done => {
    const child = spawn(BIN, args, { env, cwd, stdio: ['ignore', 'pipe', 'pipe'], windowsHide: true });
    let stdout = '', stderr = '';
    child.stdout.on('data', d => { stdout += d; });
    child.stderr.on('data', d => { stderr += d; });
    const timer = setTimeout(() => child.kill(), 90000);
    child.on('close', status => { clearTimeout(timer); done({ status, stdout, stderr }); });
  });
}

function almux(env, args, input) {
  const r = spawnSync(BIN, args, { env, encoding: 'utf8', input, timeout: 60000 });
  return { exit: r.status, stdout: r.stdout ?? '', stderr: r.stderr ?? '' };
}

const LOGINS = ['a', 'b'];
function makeHome(name, { mode = 'fallback', extra = '' } = {}) {
  const home = join(TMP, name);
  mkdirSync(home, { recursive: true });
  let config = 'mode = "' + mode + '"\ncooldown_minutes = 30\n' + extra + '\n';
  for (const login of LOGINS) {
    const dir = join(home, 'login-' + login);
    mkdirSync(dir, { recursive: true });
    writeFileSync(join(dir, '.credentials.json'), JSON.stringify({ claudeAiOauth: {
      accessToken: 'fake-oauth-token-' + login, refreshToken: 'fake-refresh', expiresAt: Date.now() + 86400000 } }));
    config += '\n[[login]]\nname = "' + login + '"\ndir = "' + dir.replaceAll('\\', '/') + '"\n';
  }
  writeFileSync(join(home, 'config.toml'), config);
  return home;
}

function sse(usage, edit) {
  const start = { type: 'message_start', message: { id: 'msg_proof_' + usage.input_tokens, type: 'message', role: 'assistant', model: 'claude-proof', content: [], usage: { ...usage, output_tokens: 1 } } };
  const blocks = edit ? [['content_block_start', { type: 'content_block_start', index: 0, content_block: { type: 'tool_use', id: 'toolu_edit', name: 'Edit', input: {} } }],
    ['content_block_delta', { type: 'content_block_delta', index: 0, delta: { type: 'input_json_delta', partial_json: JSON.stringify({ file_path: edit, old_string: 'a', new_string: 'b' }) } }],
    ['content_block_stop', { type: 'content_block_stop', index: 0 }]] : [];
  return 'event: message_start\ndata: ' + JSON.stringify(start) + '\n\n' +
    blocks.map(([event, data]) => 'event: ' + event + '\ndata: ' + JSON.stringify(data) + '\n\n').join('') +
    'event: message_delta\ndata: ' + JSON.stringify({ type: 'message_delta', delta: { stop_reason: edit ? 'tool_use' : 'end_turn' }, usage: { output_tokens: usage.output_tokens } }) + '\n\n' +
    'event: message_stop\ndata: {"type":"message_stop"}\n\n';
}

async function upstream({ util = {}, cacheRead = 100 } = {}) {
  const seen = [];
  let count = 0;
  const server = createServer((req, res) => {
    const chunks = [];
    req.on('data', c => chunks.push(c));
    req.on('end', () => {
      const raw = Buffer.concat(chunks).toString();
      let body = {};
      try { body = JSON.parse(raw); } catch {}
      const login = (req.headers.authorization || '').replace(/^Bearer fake-oauth-token-/, '') || '?';
      const n = ++count;
      const limited = raw.includes('LIMIT_ALL') || (raw.includes('LIMIT_A') && login === 'a');
      const ping = body.stream === false;
      const failing = ping && raw.includes('FAIL_PING');
      seen.push({ n, path: req.url, bytes: chunks.reduce((a, c) => a + c.length, 0), login, session: req.headers['x-claude-code-session-id'] ?? null,
        keepaliveHeader: req.headers['x-almux-keepalive'] ?? null, body, status: limited ? 429 : failing ? 500 : 200 });
      const headers = {
        'anthropic-ratelimit-unified-status': limited ? 'rejected' : 'allowed',
        'anthropic-ratelimit-unified-5h-utilization': String(util[login] ?? 0.1),
        'anthropic-ratelimit-unified-7d-utilization': '0.05'
      };
      if (limited) {
        headers['anthropic-ratelimit-unified-reset'] = String(Math.floor(Date.now() / 1000) + 120);
        res.writeHead(429, { ...headers, 'content-type': 'application/json' });
        return res.end(JSON.stringify({ type: 'error', error: { type: 'rate_limit_error', message: 'You hit your usage limit (answered by login ' + login + ')' } }));
      }
      if (failing) {
        res.writeHead(500, { ...headers, 'content-type': 'application/json' });
        return res.end(JSON.stringify({ type: 'error', error: { type: 'api_error', message: 'overloaded' } }));
      }
      const usage = { input_tokens: 10 * n, cache_read_input_tokens: ping && raw.includes('DEAD_CACHE') ? 0 : raw.includes('BIG_CONTEXT') ? 200000 : cacheRead, cache_creation_input_tokens: 20, output_tokens: 5 };
      if (body.stream) {
        res.writeHead(200, { ...headers, 'content-type': 'text/event-stream' });
        return res.end(sse(usage, /EDIT_REPLY ([\w./:-]+)/.exec(raw)?.[1]));
      }
      res.writeHead(200, { ...headers, 'content-type': 'application/json' });
      res.end(JSON.stringify({ type: 'message', role: 'assistant', content: [{ type: 'text', text: 'ok' }], usage }));
    });
  });
  await new Promise(done => server.listen(0, '127.0.0.1', done));
  children.push({ kill: () => server.close() });
  return { url: 'http://127.0.0.1:' + server.address().port, seen, server };
}

async function serve(home, up, extra = {}) {
  rmSync(join(home, 'serve.json'), { force: true });
  const env = baseEnv(home, { ALMUX_UPSTREAM: up.url, ...extra });
  const child = spawn(BIN, ['serve', '--port', '0'], { env, stdio: ['ignore', 'pipe', 'pipe'], windowsHide: true });
  let log = '';
  child.stdout.on('data', d => { log += d; });
  child.stderr.on('data', d => { log += d; });
  children.push(child);
  for (let i = 0; i < 200; i++) {
    await sleep(50);
    if (existsSync(join(home, 'serve.json'))) {
      try {
        const info = JSON.parse(readFileSync(join(home, 'serve.json'), 'utf8'));
        if (log.includes('listening')) return { ...info, url: 'http://127.0.0.1:' + info.port, child, env, log: () => log };
      } catch {}
    }
  }
  throw new Error('almux serve did not start: ' + log);
}

async function post(svc, path, body, headers = {}) {
  const res = await fetch(svc.url + path, { method: 'POST', headers: { 'content-type': 'application/json', 'anthropic-version': '2023-06-01', ...headers }, body: JSON.stringify(body) });
  return { status: res.status, text: await res.text() };
}

function message(text, { session, stream = true, tools = false, cache = false } = {}) {
  const content = cache ? [{ type: 'text', text, cache_control: { type: 'ephemeral' } }] : text;
  const body = { model: 'claude-proof', max_tokens: 64, stream, messages: [{ role: 'user', content }] };
  if (tools) body.tools = [{ name: 'Read', description: 'read', input_schema: { type: 'object' } }];
  return body;
}

let current = null;
class Snapshot {
  constructor(nn, name, title) { Object.assign(this, { nn, name, title, lines: [], checks: [], uuids: new Map() }); current = this; }
  say(text) { this.lines.push(text); }
  cmd(text, out) {
    this.lines.push('$ ' + text);
    if (out !== undefined) this.lines.push(typeof out === 'string' ? out.replace(/\s+$/, '') : JSON.stringify(out, null, 2));
  }
  check(label, ok) { this.checks.push([label, Boolean(ok)]); return Boolean(ok); }
  get passed() { return this.checks.length > 0 && this.checks.every(([, ok]) => ok); }
  clean(text) {
    const slashes = p => [p, p.replaceAll('\\', '/'), p.replaceAll('\\', '\\\\'), p.replaceAll('\\', '\\\\\\\\')];
    const places = [[TMP, '<TMP>'], [ROOT, '<REPO>'], [process.execPath, '<node>'], [realpathSync.native(tmpdir()), '<SYSTEM-TEMP>'], [homedir(), '<HOME>']];
    for (const [path, label] of places) for (const form of slashes(path)) text = text.split(form).join(label);
    return text
      .replace(/\r\n/g, '\n')
      .replace(/127\.0\.0\.1:\d+/g, '127.0.0.1:<PORT>')
      .replace(/[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/gi, id => {
        if (!this.uuids.has(id)) this.uuids.set(id, '<uuid-' + (this.uuids.size + 1) + '>');
        return this.uuids.get(id);
      })
      .replace(/\b[0-9a-f]{32}\b/g, '<hex>')
      .replace(/\b1[6-9]\d{8}(\.\d+)?\b/g, '<epoch>')
      .replace(/((?:elapsed_ms|age_seconds|created|acknowledged|read_at)\\*"?\s*:\s*)\d+/g, '$1<n>')
      .replace(/\b\d+ ?ms\b/g, '<n>ms')
      .replace(/almux-(role|profile)-[A-Za-z0-9]{6}/g, 'almux-$1-<random>')
      .replace(/resting (\d+[dhms] ?)+/g, 'resting <duration> ');
  }
  write() {
    const result = this.passed ? 'PASS' : 'FAIL';
    const text = [this.title, '='.repeat(this.title.length), '', ...this.lines, '', 'CHECKS',
      ...this.checks.map(([label, ok]) => (ok ? '[PASS] ' : '[FAIL] ') + label), '', 'RESULT: ' + result, ''].join('\n');
    writeFileSync(join(SNAPSHOTS, this.nn + '-' + this.name + '.txt'), this.clean(text));
    return result;
  }
}

const attemptsOf = report => report.sessions.flatMap(s => s.recent_attempts.map(a => s.id + ' attempt ' + a.attempt + ': login ' + a.login + ' -> ' + a.http_status));
const statusJson = env => JSON.parse(almux(env, ['status', '--json']).stdout);
const loginState = (report, name) => report.logins.find(l => l.name === name).state;
const seenLine = s => '#' + s.n + ' ' + s.path + ' login=' + s.login + ' session=' + s.session + ' -> ' + s.status;

async function routing() {
  const snap = new Snapshot('01', 'login-routing', 'Login routing: fallback, headroom, 429 retry, all-fail, cooldown');
  const up = await upstream();
  const home = makeHome('routing');
  const svc = await serve(home, up, { ALMUX_API_RATES: JSON.stringify({ 'claude-proof': [3, 15, 0.3, 3.75] }) });
  snap.say('ALMUX_API_RATES prices claude-proof at 3 / 15 / 0.3 / 3.75 USD per million fresh input / output / cache read / cache write tokens.');
  snap.say('Fake upstream answers 429 (unified-status rejected) to login a for any body containing LIMIT_A, and to every login for LIMIT_ALL.');
  snap.say('');
  snap.say('## fallback mode (config.toml mode = "fallback", logins a then b)');
  let r = await post(svc, '/v1/messages', message('hello'), { 'x-claude-code-session-id': 'route-1' });
  snap.cmd('POST /v1/messages session=route-1 "hello"', 'HTTP ' + r.status);
  snap.check('fallback sends the first request on login a', r.status === 200 && up.seen.at(-1).login === 'a');
  const before = up.seen.length;
  r = await post(svc, '/v1/messages', message('LIMIT_A please'), { 'x-claude-code-session-id': 'route-2' });
  snap.cmd('POST /v1/messages session=route-2 "LIMIT_A please"', 'HTTP ' + r.status);
  const retry = up.seen.slice(before);
  snap.say('upstream saw:\n' + retry.map(seenLine).join('\n'));
  snap.check('429 on login a is retried on login b and the client gets b\'s 200', r.status === 200 && retry.map(s => s.login + s.status).join() === 'a429,b200');
  let report = statusJson(svc.env);
  snap.say('login states after the 429: ' + report.logins.map(l => l.name + '=' + l.state).join(', '));
  snap.check('login a is resting (cooldown) after its 429', loginState(report, 'a') === 'resting');
  const cooled = up.seen.length;
  r = await post(svc, '/v1/messages', message('hello again'), { 'x-claude-code-session-id': 'route-3' });
  snap.cmd('POST /v1/messages session=route-3 "hello again"', 'HTTP ' + r.status);
  snap.say('upstream saw:\n' + up.seen.slice(cooled).map(seenLine).join('\n'));
  snap.check('while a rests, a new request goes straight to b (no attempt on a)', up.seen.slice(cooled).map(s => s.login).join() === 'b');

  snap.say('');
  snap.say('## every login refuses (fresh home)');
  const up2 = await upstream();
  const svc2 = await serve(makeHome('routing-allfail'), up2);
  r = await post(svc2, '/v1/messages', message('LIMIT_ALL'), { 'x-claude-code-session-id': 'all-1' });
  snap.cmd('POST /v1/messages session=all-1 "LIMIT_ALL"', 'HTTP ' + r.status + '\n' + r.text);
  snap.say('upstream saw:\n' + up2.seen.map(seenLine).join('\n'));
  snap.check('both logins were tried', up2.seen.map(s => s.login).join() === 'a,b');
  snap.check('the client gets the original 429 from login a, not b\'s', r.status === 429 && r.text.includes('answered by login a'));
  const all = up2.seen.length;
  r = await post(svc2, '/v1/messages', message('LIMIT_ALL again'), { 'x-claude-code-session-id': 'all-2' });
  snap.cmd('POST /v1/messages session=all-2 "LIMIT_ALL again" (both logins resting)', 'HTTP ' + r.status);
  snap.say('upstream saw:\n' + up2.seen.slice(all).map(seenLine).join('\n'));
  snap.check('with every login resting almux still sends (no invented 503) and returns the real 429', r.status === 429 && up2.seen.length > all);

  snap.say('');
  snap.say('## headroom mode (login a reports 5h utilization 0.9, b reports 0.2)');
  const up3 = await upstream({ util: { a: 0.9, b: 0.2 } });
  const svc3 = await serve(makeHome('routing-headroom', { mode: 'headroom' }), up3);
  const step = async (session, text) => {
    const res = await post(svc3, '/v1/messages', message(text), { 'x-claude-code-session-id': session });
    const login = up3.seen.at(-1).login;
    snap.cmd('POST /v1/messages session=' + session + ' "' + text + '"', 'HTTP ' + res.status + ' answered by login ' + login);
    return login;
  };
  const h1 = await step('head-1', 'first');
  snap.check('with no usage known yet, headroom picks the first login (a)', h1 === 'a');
  const h2 = await step('head-2', 'second session');
  snap.check('a new session goes to the login with more headroom (b at 0.2 vs a at 0.9)', h2 === 'b');
  const h3 = await step('head-1', 'first again');
  snap.check('an existing session sticks to its login while it is under 100%', h3 === 'a');
  const up3b = await upstream({ util: { a: 1.0, b: 0.2 } });
  snap.say('(login a now reports 5h utilization 1.0)');
  const svc3b = await serve(makeHome('routing-headroom-full', { mode: 'headroom' }), up3b);
  await post(svc3b, '/v1/messages', message('fill a'), { 'x-claude-code-session-id': 'full-1' });
  snap.cmd('POST /v1/messages session=full-1 "fill a"', 'answered by login ' + up3b.seen.at(-1).login);
  await post(svc3b, '/v1/messages', message('next turn'), { 'x-claude-code-session-id': 'full-1' });
  snap.cmd('POST /v1/messages session=full-1 "next turn"', 'answered by login ' + up3b.seen.at(-1).login);
  snap.check('a session leaves its login once that login reports 100% utilization', up3b.seen.map(s => s.login).join() === 'a,b');
  return { snap: snap.write(), svc };
}

async function status(svc) {
  const snap = new Snapshot('02', 'status', 'Usage accounting: almux status and almux status --json');
  snap.say('Same almux service and sessions as 01-login-routing (route-1, route-2 with a 429 retry, route-3).');
  const table = almux(svc.env, ['status']);
  snap.cmd('almux status', table.stdout + table.stderr);
  const json = almux(svc.env, ['status', '--json']);
  const report = JSON.parse(json.stdout);
  for (const s of report.sessions) s.recent_attempts.forEach(a => { a.request_id = '<request-id>'; });
  report.sessions.sort((x, y) => x.id.localeCompare(y.id));
  snap.cmd('almux status --json', report);
  snap.check('status exits 0 and the table names both logins', table.exit === 0 && /\ba\b/.test(table.stdout) && /\bb\b/.test(table.stdout));
  snap.check('--json is one line', json.stdout.trim().split('\n').length === 1);
  const route2 = report.sessions.find(s => s.id === 'route-2');
  snap.check('route-2 lists attempt 1 on a (429) then attempt 2 on b (200)', route2 && route2.recent_attempts.map(a => a.login + a.http_status).join() === 'a429,b200');
  const route1 = report.sessions.find(s => s.id === 'route-1');
  snap.check('route-1 tokens match the fake upstream usage (input 10, cache read 100, cache write 20, output 5)',
    route1 && route1.input_tokens === 10 && route1.cache_read_tokens === 100 && route1.cache_write_tokens === 20 && route1.output_tokens === 5);
  snap.check('route-1 cost follows ALMUX_API_RATES: (10x3 + 5x15 + 100x0.3 + 20x3.75) / 1e6 = 0.00021 USD', Math.abs((route1?.cost_usd ?? 0) - 0.00021) < 1e-12);
  snap.check('login a is reported resting, b healthy', loginState(report, 'a') === 'resting' && loginState(report, 'b') === 'healthy');
  snap.check('the table shows the retry chain for route-2', table.stdout.includes('a 429 → b 200'));
  return snap.write();
}

const noteOf = body => {
  const last = body.messages.at(-1);
  const blocks = Array.isArray(last.content) ? last.content : [];
  return blocks.map(b => b.text || '').find(t => t.startsWith('[almux previous call]')) ?? null;
};
const notesIn = body => body.messages.flatMap((m, i) => (Array.isArray(m.content) ? m.content : [])
  .filter(b => (b.text || '').startsWith('[almux previous call]')).map(b => 'message ' + i + ': ' + b.text));

async function meter() {
  const snap = new Snapshot('03', 'meter-note', 'Per-call meter note: added to the next user turn, frozen across retries, keepalive excluded');
  const up = await upstream();
  const svc = await serve(makeHome('meter'), up);
  const headers = { 'x-claude-code-session-id': 'meter-1' };
  const turn1 = message('first question');
  let r = await post(svc, '/v1/messages', turn1, headers);
  snap.cmd('POST /v1/messages session=meter-1 "first question"', 'HTTP ' + r.status);
  snap.say('upstream body notes: ' + JSON.stringify(notesIn(up.seen.at(-1).body)));
  snap.check('the first call of a session carries no note', notesIn(up.seen.at(-1).body).length === 0);

  const turn2 = { ...turn1, messages: [...turn1.messages, { role: 'assistant', content: 'answer one' }, { role: 'user', content: 'second question LIMIT_A' }] };
  const mark = up.seen.length;
  r = await post(svc, '/v1/messages', turn2, headers);
  snap.cmd('POST /v1/messages session=meter-1 "second question LIMIT_A" (a answers 429, retried on b)', 'HTTP ' + r.status);
  const attempts = up.seen.slice(mark);
  for (const a of attempts) snap.say('attempt on login ' + a.login + ' (' + a.status + ') notes: ' + JSON.stringify(notesIn(a.body), null, 1));
  const n1 = noteOf(attempts[0].body), n2 = noteOf(attempts[1]?.body ?? { messages: [{}] });
  snap.check('the next user turn gets a note with the previous call\'s usage (input 10, cache read 100)', n1 && n1.includes('"input":10') && n1.includes('"cache_read":100'));
  snap.check('the retry on login b sends the identical note (frozen)', n1 && n1 === n2);

  const ping = { ...turn2, stream: false, max_tokens: 1 };
  const markKeep = up.seen.length;
  r = await post(svc, '/v1/messages', ping, { ...headers, 'x-almux-keepalive': '1' });
  snap.cmd('POST /v1/messages session=meter-1 with x-almux-keepalive: 1', 'HTTP ' + r.status);
  const kept = up.seen[markKeep];
  snap.say('keepalive call: usage input ' + JSON.parse(r.text).usage.input_tokens + ', x-almux-keepalive forwarded upstream: ' + kept.keepaliveHeader + ', notes in body: ' + JSON.stringify(notesIn(kept.body)));
  snap.check('a keepalive call gets no note and its header is not forwarded', notesIn(kept.body).length === 0 && kept.keepaliveHeader === null);

  const turn3 = { ...turn2, messages: [...turn2.messages, { role: 'assistant', content: 'answer two' }, { role: 'user', content: 'third question' }] };
  const mark3 = up.seen.length;
  r = await post(svc, '/v1/messages', turn3, headers);
  snap.cmd('POST /v1/messages session=meter-1 "third question" (history resent as Claude Code sends it, without notes)', 'HTTP ' + r.status);
  const third = up.seen[mark3];
  snap.say('notes in upstream body:\n' + notesIn(third.body).join('\n'));
  const lastNote = noteOf(third.body);
  snap.check('the earlier user turn keeps the exact note it was first sent with (prompt prefix unchanged)', notesIn(third.body)[0] === 'message 2: ' + n1);
  snap.check('the new note describes the last real call (b, input ' + 10 * attempts[1].n + '), not the keepalive call (input ' + 10 * kept.n + ')',
    lastNote && lastNote.includes('"input":' + 10 * attempts[1].n + ',') && !lastNote.includes('"input":' + 10 * kept.n + ','));
  return snap.write();
}

async function keepalive() {
  const snap = new Snapshot('04', 'keepalive', 'Cache keepalive: one ping at 0.9 x 300 s, and the stop rules');
  if (!SLOW) {
    snap.say('SKIPPED: the first ping is due 270 s after the request (0.9 x the 5-minute cache life) and almux has no');
    snap.say('setting to shorten it. Run node proof/run.mjs --slow to wait for it.');
    writeFileSync(join(SNAPSHOTS, '04-keepalive.txt'), snap.clean([snap.title, '', ...snap.lines, '', 'RESULT: SKIPPED', ''].join('\n')));
    return 'SKIPPED (run with --slow)';
  }
  const up = await upstream();
  const home = makeHome('keepalive', { extra: '[keepalive]\nenabled = true\n' });
  const svc = await serve(home, up);
  const send = (session, body, extra = {}) => post(svc, '/v1/messages', body, { 'x-claude-code-session-id': session, ...extra });
  const cases = [
    ['keep-main', message('main thread', { tools: true, cache: true }), {}, 'main thread with a cache mark: pinged'],
    ['keep-ended', message('ended thread', { tools: true, cache: true }), {}, 'POST /api/session/end afterwards: not pinged'],
    ['keep-subagent', message('sub-agent', { tools: true, cache: true }), { 'x-claude-code-agent-id': 'agent-1' }, 'sub-agent: not pinged'],
    ['keep-nocache', message('no cache mark', { tools: true }), {}, 'no cache mark: not pinged'],
    ['keep-limited', message('LIMIT_ALL', { tools: true, cache: true }), {}, 'answered 429 by every login: not pinged']
  ];
  for (const [session, body, extra, why] of cases) {
    const r = await send(session, body, extra);
    snap.cmd('POST /v1/messages session=' + session + ' (' + why + ')', 'HTTP ' + r.status);
  }
  const end = await fetch(svc.url + '/api/session/end', { method: 'POST', headers: { 'content-type': 'application/json', 'x-almux-key': svc.key }, body: JSON.stringify({ session_id: 'keep-ended' }) });
  snap.cmd('POST /api/session/end {"session_id":"keep-ended"}', 'HTTP ' + end.status + ' ' + await end.text());
  const real = up.seen.length;
  const started = Date.now();
  while (Date.now() - started < 285000 && up.seen.length === real) await sleep(1000);
  await sleep(5000);
  const pings = up.seen.slice(real);
  snap.say('waited for the ping; upstream saw ' + pings.length + ' more request(s):');
  for (const p of pings) snap.say(seenLine(p) + ' stream=' + p.body.stream + ' max_tokens=' + p.body.max_tokens);
  snap.check('exactly one ping, for keep-main', pings.length === 1 && pings[0].session === 'keep-main');
  snap.check('the ping repeats the body with stream off and max_tokens 1', pings[0]?.body.stream === false && pings[0]?.body.max_tokens === 1);
  snap.check('the ping came 270 s or later after the request', Date.now() - started >= 265000);
  const report = statusJson(svc.env);
  const main = report.sessions.find(s => s.id === 'keep-main');
  snap.cmd('almux status --json (session keep-main)', { requests: main.requests, latest: { ...main.latest, elapsed_ms: '<n>' } });
  snap.check('status records the ping as a keepalive call', main.latest?.keepalive === true);
  return snap.write();
}

async function keepaliveStops() {
  const snap = new Snapshot('16', 'keepalive-stops', 'Keepalive stop rules at test-only timings (ALMUX_KEEPALIVE_PING_SECONDS=0.5)');
  snap.say('A ping normally comes 270 s after a request. almux serve reads ALMUX_KEEPALIVE_PING_SECONDS (tests only) to use that many seconds instead.');
  const rules = [
    ['cache-read-zero', 'DEAD_CACHE', '', 'the first ping reads nothing from the cache (the entry is gone): the lane stops after 1 ping'],
    ['three-failures', 'FAIL_PING', '', 'every ping is answered 500: the lane stops after 3 pings in a row'],
    ['idle-limit', 'idle', 'max_idle_minutes = 0.05\n', 'healthy pings, max_idle_minutes = 0.05 (3 s) since the last real request: pings stop without a final one']
  ];
  const counts = {};
  for (const [name, marker, extra, why] of rules) {
    const up = await upstream();
    const home = makeHome('keepalive-' + name, { extra: '[keepalive]\nenabled = true\n' + extra });
    const svc = await serve(home, up, { ALMUX_KEEPALIVE_PING_SECONDS: '0.5' });
    const session = 'stop-' + name;
    const r = await post(svc, '/v1/messages', message(marker, { tools: true, cache: true }), { 'x-claude-code-session-id': session });
    snap.cmd('POST /v1/messages session=' + session + ' (' + why + ')', 'HTTP ' + r.status);
    const pings = () => up.seen.slice(1);
    let last = -1;
    let quietSince = Date.now();
    const started = Date.now();
    while (Date.now() - started < 20000 && Date.now() - quietSince < 4000) {
      await sleep(250);
      if (pings().length !== last) { last = pings().length; quietSince = Date.now(); }
    }
    counts[name] = pings();
      if (name === 'idle-limit') snap.say('upstream saw 2 or more healthy pings, then nothing for 4 s (the exact count varies with timing)');
    else {
      snap.say('upstream saw ' + counts[name].length + ' ping(s), then nothing for 4 s:');
      for (const p of counts[name]) snap.say(seenLine(p) + ' stream=' + p.body.stream + ' max_tokens=' + p.body.max_tokens);
    }
    svc.child.kill();
  }
  snap.check('cache read of zero: exactly one ping, then the lane stops', counts['cache-read-zero'].length === 1);
  snap.check('three failures in a row: exactly three pings (each answered 500), then the lane stops', counts['three-failures'].length === 3 && counts['three-failures'].every(p => p.status === 500));
  snap.check('idle limit: at least two healthy pings, no more than the 3 s limit allows, then the lane stops', counts['idle-limit'].length >= 2 && counts['idle-limit'].length <= 6);
  snap.check('every ping repeats the body with stream off and max_tokens 1', Object.values(counts).flat().every(p => p.body.stream === false && p.body.max_tokens === 1));
  return snap.write();
}

async function roleCliProof() {
  const snap = new Snapshot('12', 'role-cli', 'almux role list / show / new');
  const home = join(TMP, 'rolecli');
  mkdirSync(home, { recursive: true });
  const env = baseEnv(home);
  const run = (...args) => {
    const r = almux(env, ['role', ...args]);
    const clean = s => s.split('\n').filter(l => !/ExperimentalWarning|trace-warnings/.test(l)).join('\n').split(home).join('<home>').trim();
    snap.cmd('almux role ' + args.join(' '), clean(r.stdout + r.stderr) + (r.exit ? '\n[exit ' + r.exit + ']' : ''));
    return r;
  };
  const empty = run('list');
  const made = run('new', 'reviewer', '--description', 'Reviews diffs');
  const listed = run('list');
  const shown = run('show', 'reviewer');
  const dup = run('new', 'reviewer');
  const bad = run('new', 'Bad_Name');
  const inRole = almux({ ...env, ALMUX_ROLE: 'reviewer' }, ['role', 'list']);
  snap.cmd('ALMUX_ROLE=reviewer almux role list', (inRole.stdout + inRole.stderr).split('\n').filter(l => /almux mailbox:/.test(l)).join('\n'));
  snap.check('list is empty before any role exists', empty.exit === 0 && !empty.stdout.trim());
  snap.check('new creates the role', made.exit === 0 && /Created/.test(made.stdout));
  snap.check('list shows it', listed.stdout.trim() === 'reviewer');
  snap.check('show lists the plugin, agent and startup files', /plugin\.json/.test(shown.stdout) && /agents\/reviewer\.md/.test(shown.stdout) && /startup\.json/.test(shown.stdout));
  snap.check('a duplicate is refused', dup.exit !== 0);
  snap.check('a bad name is refused', bad.exit !== 0);
  snap.check('a role session cannot manage roles', inRole.exit !== 0);
  return snap.write();
}

async function adoptProof() {
  const snap = new Snapshot('11', 'adopt-plugin', 'almux adopt / plugins / verify / assign / unadopt');
  const home = join(TMP, 'adopt');
  mkdirSync(home, { recursive: true });
  const env = baseEnv(home);
  const src = join(TMP, 'adopt-src');
  mkdirSync(join(src, '.claude-plugin'), { recursive: true });
  mkdirSync(join(src, 'hooks'), { recursive: true });
  mkdirSync(join(src, 'skills', 'a'), { recursive: true });
  writeFileSync(join(src, '.claude-plugin', 'plugin.json'), JSON.stringify({ name: 'helper' }));
  writeFileSync(join(src, 'hooks', 'hooks.json'), '{}');
  writeFileSync(join(src, 'skills', 'a', 'SKILL.md'), 'hello');
  const run = (...args) => {
    const r = almux(env, args);
    const clean = s => s.split('\n').filter(l => !/ExperimentalWarning|trace-warnings/.test(l)).join('\n').split(home).join('<home>').split(src).join('<src>').replace(/"(adoptedAt|pinned|now)": "[^"]*"/g, '"$1": "<masked>"').trim();
    snap.cmd('almux ' + args.map(a => a.replace(home, '<home>').replace(src, '<src>')).join(' '), clean(r.stdout + r.stderr) + (r.exit ? '\n[exit ' + r.exit + ']' : ''));
    return r;
  };
  const added = run('adopt', src);
  const listed = run('plugins');
  const ok = run('verify', 'helper');
  writeFileSync(join(home, 'catalog', 'helper', 'skills', 'a', 'SKILL.md'), 'tampered');
  snap.say('(the catalog copy of skills/a/SKILL.md is edited by hand)');
  const bad = run('verify', 'helper');
  const dup = run('adopt', src);
  run('assign', 'work', 'reviewer', 'helper');
  run('assign', 'work', 'builder', 'helper');
  run('assign', 'work', 'builder', 'helper', '--remove');
  const roles = JSON.parse(readFileSync(join(home, 'profiles.json'), 'utf8')).work.roles;
  snap.cmd('profiles.json roles (plugins per role)', Object.fromEntries(Object.entries(roles).map(([k, v]) => [k, v.plugins.map(p => p.replace(home, '<home>').replace(/\\\\/g, '/'))])));
  const inRole = almux({ ...env, ALMUX_ROLE: 'reviewer' }, ['adopt', src]);
  snap.cmd('ALMUX_ROLE=reviewer almux adopt <src>', (inRole.stdout + inRole.stderr).split('\n').filter(l => /almux mailbox:/.test(l)).join('\n'));
  const gone = run('unadopt', 'helper');
  const remoteWork = join(TMP, 'adopt-remote-work');
  const bare = join(TMP, 'adopt-remote.git');
  const git = (cwd, ...a) => must(spawnSync('git', ['-c', 'user.name=proof', '-c', 'user.email=proof@example.com', ...a], { cwd, encoding: 'utf8' }), 'git ' + a[0]);
  const head = cwd => spawnSync('git', ['rev-parse', 'HEAD'], { cwd, encoding: 'utf8' }).stdout.trim();
  mkdirSync(join(remoteWork, '.claude-plugin'), { recursive: true });
  mkdirSync(join(remoteWork, 'skills', 'a'), { recursive: true });
  writeFileSync(join(remoteWork, '.claude-plugin', 'plugin.json'), JSON.stringify({ name: 'remote-helper' }));
  writeFileSync(join(remoteWork, 'skills', 'a', 'SKILL.md'), 'version one');
  git(remoteWork, 'init', '-q', '-b', 'main');
  git(remoteWork, 'add', '.');
  git(remoteWork, 'commit', '-q', '-m', 'one');
  git(remoteWork, 'tag', 'v1');
  const firstCommit = head(remoteWork);
  writeFileSync(join(remoteWork, 'skills', 'a', 'SKILL.md'), 'version two');
  git(remoteWork, 'commit', '-q', '-am', 'two');
  const headCommit = head(remoteWork);
  git(remoteWork, 'clone', '-q', '--bare', remoteWork, bare);
  const url = pathToFileURL(bare).href;
  snap.say('(a local bare git repository is the remote: two commits, the first tagged v1; head is the second)');
  const runRemote = (...args) => {
    const r = almux(env, args);
    const masked = s => s.split(headCommit).join('<head-commit>').split(firstCommit).join('<v1-commit>');
    const clean = s => masked(s).split('\n').filter(l => !/ExperimentalWarning|trace-warnings/.test(l)).join('\n').split(home).join('<home>').replace(/"(adoptedAt|pinned|now)": "[^"]*"/g, '"$1": "<masked>"').trim();
    snap.cmd('almux ' + args.map(a => a.replace(url, '<remote-url>')).join(' ') + '   (<remote-url> = file:// URL of the bare repo)', clean(r.stdout + r.stderr).split(url).join('<remote-url>') + (r.exit ? '\n[exit ' + r.exit + ']' : ''));
    return r;
  };
  const fromHead = runRemote('adopt', url);
  const headFile = readFileSync(join(home, 'catalog', 'remote-helper', 'skills', 'a', 'SKILL.md'), 'utf8');
  const headVerify = runRemote('verify', 'remote-helper');
  runRemote('unadopt', 'remote-helper');
  const fromTag = runRemote('adopt', url + '#v1');
  const tagFile = readFileSync(join(home, 'catalog', 'remote-helper', 'skills', 'a', 'SKILL.md'), 'utf8');
  runRemote('unadopt', 'remote-helper');
  const badRef = runRemote('adopt', url + '#nosuchref');
  const badSyntax = runRemote('adopt', url + '#--upload-pack=x');
  snap.say('catalog entries left after the failures: ' + JSON.stringify(existsSync(join(home, 'catalog')) ? readdirSync(join(home, 'catalog')) : []));
  const netChecks = [];
  if (process.env.ALMUX_PROOF_NET === '1') {
    const netEnv = { ...env, GIT_CONFIG_COUNT: '1', GIT_CONFIG_KEY_0: 'http.proxyAuthMethod', GIT_CONFIG_VALUE_0: 'basic' };
    const netRun = (label, ...args) => {
      const r = almux(netEnv, args);
      const text = (r.stdout + r.stderr).split('\n').filter(l => !/ExperimentalWarning|trace-warnings/.test(l)).join('\n').split(home).join('<home>').trim();
      snap.cmd('[ALMUX_PROOF_NET=1] almux ' + args.join(' ') + '   (' + label + ')', text.slice(0, 700) + (r.exit ? '\n[exit ' + r.exit + ']' : ''));
      return r;
    };
    const parse = r => { try { return JSON.parse(r.stdout); } catch { return {}; } };
    const repo = 'obra/superpowers-lab';
    const https = netRun('real https clone', 'adopt', 'https://github.com/' + repo + '.git');
    const pinned = parse(https);
    netRun('cleanup', 'unadopt', 'superpowers-lab');
    const short = netRun('owner/repo shorthand with a branch ref', 'adopt', repo + '#main');
    const shortOut = parse(short);
    netRun('cleanup', 'unadopt', 'superpowers-lab');
    const byCommit = netRun('shorthand with a commit ref', 'adopt', repo + '#' + (pinned.commit || 'missing'));
    netRun('cleanup', 'unadopt', 'superpowers-lab');
    const ssh = netRun('ssh URL, clone attempted', 'adopt', 'ssh://git@github.com/' + repo + '.git');
    netChecks.push(
      ['a real https URL is cloned and pinned to a 40-hex commit with the URL as origin', https.exit === 0 && /^[0-9a-f]{40}$/.test(pinned.commit || '') && pinned.origin === 'https://github.com/' + repo + '.git'],
      ['owner/repo#main expands to the https URL, records ref main and resolves to a commit', short.exit === 0 && shortOut.ref === 'main' && shortOut.origin === 'https://github.com/' + repo + '.git' && /^[0-9a-f]{40}$/.test(shortOut.commit || '')],
      ['owner/repo#<commit> adopts exactly that commit', byCommit.exit === 0 && parse(byCommit).commit === pinned.commit],
      ['an ssh URL is parsed as a git source and the clone is attempted: it adopts, or fails as a git fetch error with nothing left adopted',
        (ssh.exit === 0 && /^[0-9a-f]{40}$/.test(parse(ssh).commit || '')) || (ssh.exit !== 0 && /git fetch failed/.test(ssh.stdout + ssh.stderr) && !existsSync(join(home, 'catalog', 'superpowers-lab')))]);
    snap.say('Network step ran against github.com/' + repo + ' (https proxy basic auth via http.proxyAuthMethod=basic). ssh result: ' + (ssh.exit === 0 ? 'cloned over ssh' : 'clone attempted and failed (no usable ssh credentials or route here), so a successful ssh clone is unverified') + '.');
  } else
    snap.say('Not covered here: a real https or ssh remote and the owner/repo shorthand; run with ALMUX_PROOF_NET=1 to add them.');
  snap.check('adopt succeeds and pins the plugin', added.exit === 0 && /"pinned"/.test(added.stdout));
  snap.check('the scan flags hooks/hooks.json', /hooks\/hooks\.json/.test(added.stdout));
  snap.check('plugins lists it', /"name": "helper"/.test(listed.stdout));
  snap.check('verify passes before tampering', /"ok": true/.test(ok.stdout));
  snap.check('verify fails after tampering', /"ok": false/.test(bad.stdout));
  snap.check('a second adopt is refused', dup.exit !== 0);
  snap.check('assigned to reviewer, not builder after remove', roles.reviewer.plugins.length === 1 && roles.builder.plugins.length === 0);
  snap.check('a role session cannot adopt', inRole.exit !== 0);
  snap.check('unadopt removes it', gone.exit === 0 && !existsSync(join(home, 'catalog', 'helper')));
  snap.check('a git URL is adopted at the remote head, with the URL as origin and the resolved commit pinned in the provenance',
    fromHead.exit === 0 && JSON.parse(fromHead.stdout).origin === url && JSON.parse(fromHead.stdout).commit === headCommit && headFile === 'version two' && !existsSync(join(home, 'catalog', 'remote-helper', '.git')));
  snap.check('the remote copy verifies against its pin', /"ok": true/.test(headVerify.stdout));
  snap.check('a #ref suffix adopts that tag and records ref and commit', fromTag.exit === 0 && JSON.parse(fromTag.stdout).ref === 'v1' && JSON.parse(fromTag.stdout).commit === firstCommit && tagFile === 'version one');
  for (const [name, ok] of netChecks) snap.check(name, ok);
  snap.check('an unknown ref and an option-shaped ref are refused and leave nothing adopted',
    badRef.exit !== 0 && badSyntax.exit !== 0 && /Invalid git ref/.test(badSyntax.stdout + badSyntax.stderr) && !existsSync(join(home, 'catalog', 'remote-helper')));
  return snap.write();
}

async function altBudgetProof() {
  const snap = new Snapshot('17', 'alt-budgets', 'ALT budgets: profiles.json alt.budget5h / alt.budget7d reach the launch environment');
  const up = await upstream();
  const home = makeHome('alt-budgets');
  const profilesJson = {
    work: { configDir: join(TMP, 'alt-work'), alt: { budget5h: 1000000, budget7d: 7000000 } },
    plain: { configDir: join(TMP, 'alt-plain') }
  };
  mkdirSync(profilesJson.work.configDir, { recursive: true });
  mkdirSync(profilesJson.plain.configDir, { recursive: true });
  writeFileSync(join(home, 'profiles.json'), JSON.stringify(profilesJson, null, 2));
  snap.cmd('cat ALMUX_HOME/profiles.json', JSON.stringify(profilesJson, null, 2));
  snap.say('ALMUX_ALT points at a stand-in alt (proof/standins/alt.mjs): it answers --version and, for hook claude, prints a note with fixed usage (5h 620000, 7d 2100000 tokens) and a percentage only when ALT_BUDGET_5H / ALT_BUDGET_7D are set, as the real ALT does. The real ostracn/alt binary is not used here.');
  const svc = await serve(home, up);
  const workdir = join(TMP, 'alt-project');
  mkdirSync(workdir, { recursive: true });
  const altExe = join(BINDIR, 'alt' + EXE);
  const start = async (args, extra = {}) => {
    const r = await launch(args, { ...svc.env, ALMUX_ALT: altExe, STANDIN_ALT_HOOK: '1', ...extra }, workdir);
    const session = sessionOf(r.stderr);
    snap.cmd('almux ' + args.join(' ') + (Object.keys(extra).length ? '   (env ' + Object.entries(extra).map(([k, v]) => k + '=' + v).join(' ') + ')' : ''), '[exit ' + r.status + ']');
    const seen = standin(session);
    const hook = seen.actions.find(a => a.alt_hook)?.alt_hook;
    snap.say('stand-in claude saw env ALT_BUDGET_5H=' + seen.env.ALT_BUDGET_5H + ' ALT_BUDGET_7D=' + seen.env.ALT_BUDGET_7D + '\nPostToolUse hook output: ' + (hook?.output ?? hook));
    return { seen, note: hook?.output ?? '' };
  };
  const withBudget = await start(['run', 'work', 'reviewer']);
  const without = await start(['run', 'plain', 'reviewer']);
  const explicit = await start(['run', 'work', 'reviewer'], { ALT_BUDGET_5H: '2000000' });
  profilesJson.work.alt.budget5h = 'lots';
  writeFileSync(join(home, 'profiles.json'), JSON.stringify(profilesJson, null, 2));
  const bad = await launch(['run', 'work', 'reviewer'], { ...svc.env, ALMUX_ALT: altExe }, workdir);
  snap.cmd('almux run work reviewer   (alt.budget5h = "lots")', '[exit ' + bad.status + '] ' + bad.stderr.trim());
  snap.check('the profile budgets arrive in the Claude launch environment', withBudget.seen.env.ALT_BUDGET_5H === '1000000' && withBudget.seen.env.ALT_BUDGET_7D === '7000000');
  snap.check('the ALT note run with that environment carries percentages (62% of 5h, 30% of 7d)', /5h 0\.6M \(62%\)/.test(withBudget.note) && /7d 2\.1M \(30%\)/.test(withBudget.note));
  snap.check('a profile without alt budgets sets none and the note has no percentages', without.seen.env.ALT_BUDGET_5H === null && without.seen.env.ALT_BUDGET_7D === null && !/%/.test(without.note) && /5h/.test(without.note));
  snap.check('a budget already in the environment wins over the profile', explicit.seen.env.ALT_BUDGET_5H === '2000000' && explicit.seen.env.ALT_BUDGET_7D === '7000000' && /\(31%\)/.test(explicit.note));
  snap.check('a budget that is not a token count stops the launch with a message', bad.status !== 0 && /Invalid alt\.budget5h/.test(bad.stderr));
  snap.say('Not proven: that Claude reads the note and changes how it works, or that the real ALT prints the same text. Only the environment and a stand-in hook run with it are shown.');
  return snap.write();
}

async function adminProof() {
  const snap = new Snapshot('13', 'mcp-admin', 'almux admin-mcp: owner-only MCP server');
  const home = join(TMP, 'admin');
  mkdirSync(home, { recursive: true });
  const env = baseEnv(home);
  const child = spawn(BIN, ['admin-mcp'], { env, stdio: ['pipe', 'pipe', 'pipe'] });
  const waiting = new Map();
  let buf = '';
  child.stdout.on('data', d => { buf += d; let i; while ((i = buf.indexOf('\n')) >= 0) { const m = JSON.parse(buf.slice(0, i)); buf = buf.slice(i + 1); waiting.get(m.id)?.(m); } });
  let n = 0;
  const call = (method, params) => new Promise(done => { const id = ++n; waiting.set(id, done); child.stdin.write(JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n'); });
  const show = (label, m) => snap.cmd(label, JSON.stringify(m.result ?? m.error, null, 2).split(home).join('<home>').split(home.replace(/\\/g, '\\\\')).join('<home>'));
  try {
    const list = await call('tools/list');
    snap.cmd('tools/list', list.result.tools.map(t => t.name).join('\n'));
    const made = await call('tools/call', { name: 'role_new', arguments: { role: 'reviewer', description: 'Reviews diffs' } });
    show('tools/call role_new reviewer', made);
    const roles = await call('tools/call', { name: 'role_list', arguments: {} });
    show('tools/call role_list', roles);
    const bad = await call('tools/call', { name: 'role_new', arguments: { role: 'Bad_Name' } });
    show('tools/call role_new Bad_Name', bad);
    snap.check('lists the admin tools', list.result.tools.length >= 8);
    snap.check('role_new creates the role', /Created/.test(made.result.content[0].text));
    snap.check('role_list shows it', roles.result.content[0].text === 'reviewer');
    snap.check('a bad name is an error result', bad.result.isError === true);
  } finally { child.kill(); }
  const inRole = almux({ ...env, ALMUX_ROLE: 'reviewer' }, ['admin-mcp']);
  snap.cmd('ALMUX_ROLE=reviewer almux admin-mcp', (inRole.stdout + inRole.stderr).split('\n').filter(l => /almux mailbox:/.test(l)).join('\n'));
  snap.check('a role session cannot start it', inRole.exit !== 0);
  const launch = readFileSync(join(dirname(fileURLToPath(import.meta.url)), '..', 'plugins', 'almux', 'mailbox.mjs'), 'utf8');
  snap.check('the launcher never registers it (no admin-mcp in a launch)', !/mcpServers[^\n]*admin/.test(launch));
  return snap.write();
}

async function setup() {
  const snap = new Snapshot('05', 'setup', 'almux setup show / get / set / unset');
  const home = join(TMP, 'setup');
  mkdirSync(home, { recursive: true });
  writeFileSync(join(home, 'config.toml'), '# my own note\nmode = "fallback"\ncustom_key = "kept"\n');
  const env = baseEnv(home);
  const run = (...args) => {
    const r = almux(env, ['setup', ...args]);
    snap.cmd('almux setup ' + args.join(' '), (r.stdout + r.stderr).trim() + (r.exit ? '\n[exit ' + r.exit + ']' : ''));
    return r;
  };
  run('show');
  run('get', 'mode');
  run('set', 'mode', 'headroom');
  run('set', 'cooldown_minutes', '5');
  run('set', 'keepalive.enabled', 'true');
  run('set', 'port', '9999');
  const loginDir = join(home, 'claude-work');
  run('set', 'login.work', loginDir);
  const mode = run('get', 'mode');
  const bad = run('set', 'mode', 'sideways');
  const badPort = run('set', 'port', '70000');
  run('show');
  const unset = run('unset', 'login.work');
  const missing = run('get', 'login.work');
  const text = readFileSync(join(home, 'config.toml'), 'utf8');
  snap.cmd('cat config.toml', text);
  snap.check('get mode returns the value just set', mode.stdout.trim() === 'headroom');
  snap.check('an invalid mode is refused with a non-zero exit', bad.exit !== 0);
  snap.check('an out-of-range port is refused', badPort.exit !== 0);
  snap.check('unset removes the login', unset.exit === 0 && missing.exit !== 0);
  snap.check('comments and unknown keys are kept', text.includes('# my own note') && text.includes('custom_key = "kept"'));
  snap.check('the file holds the new settings', /mode = "headroom"/.test(text) && /cooldown_minutes = 5/.test(text) && /port = 9999/.test(text) && /enabled = true/.test(text));
  return snap.write();
}

const standin = session => JSON.parse(readFileSync(join(STANDIN_OUT, session + '.json'), 'utf8'));
const sessionOf = stderr => /almux mailbox session ([0-9a-f-]{36})/.exec(stderr)?.[1];
const flagValue = (argv, flag) => argv[argv.indexOf(flag) + 1];

async function profiles() {
  const snap = new Snapshot('06', 'profile-launch', 'Profile and role launch: almux run with a stand-in claude (ALMUX_CLAUDE)');
  const up = await upstream();
  const home = makeHome('profiles');
  const extraPlugin = join(TMP, 'shared-plugin');
  mkdirSync(join(extraPlugin, '.claude-plugin'), { recursive: true });
  writeFileSync(join(extraPlugin, '.claude-plugin', 'plugin.json'), JSON.stringify({ name: 'shared-plugin' }));
  const configDir = join(TMP, 'claude-work');
  mkdirSync(configDir, { recursive: true });
  const profilesJson = {
    work: {
      configDir,
      defaults: { settings: { env: { PROFILE_DEFAULT: '1' } } },
      roles: {
        reviewer: { instructions: 'Report observed failures and the checks that establish them.', plugins: [extraPlugin], settings: { model: 'opus' } },
        builder: { instructions: 'Build the change.' },
        inspector: { plugins: [extraPlugin] }
      }
    }
  };
  writeFileSync(join(home, 'profiles.json'), JSON.stringify(profilesJson, null, 2));
  snap.cmd('cat ALMUX_HOME/profiles.json', JSON.stringify(profilesJson, null, 2));
  const svc = await serve(home, up);
  const workdir = join(TMP, 'project');
  mkdirSync(workdir, { recursive: true });
  const start = async (args, extra = {}) => {
    const r = await launch(args, { ...svc.env, ...extra }, workdir);
    const session = sessionOf(r.stderr);
    snap.cmd('almux ' + args.join(' '), '[exit ' + r.status + '] ' + r.stderr.trim());
    if (!session || !existsSync(join(STANDIN_OUT, session + '.json'))) return { exit: r.status, stderr: r.stderr };
    const seen = standin(session);
    snap.say('stand-in claude received:\n' + JSON.stringify(seen, null, 2));
    return { exit: r.status, session, seen };
  };
  const reviewer = await start(['run', 'work', 'reviewer', '--', 'Review the diff'], { STANDIN_REQUEST: '1' });
  const settings = JSON.parse(flagValue(reviewer.seen.argv, '--settings'));
  snap.check('reviewer: Claude starts with the profile configDir and almux as its base URL',
    reviewer.seen.env.CLAUDE_CONFIG_DIR === configDir && reviewer.seen.env.ANTHROPIC_BASE_URL === svc.url);
  snap.check('reviewer: role instructions go to --append-system-prompt', flagValue(reviewer.seen.argv, '--append-system-prompt') === profilesJson.work.roles.reviewer.instructions);
  snap.check('reviewer: profile defaults and role settings merge into --settings', settings.env?.PROFILE_DEFAULT === '1' && settings.model === 'opus');
  snap.check('reviewer: the shared plugin and the mailbox plugin are loaded', reviewer.seen.pluginNames.includes('shared-plugin') && reviewer.seen.pluginNames.includes('almux'));
  snap.check('reviewer: the prompt after -- reaches Claude', reviewer.seen.argv.at(-1) === 'Review the diff');
  snap.check('reviewer: a request with the session startup header goes through almux to the upstream',
    reviewer.seen.actions[0]?.status === 200 && up.seen.some(s => s.session === reviewer.session));
  const builder = await start(['run', 'work', 'builder']);
  snap.check('builder: excluded from the shared plugin', !builder.seen.pluginNames.includes('shared-plugin'));
  snap.check('builder: gets its own instructions', flagValue(builder.seen.argv, '--append-system-prompt') === 'Build the change.');
  // The Inspector is the owner's own role, not shipped in the repo: create it in this home with the role CLI.
  almux(baseEnv(home), ['role', 'new', 'inspector', '--description', 'Independent inspection']);
  writeFileSync(join(home, 'roles', 'inspector', 'startup.json'), JSON.stringify({ agent: 'role-inspector:inspector', settings: { permissions: { deny: ['Bash(git push:*)', 'Bash(git merge:*)'] } } }));
  const inspector = await start(['run', 'work', 'inspector']);
  const inspectorSettings = JSON.parse(flagValue(inspector.seen.argv, '--settings'));
  snap.check('inspector: the shipped role catalog adds its agent and its git push/merge denials',
    flagValue(inspector.seen.argv, '--agent') === 'role-inspector:inspector' && JSON.stringify(inspectorSettings.permissions?.deny ?? []).includes('git push'));
  const roleCopy = inspector.seen.argv[inspector.seen.argv.lastIndexOf('--plugin-dir') + 1];
  snap.check('inspector: the per-launch copy of the role catalog is removed after Claude exits', roleCopy.includes('almux-role-') && !existsSync(roleCopy));
  snap.check('inspector: role-inspector catalog plugin and the shared plugin are loaded', inspector.seen.pluginNames.includes('role-inspector') && inspector.seen.pluginNames.includes('shared-plugin'));

  profilesJson.work.roles.reviewer.instructions = 'CHANGED after the first launch.';
  writeFileSync(join(home, 'profiles.json'), JSON.stringify(profilesJson, null, 2));
  snap.say('profiles.json edited: reviewer instructions are now "CHANGED after the first launch."');
  const resumed = await start(['run', 'work', 'reviewer', '--resume', reviewer.session]);
  snap.check('resume keeps the policy pinned at first launch', resumed.seen && flagValue(resumed.seen.argv, '--append-system-prompt') === 'Report observed failures and the checks that establish them.' && flagValue(resumed.seen.argv, '--resume') === reviewer.session);
  const fresh = await start(['run', 'work', 'reviewer']);
  snap.check('a fresh session picks up the edited profile', flagValue(fresh.seen.argv, '--append-system-prompt') === 'CHANGED after the first launch.');
  const unknown = await start(['run', 'nosuch', 'reviewer']);
  snap.check('an unknown profile is refused', unknown.exit !== 0);
  const table = almux(svc.env, ['status']);
  snap.cmd('almux status', table.stdout.replaceAll(reviewer.session.slice(0, 8), '<session>'));
  snap.check('status shows the launch directory (project) for the launched session', table.stdout.includes('project'));
  return snap.write();
}

function mcpClient(env) {
  const child = spawn(BIN, ['mailbox', 'mcp'], { env, stdio: ['pipe', 'pipe', 'pipe'], windowsHide: true });
  children.push(child);
  const messages = [];
  let buffer = '';
  child.stdout.on('data', d => {
    buffer += d;
    let i;
    while ((i = buffer.indexOf('\n')) >= 0) { const line = buffer.slice(0, i); buffer = buffer.slice(i + 1); if (line.trim()) messages.push(JSON.parse(line)); }
  });
  let id = 0;
  const send = msg => child.stdin.write(JSON.stringify({ jsonrpc: '2.0', ...msg }) + '\n');
  const request = async (method, params) => {
    const want = ++id;
    send({ id: want, method, params });
    for (let i = 0; i < 100; i++) { const m = messages.find(x => x.id === want); if (m) return m; await sleep(50); }
    throw new Error('no MCP reply to ' + method);
  };
  return {
    messages, request,
    async start() { await request('initialize', { protocolVersion: '2025-06-18', capabilities: {}, clientInfo: { name: 'proof', version: '1' } }); send({ method: 'notifications/initialized' }); },
    notes: () => messages.filter(m => m.method === 'notifications/claude/channel'),
    async stop() { child.stdin.end(); await new Promise(done => { child.once('exit', done); setTimeout(() => { child.kill(); done(); }, 3000); }); }
  };
}

async function mailboxProof() {
  const snap = new Snapshot('07', 'mailbox', 'Mailbox: ask, inbox, reply from another pane, restart recovery, delivered once');
  const home = join(TMP, 'mailbox');
  const worker = '11111111-1111-4111-8111-111111111111';
  const ownerPane = '22222222-2222-4222-8222-222222222222';
  const env = baseEnv(home, { ALMUX_PROFILE: 'proof' });
  const as = (session, role, live) => ({ ...env, ALMUX_SESSION_ID: session, ALMUX_ROLE: role, ...(live ? { ALMUX_MAILBOX_LIVE: '1' } : {}) });
  const cli = (session, role, tool, input) => {
    const r = almux(as(session, role), ['mailbox', tool, ...(input ? [JSON.stringify(input)] : [])]);
    const who = session === worker ? 'worker' : 'owner pane';
    snap.cmd('[' + who + '] almux mailbox ' + tool + (input ? " '" + JSON.stringify(input) + "'" : ''), (r.stdout + r.stderr).trim() + (r.exit ? '\n[exit ' + r.exit + ']' : ''));
    return r;
  };
  const asked = JSON.parse(cli(worker, 'builder', 'post', { body: 'Which database should the migration target?' }).stdout);
  cli(worker, 'builder', 'post', { body: 'Migration script drafted.', kind: 'update' });
  const blocked = cli(ownerPane, 'owner', 'statusline');
  snap.check('the status line counts one blocked session', blocked.stdout.trim() === 'Inbox: 1 blocked');
  const inbox = JSON.parse(cli(ownerPane, 'owner', 'inbox').stdout);
  snap.check('the owner pane sees the question and the update', inbox.some(i => i.id === asked.id && i.kind === 'question') && inbox.some(i => i.kind === 'update'));

  snap.say('\n## worker MCP server (live channel) waiting for the answer');
  let mcp = mcpClient(as(worker, 'builder', true));
  await mcp.start();
  await sleep(1500);
  snap.say('channel notifications before the answer: ' + mcp.notes().length);
  const noneYet = mcp.notes().length === 0;
  cli(ownerPane, 'owner', 'reply', { id: asked.id, answer: 'Postgres 16.' });
  for (let i = 0; i < 60 && !mcp.notes().length; i++) await sleep(100);
  snap.say('channel notification after the reply: ' + JSON.stringify(mcp.notes()));
  snap.check('the waiting worker is woken once with the answer id', noneYet && mcp.notes().length === 1 && mcp.notes()[0].params.meta.ids === String(asked.id));
  await mcp.stop();
  snap.say('worker MCP server stopped before it read the answer (restart while waiting)');

  mcp = mcpClient(as(worker, 'builder', true));
  await mcp.start();
  for (let i = 0; i < 40 && !mcp.notes().length; i++) await sleep(100);
  snap.say('after restart, channel notifications: ' + JSON.stringify(mcp.notes()));
  snap.check('after a restart the unacknowledged answer is announced again', mcp.notes().length === 1);
  const pending = await mcp.request('tools/call', { name: 'pending', arguments: {} });
  snap.cmd('[worker MCP] tools/call pending', pending.result.content[0].text);
  snap.check('pending returns the answer', pending.result.content[0].text.includes('Postgres 16.'));
  const ack = await mcp.request('tools/call', { name: 'ack', arguments: { id: asked.id } });
  snap.cmd('[worker MCP] tools/call ack {"id":' + asked.id + '}', ack.result.content[0].text);
  await mcp.stop();

  mcp = mcpClient(as(worker, 'builder', true));
  await mcp.start();
  await sleep(2000);
  snap.say('after a second restart (answer acknowledged), channel notifications: ' + mcp.notes().length);
  snap.check('an acknowledged answer is not delivered again', mcp.notes().length === 0);
  await mcp.stop();
  const after = cli(worker, 'builder', 'pending');
  snap.check('pending is empty after the acknowledgement', JSON.parse(after.stdout).length === 0);
  const same = cli(ownerPane, 'owner', 'reply', { id: asked.id, answer: 'Postgres 16.' });
  snap.check('repeating the identical reply is accepted (idempotent)', same.exit === 0);
  const conflict = cli(ownerPane, 'owner', 'reply', { id: asked.id, answer: 'MySQL.' });
  snap.check('a conflicting reply is refused', conflict.exit !== 0 && conflict.stderr.includes('already answered'));
  const final = cli(ownerPane, 'owner', 'statusline');
  snap.check('no session is blocked any more', final.stdout.trim() === 'Inbox: 0 blocked');
  return snap.write();
}

async function panes() {
  const snap = new Snapshot('08', 'panes', 'Pane delegation and worker reconcile (stand-in psmux and claude)');
  const up = await upstream();
  const home = makeHome('panes');
  const svc = await serve(home, up, { ALMUX_PROFILE: 'proof' });
  const workdir = join(TMP, 'pane-project');
  mkdirSync(workdir, { recursive: true });
  snap.say('The stand-in psmux records pane markers, starts the first split pane\'s command and closes the second one at once.');
  const r = await launch(['mailbox', 'run', '--orchestrator'], { ...svc.env, PSMUX_PANE: '%1', STANDIN_PLAN: 'orchestrator' }, workdir);
  const session = sessionOf(r.stderr);
  snap.cmd('PSMUX_PANE=%1 almux mailbox run --orchestrator', '[exit ' + r.status + '] ' + r.stderr.trim());
  const seen = standin(session);
  const strip = rows => rows.map(w => ({ ...w, report: w.report && { ...w.report, commit: w.report.commit && '<sha>' } }));
  for (const action of seen.actions) {
    if (action.workers_before_grace) action.workers_before_grace = strip(action.workers_before_grace);
    if (action.workers_after_grace) action.workers_after_grace = strip(action.workers_after_grace);
    snap.say(JSON.stringify(action, null, 2));
  }
  const muxLog = readFileSync(join(home, 'mux-state.json.log'), 'utf8').trim().split('\n').map(l => JSON.parse(l));
  snap.say('stand-in psmux calls:\n' + muxLog.map(a => 'psmux ' + a.join(' ')).join('\n'));
  const parse = result => { try { return JSON.parse(result.text); } catch { return {}; } };
  const opened = parse(seen.actions[0].result);
  const repeat = parse(seen.actions[2].result);
  snap.check('open_pane (MCP tool) splits the orchestrator pane and records the child', !seen.actions[0].result.isError && /^%\d+$/.test(opened.pane));
  snap.check('repeating a task with the same prompt returns the recorded child', repeat.child === opened.child);
  snap.check('reusing a task name with a different prompt is refused', seen.actions[3].result.isError);
  const before = seen.actions.find(a => a.workers_before_grace).workers_before_grace;
  const after = seen.actions.find(a => a.workers_after_grace).workers_after_grace;
  const done = before.find(w => w.task === 'finish-me');
  snap.check('the child pane ran Claude and its finish_worker report reached the parent', done?.state === 'completed' && done.report?.summary === 'Report written');
  snap.check('inside the 30 s launch grace the closed pane is still listed as opened', before.find(w => w.task === 'vanish')?.state === 'opened');
  snap.check('after the grace, reconcile marks the closed pane disappeared', after.find(w => w.task === 'vanish')?.state === 'disappeared');
  snap.check('the finished child keeps its completed report', after.find(w => w.task === 'finish-me')?.state === 'completed');
  const inbox = almux({ ...svc.env, ALMUX_SESSION_ID: session }, ['mailbox', 'inbox']);
  const updates = JSON.parse(inbox.stdout).filter(i => i.recipient === session).map(i => ({ ...i, body: JSON.parse(i.body) }));
  for (const u of updates) if (u.body.commit) u.body.commit = '<sha>';
  snap.cmd('almux mailbox inbox (as the orchestrator)', updates.map(u => ({ kind: u.kind, feature: u.feature, body: u.body })));
  snap.check('the parent mailbox holds one update per finished or vanished child', updates.length === 2);
  return snap.write();
}

async function paneLimitsProof() {
  const snap = new Snapshot('15', 'pane-limits', 'Pane limits and cache-aware stagger through the mailbox open_pane tool (stand-in psmux and claude)');
  const up = await upstream();
  const home = makeHome('pane-limits');
  const profilesJson = { proof: { panes: { max_concurrent: 2, max_depth: 1, stagger_seconds: 20 }, roles: { orchestrator: { children: ['builder'] } } } };
  writeFileSync(join(home, 'profiles.json'), JSON.stringify(profilesJson, null, 2));
  snap.cmd('cat profiles.json', profilesJson);
  const svc = await serve(home, up, { ALMUX_PROFILE: 'proof', PROOF_MUX_LAUNCH_ALL: '1' });
  const workdir = join(TMP, 'pane-limits-project');
  mkdirSync(workdir, { recursive: true });
  snap.say('Each child stand-in waits until the orchestrator stand-in has made all its open_pane calls, then 1 s more, sends one request through almux (the stand-in upstream answers with cache_read 100) and finishes.');
  const r = await launch(['mailbox', 'run', '--orchestrator'], { ...svc.env, PSMUX_PANE: '%1', STANDIN_PLAN: 'limits' }, workdir);
  const lead = sessionOf(r.stderr);
  snap.cmd('PSMUX_PANE=%1 almux mailbox run --orchestrator (opens first, second, third and review)', '[exit ' + r.status + '] ' + r.stderr.trim());
  const actions = standin(lead).actions.filter(a => a.open_pane);
  for (const a of actions) snap.say('open_pane ' + a.open_pane + ': ' + (a.result.isError ? 'ERROR ' + a.result.text : 'state ' + JSON.parse(a.result.text).state));
  const builders = actions.slice(0, 3);
  const refused = builders.filter(a => a.result.isError);
  snap.check('two of the three builder panes are allowed', builders.filter(a => !a.result.isError).length === 2);
  snap.check('the third is refused by panes.max_concurrent', refused.length === 1 && refused[0].result.text.includes('panes.max_concurrent=2'));
  snap.check('open_pane review (reviewer) is refused by roles.orchestrator.children', actions[3].result.isError && actions[3].result.text.includes('roles.orchestrator.children'));
  const d = await launch(['mailbox', 'run', '--orchestrator'], { ...svc.env, PSMUX_PANE: '%40', STANDIN_PLAN: 'limits-depth', ALMUX_PARENT_SESSION: lead }, workdir);
  const childLead = sessionOf(d.stderr);
  snap.cmd('PSMUX_PANE=%40 ALMUX_PARENT_SESSION=<lead> almux mailbox run --orchestrator (a child orchestrator at depth 1 opens grandchild)', '[exit ' + d.status + '] ' + d.stderr.trim().replaceAll(lead, '<lead>'));
  const deep = standin(childLead).actions.find(a => a.open_pane);
  snap.say('open_pane ' + deep.open_pane + ': ERROR ' + deep.result.text);
  snap.check('open_pane from depth 1 is refused by panes.max_depth', deep.result.isError && deep.result.text.includes('panes.max_depth=1'));
  const db = new DatabaseSync(join(home, 'almux.db'));
  const events = db.prepare('SELECT task,kind,detail FROM pane_limit_events ORDER BY id').all();
  const tasks = db.prepare('SELECT task,state FROM pane_tasks ORDER BY rowid').all();
  db.close();
  snap.cmd('SELECT task,kind,detail FROM pane_limit_events', events.map(e => ({ ...e, detail: e.kind === 'staggered' ? { ...JSON.parse(e.detail), waited_ms: JSON.parse(e.detail).waited_ms >= 1000 ? '>= 1000' : '< 1000' } : e.detail })));
  snap.cmd('SELECT task,state FROM pane_tasks', tasks);
  const refusedTask = refused[0]?.open_pane.split(' ')[0];
  snap.check('every refusal is recorded', [refusedTask, 'review', 'grandchild'].every(t => events.some(e => e.task === t && e.kind === 'refused')));
  snap.check('nothing was spawned for a refused call', tasks.length === 2 && !tasks.some(t => t.task === refusedTask));
  const stagger = events.find(e => e.kind === 'staggered');
  const waited = stagger && JSON.parse(stagger.detail);
  snap.check('the second launch waited for the first pane\'s cache usage (at least 1 s)', waited?.reason === 'cache' && waited.after === tasks[0].task && stagger.task === tasks[1].task && waited.waited_ms >= 1000);
  await paneTreeProof(snap);
  return snap.write();
}

async function paneTreeProof(snap) {
  const up = await upstream();
  const home = makeHome('pane-tree');
  const profilesJson = { proof: { panes: { max_concurrent: 2, max_depth: 2, stagger_seconds: 0 }, roles: { orchestrator: { children: ['builder'] } } } };
  writeFileSync(join(home, 'profiles.json'), JSON.stringify(profilesJson, null, 2));
  snap.say('\nPane tree: max_concurrent counts every pane under the root session, not per orchestrator');
  snap.cmd('cat profiles.json (second home)', profilesJson);
  const svc = await serve(home, up, { ALMUX_PROFILE: 'proof', PROOF_MUX_LAUNCH_ALL: '1' });
  const workdir = join(TMP, 'pane-tree-project');
  mkdirSync(workdir, { recursive: true });
  rmSync(join(STANDIN_OUT, 'go'), { force: true });
  const r = await launch(['mailbox', 'run', '--orchestrator'], { ...svc.env, PSMUX_PANE: '%1', STANDIN_PLAN: 'tree-lead' }, workdir);
  const lead = sessionOf(r.stderr);
  const a = standin(lead).actions.find(x => x.open_pane);
  snap.say('root orchestrator open_pane ' + a.open_pane + ': state ' + JSON.parse(a.result.text).state);
  const m = await launch(['mailbox', 'run', '--orchestrator'], { ...svc.env, PSMUX_PANE: '%40', STANDIN_PLAN: 'tree-child', ALMUX_PARENT_SESSION: lead }, workdir);
  const mid = sessionOf(m.stderr);
  const acts = standin(mid).actions.filter(x => x.open_pane);
  for (const x of acts) snap.say('child orchestrator open_pane ' + x.open_pane + ': ' + (x.result.isError ? 'ERROR ' + x.result.text : 'state ' + JSON.parse(x.result.text).state));
  const status = statusJson(svc.env);
  const human = almux(svc.env, ['status']);
  snap.cmd('almux status --json (panes section, both panes still active)', status.panes.map(p => ({ ...p, trees: p.trees.map(t => ({ ...t, root: t.root === lead ? '<lead>' : t.root })) })));
  snap.cmd('almux status (pane lines)', human.stdout.split('\n').filter(l => l.startsWith('panes')).join('\n').replace(lead.slice(0, 8), '<lead>'));
  writeFileSync(join(STANDIN_OUT, 'go'), '');
  const db = new DatabaseSync(join(home, 'almux.db'));
  for (let i = 0; i < 300 && db.prepare("SELECT COUNT(*) n FROM pane_tasks WHERE state NOT IN ('completed','exited','failed')").get().n > 0; i++) await sleep(100);
  db.close();
  svc.child.kill();
  const refused = acts[1];
  snap.check('the root pane and the child orchestrator\'s first pane are both allowed', !a.result.isError && !acts[0].result.isError);
  snap.check('the child orchestrator is refused its second pane: the whole tree already has 2 (it has opened only 1)', refused.result.isError && refused.result.text.includes('panes.max_concurrent=2') && refused.result.text.includes('session tree'));
  const p = status.panes.find(x => x.profile === 'proof');
  snap.check('status shows the effective limits', p.limits.max_concurrent === 2 && p.limits.max_depth === 2 && p.limits.stagger_seconds === 0);
  snap.check('status shows 2 active panes in one tree rooted at the lead', p.active === 2 && p.trees.length === 1 && p.trees[0].root === lead && p.trees[0].active === 2);
  snap.check('the human status prints the limits and the count', /panes \(proof\): 2 active.*max_concurrent 2, max_depth 2, stagger 0s/.test(human.stdout));
}

const fakeAlmncCalls = log => readdirSync(dirname(log)).filter(f => f.startsWith(basename(log) + '.'))
  .flatMap(f => readFileSync(join(dirname(log), f), 'utf8').trim().split('\n').filter(Boolean).map(l => JSON.parse(l)));

async function compaction() {
  const snap = new Snapshot('09', 'compaction-hints', 'Compaction hints sent to a fake almnc worker (crates/proxy/tests/fake_almnc.py)');
  const up = await upstream();
  const home = makeHome('compaction', { extra: '[compaction]\nenabled = true\n' });
  const log = join(TMP, 'fake-almnc.log');
  const svc = await serve(home, up, { ALMUX_ALMNC: join(BINDIR, 'almnc' + EXE), FAKE_ALMNC_LOG: log });
  const headers = { 'x-claude-code-session-id': 'compact-1' };
  const first = { ...message('hello', { tools: true }), system: [{ type: 'text', text: 'system prompt', cache_control: { type: 'ephemeral' } }] };
  let r = await post(svc, '/v1/messages', first, headers);
  snap.cmd('POST /v1/messages session=compact-1 "hello"', 'HTTP ' + r.status);
  snap.say('upstream first user content: ' + JSON.stringify(up.seen.at(-1).body.messages[0].content));
  snap.check('the fake worker rewrote the body before it went upstream', up.seen.at(-1).body.messages[0].content === '[stub]hello');
  const second = { ...first, messages: [...first.messages, { role: 'assistant', content: 'hi' }, { role: 'user', content: 'LIMIT_A next' }] };
  r = await post(svc, '/v1/messages', second, headers);
  snap.cmd('POST /v1/messages session=compact-1 "LIMIT_A next" (a answers 429, retried on b)', 'HTTP ' + r.status);
  const mark = up.seen.length;
  r = await post(svc, '/v1/messages', message('REFUSE this', { tools: true }), headers);
  snap.cmd('POST /v1/messages session=compact-1 "REFUSE this"', 'HTTP ' + r.status + '\n' + r.text);
  snap.check('a refusal from the worker is returned and nothing goes upstream', r.status === 400 && up.seen.length === mark);
  const calls = fakeAlmncCalls(log);
  const shown = calls.map(c => { const { body, id, ...rest } = c; return { ...rest, ...(rest.request_id ? { request_id: '<id>' } : {}), ...(body ? { body: '<' + body.length + ' bytes>' } : {}) }; });
  snap.say('calls the fake almnc worker received (bodies elided):\n' + shown.map(c => JSON.stringify(c)).join('\n'));
  const rewrites = calls.filter(c => c.call === 'rewrite');
  const observes = calls.filter(c => c.call === 'observe');
  snap.check('hello is the first call', calls[0]?.call === 'hello');
  snap.check('first rewrite has no context hint yet', rewrites[0] && rewrites[0].context_tokens === undefined);
  snap.check('second request sends the context size of the first call (10 + 100 + 20 = 130) and cold=false', rewrites[1]?.context_tokens === 130 && rewrites[1]?.cold === false);
  snap.check('the retry after the 429 asks for recompaction with cold=true', rewrites[2]?.recompact === true && rewrites[2]?.cold === true);
  snap.check('the worker observes each upstream reply, including the 429', observes.some(o => o.status === 429) && observes.some(o => o.status === 200));
  const report = statusJson(svc.env);
  snap.cmd('almux status --json (compaction section)', { enabled: report.compaction.enabled, degraded: report.compaction.degraded,
    recent: report.compaction.recent.map(c => ({ attempt: c.attempt, context_tokens: c.context_tokens, cold: c.cold, recompact: c.recompact, outcome: c.outcome })) });
  snap.check('status lists rewritten and refused outcomes', report.compaction.recent.some(c => c.outcome === 'rewritten') && report.compaction.recent.some(c => c.outcome === 'refused'));
  return snap.write();
}

async function learning() {
  const snap = new Snapshot('10', 'learning', 'Role learning: scoped lesson, proposal from a role session, owner learn commands, guards');
  const home = join(TMP, 'learning');
  const session = '33333333-3333-4333-8333-333333333333';
  const env = baseEnv(home, { ALMUX_PROFILE: 'proof', ALMUX_SESSION_ID: session });
  const show = (label, r) => snap.cmd(label, (r.stdout + r.stderr).trim() + (r.exit ? '\n[exit ' + r.exit + ']' : ''));
  const cli = (role, tool, input, extra = {}) => {
    const r = almux({ ...env, ALMUX_ROLE: role, ...extra }, ['mailbox', tool, ...(input ? [JSON.stringify(input)] : [])]);
    show('[' + (role || 'owner') + '] almux mailbox ' + tool + (input ? " '" + JSON.stringify(input) + "'" : ''), r);
    return r;
  };
  const learn = (words, role = '') => {
    const r = almux({ ...env, ALMUX_ROLE: role, ALMUX_SESSION_ID: '' }, ['learn', ...words]);
    show('[' + (role || 'owner') + '] almux learn ' + words.join(' '), r);
    return r;
  };
  const workdir = join(TMP, 'learning-project');
  mkdirSync(workdir, { recursive: true });
  const roleSession = async (plan, extra = {}) => {
    const r = await launch(['mailbox', 'run', '--role', 'reviewer'], { ...baseEnv(home, { ALMUX_PROFILE: 'proof' }), STANDIN_PLAN: plan, ...extra }, workdir);
    const id = sessionOf(r.stderr);
    snap.cmd('[owner terminal] STANDIN_PLAN=' + plan + ' almux mailbox run --role reviewer', '[exit ' + r.status + '] ' + r.stderr.trim());
    const seen = standin(id);
    snap.say('stand-in claude received argv --settings and plugins, and its tool calls:\n' + JSON.stringify({ settings: JSON.parse(flagValue(seen.argv, '--settings')), pluginNames: seen.pluginNames, actions: seen.actions }, null, 2));
    return seen;
  };
  cli('reviewer', 'catalog_feedback', { lesson: 'Run the suite before approving.', evidence: 'Review of PR 7 missed a failing test.' });
  const reviewer = JSON.parse(cli('reviewer', 'catalog_inspect').stdout);
  const builder = JSON.parse(cli('builder', 'catalog_inspect').stdout);
  snap.check('the lesson is visible to the reviewer role', reviewer.lessons.some(l => l.lesson === 'Run the suite before approving.'));
  snap.check('the lesson is scoped: the builder role does not see it', builder.lessons.length === 0);
  const skill = '---\nname: checklist\ndescription: Review checklist\n---\nRun the suite.\n';
  const revise = { base: 0, reason: 'Add a review checklist', evidence: 'lesson 1', changes: [{ path: 'skills/checklist/SKILL.md', content: skill }] };
  const proposing = await roleSession('learn', { STANDIN_REVISE: JSON.stringify(revise) });
  const tools = proposing.actions[0].tools;
  const proposed = JSON.parse(proposing.actions[1].catalog_revise.text);
  snap.check('the role proposes through its catalog_revise MCP tool; the revision is validated and pending', proposed.state === 'pending');
  snap.check('the role session has no approve, reject or learn tool', !tools.some(n => /approve|reject|learn/.test(n)) && tools.includes('catalog_revise'));
  const deny = JSON.parse(flagValue(proposing.argv, '--settings')).permissions?.deny ?? [];
  const owner = ['learn', 'adopt', 'unadopt', 'assign', 'role new', 'admin-mcp'];
  snap.check('the launched role session is given deny rules for every owner command, through any almux path or mailbox.mjs',
    owner.every(c => ['Bash', 'PowerShell'].every(t =>
      ['*mailbox.mjs ', '*mailbox.mjs" ', "*mailbox.mjs' ", 'cargo run *almux* -- ', 'cargo run *almux* -- mailbox ']
        .every(p => deny.includes(t + '(' + p + c + ' *)') && deny.includes(t + '(' + p + c + ')')) &&
      ['almux', 'almux.exe', '*/almux', '*/almux.exe', '*\\almux', '*\\almux.exe', '*almux"', '*almux.exe"', "*almux'", "*almux.exe'"]
        .every(l =>
        deny.includes(t + '(' + l + ' ' + c + ' *)') && deny.includes(t + '(' + l + ' mailbox ' + c + ' *)') &&
        deny.includes(t + '(' + l + ' ' + c + ')') && deny.includes(t + '(' + l + ' mailbox ' + c + ')')))));
  snap.check('the launched session carries ALMUX_SESSION=launched', proposing.env?.ALMUX_SESSION === 'launched');
  const stale = cli('reviewer', 'catalog_revise', { base: 5, reason: 'x', evidence: 'y', changes: [{ path: 'a.md', content: 'a' }] });
  snap.check('a revision against a stale base is refused', stale.exit !== 0);
  const ownerInbox = JSON.parse(cli('', 'inbox', undefined, { ALMUX_ROLE: '' }).stdout);
  snap.check('the owner inbox gets the approval question naming almux learn approve', ownerInbox.some(i => i.body.includes('almux learn approve ' + proposed.proposal)));
  const id = String(proposed.proposal);
  const refusals = [['list'], ['show', id], ['approve', id], ['reject', id], ['rollback', 'reviewer', '0']].map(w => learn(w, 'reviewer'));
  snap.check('with ALMUX_ROLE set, every almux learn command is refused', refusals.every(r => r.exit !== 0 && r.stderr.includes('Only the owner')));
  snap.check('nothing is active until the owner approves', JSON.parse(cli('reviewer', 'catalog_history').stdout).length === 0);
  const listed = JSON.parse(learn(['list']).stdout);
  snap.check('almux learn list shows the pending proposal', listed.length === 1 && listed[0].id === proposed.proposal && listed[0].role === 'reviewer');
  const shown = JSON.parse(learn(['show', id]).stdout);
  snap.check('almux learn show prints the proposed files', shown.files['skills/checklist/SKILL.md'] === skill);
  const approved = JSON.parse(learn(['approve', id]).stdout || '{}');
  snap.check('almux learn approve makes revision 1 active', approved.state === 'approved' && approved.revision === 1);
  snap.check('approving the same proposal again is refused', learn(['approve', id]).exit !== 0);
  const after = await roleSession('inspect');
  const pinned = JSON.parse(after.actions[0].catalog_inspect.text);
  snap.check('a new role session launch pins revision 1 and loads the role plugin with the new skill',
    pinned.pinned === 1 && after.pluginNames.includes('role-reviewer') && JSON.parse(after.actions[1].checklist.text).content === skill);
  const rolled = JSON.parse(learn(['rollback', 'reviewer', '0']).stdout || '{}');
  snap.check('almux learn rollback restores revision 0 as a new revision 2', rolled.state === 'approved' && rolled.revision === 2);
  const notEarlier = learn(['rollback', 'reviewer', '2']);
  snap.check('a rollback to the active or a later revision is refused', notEarlier.exit !== 0 && notEarlier.stderr.includes('Choose an earlier revision'));
  const marked = almux({ ...env, ALMUX_ROLE: '', ALMUX_SESSION: 'launched' }, ['learn', 'list']);
  snap.check('a launched session without a role is refused too', marked.exit !== 0 && marked.stderr.includes('Only the owner'));
  const cleared = almux({ ...env, ALMUX_ROLE: '', ALMUX_SESSION: '' }, ['learn', 'list']);
  snap.check('a session that cleared ALMUX_SESSION but kept its session id is refused too', cleared.exit !== 0 && cleared.stderr.includes('Only the owner'));
  const back = await roleSession('inspect');
  const backInspect = JSON.parse(back.actions[0].catalog_inspect.text);
  snap.check('a new role session pins revision 2, where the skill is gone again',
    backInspect.pinned === 2 && !backInspect.files.includes('skills/checklist/SKILL.md') && back.actions[1].checklist.isError);
  snap.check('the rollback is recorded in history, preserving revision 1', JSON.parse(cli('reviewer', 'catalog_history').stdout).map(h => h.revision).join() === '2,1');
  snap.say('NOT A SECURITY BOUNDARY: the refusal and the deny rules stop a role calling these commands through its tools; a model that deliberately works around permissions as the same account is not stopped.');
  return snap.write();
}

async function memoryIdentity() {
  const snap = new Snapshot('14', 'memory-identity', 'Memory identity: lead, child pane and a separately launched pane reach almnc and almux status --json');
  const up = await upstream();
  const home = makeHome('identity', { extra: '[compaction]\nenabled = true\n' });
  const log = join(TMP, 'fake-almnc-identity.log');
  const svc = await serve(home, up, { ALMUX_PROFILE: 'proof', ALMUX_ALMNC: join(BINDIR, 'almnc' + EXE), FAKE_ALMNC_LOG: log, STANDIN_REQUEST: '1' });
  const workdir = join(TMP, 'identity-project');
  mkdirSync(workdir, { recursive: true });
  const base = { ...svc.env, ANTHROPIC_BASE_URL: svc.url };
  const a = await launch(['mailbox', 'run', '--orchestrator'], { ...base, PSMUX_PANE: '%1', STANDIN_PLAN: 'identity', ALMUX_FEATURE: 'feature-a', ALMUX_ATTEMPT: '2' }, workdir);
  const leadA = sessionOf(a.stderr);
  snap.cmd('PSMUX_PANE=%1 ALMUX_FEATURE=feature-a ALMUX_ATTEMPT=2 almux mailbox run --orchestrator (opens pane "build")', '[exit ' + a.status + '] ' + a.stderr.trim());
  const b = await launch(['mailbox', 'run', '--orchestrator'], { ...base, ALMUX_FEATURE: 'feature-b' }, workdir);
  const leadB = sessionOf(b.stderr);
  snap.cmd('ALMUX_FEATURE=feature-b almux mailbox run --orchestrator', '[exit ' + b.status + '] ' + b.stderr.trim());
  const i = await launch(['mailbox', 'run', '--role', 'inspector'], { ...base, ALMUX_LEAD_SESSION: leadA }, workdir);
  const insp = sessionOf(i.stderr);
  snap.cmd('ALMUX_LEAD_SESSION=<lead A> almux mailbox run --role inspector (separate top-level pane)', '[exit ' + i.status + '] ' + i.stderr.trim());
  const opened = standin(leadA).actions.find(x => x.open_pane);
  snap.say('open_pane result: ' + opened.result.text);
  const child = JSON.parse(opened.result.text).child;
  const calls = fakeAlmncCalls(log).filter(c => c.call === 'rewrite');
  const sent = Object.fromEntries(calls.map(c => [c.headers['x-claude-code-session-id'], c.identity]));
  const names = { [leadA]: '<lead A>', [leadB]: '<lead B>', [insp]: '<inspector>', [child]: '<child>' };
  const tidy = id => id && JSON.parse(JSON.stringify(id, (k, v) => typeof v === 'string' ? (names[v] || (['project', 'config_home'].includes(k) ? '<' + k + '>' : v)) : v));
  snap.say('identity in each rewrite the fake almnc worker received:');
  for (const s of [leadA, child, insp, leadB]) snap.say(names[s] + ' ' + JSON.stringify(tidy(sent[s])));
  snap.check('lead A sends role, its own session as lead, feature-a and attempt 2', sent[leadA]?.role === 'orchestrator' && sent[leadA]?.lead === leadA && sent[leadA]?.feature === 'feature-a' && sent[leadA]?.attempt === 2);
  snap.check('the child pane carries lead A, its parent, feature-a and attempt 2', sent[child]?.role === 'builder' && sent[child]?.parent === leadA && sent[child]?.lead === leadA && sent[child]?.feature === 'feature-a' && sent[child]?.attempt === 2);
  snap.check('the separately launched inspector links to lead A and attempt 2', sent[insp]?.role === 'inspector' && sent[insp]?.lead === leadA && sent[insp]?.feature === 'feature-a' && sent[insp]?.attempt === 2);
  snap.check('lead B scopes independently (feature-b, its own lead, attempt 1)', sent[leadB]?.lead === leadB && sent[leadB]?.feature === 'feature-b' && sent[leadB]?.attempt === 1);
  const report = statusJson(svc.env);
  const rows = report.sessions.filter(s => names[s.id]).map(s => ({ session: names[s.id], identity: tidy(s.identity) }));
  snap.cmd('almux status --json (sessions[].identity)', rows);
  snap.check('almux status --json shows each session identity', [leadA, child, insp, leadB].every(s => JSON.stringify(report.sessions.find(r => r.id === s)?.identity) === JSON.stringify(sent[s])));
  return snap.write();
}


const LIVE_ALMNC = process.env.ALMUX_PROOF_ALMNC;
const LIVE_ALT = process.env.ALMUX_PROOF_ALT;

function skip(nn, name, title, why) {
  writeFileSync(join(SNAPSHOTS, nn + '-' + name + '.txt'), title + '\n' + '='.repeat(title.length) + '\n\nSKIPPED: ' + why + '\n\nRESULT: SKIP\n');
  return 'SKIP';
}

async function sink() {
  const seen = [];
  const server = createServer((req, res) => { seen.push(req.method + ' ' + req.url); req.resume(); res.writeHead(500); res.end(); });
  await new Promise(done => server.listen(0, '127.0.0.1', done));
  children.push({ kill: () => server.close() });
  return { url: 'http://127.0.0.1:' + server.address().port, seen };
}

const fileText = (i, n) => Array.from({ length: Math.ceil(n / 50) + 1 }, (_, k) => 'fn step_' + i + '_' + k + '() -> u64 { ' + (k * 7919 + i) + ' }\n').join('').slice(0, n);

function liveConvo(rounds, { size = 12000, last } = {}) {
  const messages = [{ role: 'user', content: 'Refactor the parser in src/ and keep the tests green' }];
  for (let i = 1; i <= rounds; i++) {
    messages.push({ role: 'assistant', content: [{ type: 'text', text: 'Reading file ' + i }, { type: 'tool_use', id: 'toolu_live_' + i, name: 'Read', input: { file_path: 'src/file' + i + '.rs' } }] });
    messages.push({ role: 'user', content: [{ type: 'tool_result', tool_use_id: 'toolu_live_' + i, content: fileText(i, size) }] });
  }
  if (last) messages.at(-1).content.push({ type: 'text', text: last });
  return { model: 'claude-proof', max_tokens: 64, stream: true,
    system: [{ type: 'text', text: 'You are Claude Code.', cache_control: { type: 'ephemeral' } }],
    tools: [{ name: 'Read', description: 'read a file', input_schema: { type: 'object' } }], messages };
}

const stubbed = body => (body.messages || []).flatMap(m => Array.isArray(m.content) ? m.content : [])
  .filter(b => b.type === 'tool_result' && typeof b.content === 'string' && b.content.startsWith('[Almnc removed')).map(b => b.tool_use_id.replace('toolu_live_', '#'));

async function liveCompaction() {
  const title = 'Live compaction: almux with the real almnc worker (ALMUX_PROOF_ALMNC), sizes measured at the fake upstream';
  if (!LIVE_ALMNC) return skip('18', 'live-compaction', title, 'ALMUX_PROOF_ALMNC is not set. Set it to a real almnc executable (with worker capabilities rewrite, observe, hints) to run this proof.');
  const snap = new Snapshot('18', 'live-compaction', title);
  const hello = spawnSync(LIVE_ALMNC, ['worker'], { input: JSON.stringify({ id: 1, call: 'hello', host_version: 'proof' }) + '\n', encoding: 'utf8', env: { ...process.env, ALMNC_HOME: join(TMP, 'live-hello') }, timeout: 60000 });
  snap.cmd('echo {"call":"hello"} | almnc worker', hello.stdout.trim());
  const caps = JSON.parse(hello.stdout.trim().split('\n')[0] || '{}').capabilities || [];
  snap.check('the real almnc worker offers rewrite, observe and hints', ['rewrite', 'observe', 'hints'].every(c => caps.includes(c)));
  const up = await upstream();
  const almncUp = await sink();
  const home = makeHome('live-compaction', { extra: '[compaction]\nenabled = true\n' });
  const almncHome = join(TMP, 'live-almnc-home');
  const svc = await serve(home, up, { ALMUX_ALMNC: LIVE_ALMNC, ALMNC_HOME: almncHome, ALMNC_UPSTREAM: almncUp.url });
  snap.say('almux serve runs with [compaction] enabled = true, ALMUX_ALMNC = the real almnc, ALMNC_HOME = a fresh folder and ALMNC_UPSTREAM = a sink that records anything almnc sends on its own.');
  snap.say('Each request is a Claude Code style conversation: a Read tool, N rounds of tool_use + a 12000 character tool_result, system prompt with cache_control (5 minute cache).');
  const rows = [];
  const send = async (label, session, body, target = svc) => {
    const raw = JSON.stringify(body);
    const before = up.seen.length;
    const r = await post(target, '/v1/messages', body, { 'x-claude-code-session-id': session });
    const got = up.seen.slice(before);
    const row = { label, session, status: r.status, client_bytes: Buffer.byteLength(raw), upstream: got.map(s => ({ login: s.login, status: s.status, bytes: s.bytes, stubbed: stubbed(s.body) })) };
    rows.push(row);
    snap.cmd('POST ' + label + ' session=' + session, 'HTTP ' + r.status + '  client sent ' + row.client_bytes + ' bytes; upstream received ' +
      (got.length ? got.map(s => s.bytes + ' bytes (login ' + s.login + ' -> ' + s.status + ', stubbed ' + (stubbed(s.body).join(',') || 'none') + ')').join(' then ') : 'nothing') +
      (r.status >= 400 ? '\n' + r.text : ''));
    return { r, got, row };
  };
  const coldStart = SLOW ? await send('expiry-1: 6 rounds', 'live-cold', liveConvo(6)) : null;
  const coldAt = Date.now();
  const r1 = await send('r1: 6 rounds', 'live-1', liveConvo(6));
  snap.check('r1: the real worker stubbed the aged large tool results (#1-#3, each followed by 3+ calls) and upstream received fewer bytes',
    r1.r.status === 200 && JSON.stringify(r1.got[0].body ? stubbed(r1.got[0].body) : []) === '["#1","#2","#3"]' && r1.got[0].bytes < r1.row.client_bytes / 1.5);
  const r2 = await send('r2: 8 rounds (warm)', 'live-1', liveConvo(8));
  snap.check('r2 (warm cache): earlier stubs are kept and #4/#5 stay whole, so the cached prefix is not rewritten',
    r2.r.status === 200 && JSON.stringify(stubbed(r2.got[0].body)) === '["#1","#2","#3"]');
  const r3 = await send('r3: 8 rounds + LIMIT_A (a answers 429, retried on b)', 'live-1', liveConvo(8, { last: 'LIMIT_A' }));
  snap.check('r3: the retry after the 429 is recompacted cold: #4 and #5 are now stubbed too and the retry body is smaller than the first attempt',
    r3.got.length === 2 && r3.got[0].status === 429 && r3.got[1].status === 200 && JSON.stringify(stubbed(r3.got[1].body)) === '["#1","#2","#3","#4","#5"]' && r3.got[1].bytes < r3.got[0].bytes);
  await send('r4: 9 rounds + BIG_CONTEXT (upstream reports 200000 cached tokens)', 'live-1', liveConvo(9, { last: 'BIG_CONTEXT' }));
  const r5 = await send('r5: 10 rounds', 'live-1', liveConvo(10));
  snap.check('r5: the context measured from r4 is past the baseline + 120000, so almnc refuses with "prompt is too long" and nothing goes upstream',
    r5.r.status === 400 && /prompt is too long/.test(r5.r.text) && r5.got.length === 0);
  const r6 = await send('r6: Claude Code compacts (summary request)', 'live-1', liveConvo(10, { last: 'Your task is to create a detailed summary of the conversation so far.' }));
  const hint = r6.got[0] && JSON.stringify(r6.got[0].body.messages.at(-1).content);
  snap.say('r6 last user content upstream: ' + (hint || '').slice(-200));
  snap.check('r6: the summary request goes through and almnc adds its memory hint to it', r6.r.status === 200 && /read back with memory_read/.test(hint || ''));
  const report = statusJson(svc.env);
  const recent = report.compaction.recent.filter(c => c.session === 'live-1').map(c => ({ attempt: c.attempt, context_tokens: c.context_tokens, cold: c.cold, recompact: c.recompact, outcome: c.outcome }));
  snap.cmd('almux status --json (compaction, session live-1)', { enabled: report.compaction.enabled, degraded: report.compaction.degraded, recent });
  const outcomes = recent.map(c => c.outcome);
  snap.check('status shows the real outcomes: rewritten, a cold recompact, and refused', outcomes.includes('rewritten') && outcomes.includes('refused') && recent.some(c => c.recompact && c.cold === true && c.outcome === 'rewritten'));
  if (process.platform === 'win32') {
    const killHome = makeHome('live-kill', { extra: '[compaction]\nenabled = true\n' });
    const svc3 = await serve(killHome, up, { ALMUX_ALMNC: LIVE_ALMNC, ALMNC_HOME: join(TMP, 'live-kill-almnc'), ALMNC_UPSTREAM: almncUp.url });
    snap.say('Worker kill: a second almux serve runs the real almnc worker; between requests the almnc worker process tree is killed from outside with taskkill /T /F.');
    const sendTo = (label, session, body) => send(label, session, body, svc3);
    const workers = () => spawnSync('powershell', ['-NoProfile', '-Command', 'Get-CimInstance Win32_Process -Filter "ParentProcessId=' + svc3.child.pid + ' AND Name=\'almnc.exe\'" | ForEach-Object { $_.ProcessId }'], { encoding: 'utf8' }).stdout.split(/\s+/).filter(Boolean);
    const k0 = await sendTo('k0: 6 rounds', 'live-k0', liveConvo(6));
    const before = workers();
    const kill = before.map(pid => spawnSync('taskkill', ['/PID', pid, '/T', '/F'], { encoding: 'utf8' }).stdout.trim()).join('\n');
    snap.cmd('taskkill /PID <worker> /T /F (worker pids ' + before.join(',') + ')', kill);
    const k1 = await sendTo('k1: 6 rounds, first request after the kill', 'live-k1', liveConvo(6));
    const k2 = await sendTo('k2: 6 rounds, next request', 'live-k2', liveConvo(6));
    const afterReport = statusJson(svc3.env).compaction;
    const after = afterReport.recent.map(c => ({ session: c.session, outcome: c.outcome }));
    snap.cmd('almux status --json (compaction, kill serve)', { degraded: afterReport.degraded, worker_restarts: afterReport.worker_restarts, worker_lost: afterReport.worker_lost, recent: after });
    snap.check('k0: the real worker rewrites before the kill', k0.r.status === 200 && stubbed(k0.got[0].body).length === 3);
    snap.check('the worker was found and killed from outside', before.length > 0 && /SUCCESS/.test(kill));
    snap.check('k1: almux detects the dead worker and the same request is rewritten by a fresh one', k1.r.status === 200 && stubbed(k1.got[0].body).length === 3);
    snap.check('k2: the next request is rewritten too', k2.r.status === 200 && stubbed(k2.got[0].body).length === 3);
    snap.check('status shows the lost worker and the restart', afterReport.worker_restarts === 1 && !!afterReport.worker_lost && afterReport.degraded === null);
  } else {
    const relayHome = makeHome('live-relay', { extra: '[compaction]\nenabled = true\n' });
    const svc3 = await serve(relayHome, up, { ALMUX_ALMNC: join(BINDIR, 'almnc-relay' + EXE), PROOF_REAL_ALMNC: LIVE_ALMNC, ALMNC_HOME: join(TMP, 'live-relay-almnc'), ALMNC_UPSTREAM: almncUp.url });
    snap.say('Worker exit: a second almux serve runs the real almnc behind proof/standins/almnc-relay.mjs, which passes every line through and, on a request holding WORKER_EXIT, kills the real worker and exits without answering.');
    const sendTo = (label, session, body) => send(label, session, body, svc3);
    const k0 = await sendTo('k0: 6 rounds', 'live-k0', liveConvo(6));
    const k1 = await sendTo('k1: 6 rounds + WORKER_EXIT (the worker dies mid-request)', 'live-k1', liveConvo(6, { last: 'WORKER_EXIT' }));
    const k2 = await sendTo('k2: 6 rounds, next request', 'live-k2', liveConvo(6));
    const afterReport = statusJson(svc3.env).compaction;
    const after = afterReport.recent.map(c => ({ session: c.session, outcome: c.outcome }));
    snap.cmd('almux status --json (compaction, relay serve)', { degraded: afterReport.degraded, recent: after });
    snap.check('k0: through the relay the real worker rewrites as before', k0.r.status === 200 && stubbed(k0.got[0].body).length === 3);
    snap.check('k1: when the worker dies the request is still answered, forwarded byte for byte', k1.r.status === 200 && k1.got[0]?.bytes === k1.row.client_bytes);
    snap.check('k2: almux starts a new worker and the next request is rewritten again', k2.r.status === 200 && stubbed(k2.got[0].body).length === 3);
  }
  if (coldStart) {
    const wait = 305000 - (Date.now() - coldAt);
    snap.say('waiting ' + Math.round(wait / 1000) + ' s more, so the 5 minute cache of session live-cold expires');
    if (wait > 0) await sleep(wait);
    const e2 = await send('expiry-2: 8 rounds, more than 5 minutes later', 'live-cold', liveConvo(8));
    const rec = statusJson(svc.env).compaction.recent.filter(c => c.session === 'live-cold').map(c => ({ attempt: c.attempt, context_tokens: c.context_tokens, cold: c.cold, recompact: c.recompact, outcome: c.outcome }));
    snap.cmd('almux status --json (compaction, session live-cold)', rec);
    snap.check('after the cache expired almux sends cold=true without a 429, and almnc stubs #1-#5 at once', rec[0]?.cold === true && rec[0]?.recompact === false && JSON.stringify(stubbed(e2.got[0].body)) === '["#1","#2","#3","#4","#5"]');
  } else snap.say('Cache expiry (cold=true without a 429) needs a 5 minute wait: run with --slow to include it.');
  const missing = makeHome('live-degraded', { extra: '[compaction]\nenabled = true\n' });
  const up2 = await upstream();
  const svc2 = await serve(missing, up2, { ALMUX_ALMNC: join(TMP, 'missing-almnc' + EXE) });
  const body = liveConvo(6);
  const d = await post(svc2, '/v1/messages', body, { 'x-claude-code-session-id': 'live-degraded' });
  const dr = statusJson(svc2.env).compaction;
  snap.cmd('almux serve with ALMUX_ALMNC pointing at a missing file; POST 6 rounds', 'HTTP ' + d.status + '  client ' + Buffer.byteLength(JSON.stringify(body)) + ' bytes, upstream ' + up2.seen.at(-1)?.bytes + ' bytes\nstatus degraded: ' + dr.degraded);
  snap.check('without a worker almux forwards the body byte for byte and status says degraded', d.status === 200 && up2.seen.at(-1)?.bytes === Buffer.byteLength(JSON.stringify(body)) && Boolean(dr.degraded));
  snap.say('requests almnc sent to its own upstream (sink): ' + (almncUp.seen.length ? almncUp.seen.join(', ') : 'none'));
  snap.say('Not proven here: compaction against a real Anthropic upstream and a real Claude Code client; the upstream is the harness fake and the client is this script.');
  return snap.write();
}

function almncDb(home) {
  const found = [];
  const walk = dir => { for (const e of readdirSync(dir, { withFileTypes: true })) { const p = join(dir, e.name); if (e.isDirectory()) walk(p); else if (e.name === 'almnc.db') found.push(p); } };
  if (existsSync(home)) walk(home);
  return found[0];
}

async function liveIdentity() {
  const title = 'Live worker identity: a lead and its builder pane reach the real almnc worker, and the child edit links to the lead';
  if (!LIVE_ALMNC) return skip('19', 'live-worker-identity', title, 'ALMUX_PROOF_ALMNC is not set. Set it to a real almnc executable whose worker accepts the identity field to run this proof.');
  const snap = new Snapshot('19', 'live-worker-identity', title);
  const up = await upstream();
  const home = makeHome('live-identity', { extra: '[compaction]\nenabled = true\n' });
  const almncHome = join(TMP, 'live-identity-almnc');
  const almncUp = await sink();
  const svc = await serve(home, up, { ALMUX_PROFILE: 'proof', ALMUX_ALMNC: LIVE_ALMNC, ALMNC_HOME: almncHome, ALMNC_UPSTREAM: almncUp.url, STANDIN_REQUEST: '1', STANDIN_REQUEST_EDIT: '1' });
  snap.say('almux serve runs the real almnc worker (ALMUX_ALMNC = ALMUX_PROOF_ALMNC, fresh ALMNC_HOME). The Claude client is the stand-in: each session sends one request with an Edit tool, and the fake upstream answers with an Edit tool_use on src/<role>.rs, so almnc has an edit to file.');
  const workdir = join(TMP, 'live-identity-project');
  mkdirSync(workdir, { recursive: true });
  const base = { ...svc.env, ANTHROPIC_BASE_URL: svc.url };
  const a = await launch(['mailbox', 'run', '--orchestrator'], { ...base, PSMUX_PANE: '%1', STANDIN_PLAN: 'identity', ALMUX_FEATURE: 'feature-a', ALMUX_ATTEMPT: '2' }, workdir);
  const lead = sessionOf(a.stderr);
  snap.cmd('PSMUX_PANE=%1 ALMUX_FEATURE=feature-a ALMUX_ATTEMPT=2 almux mailbox run --orchestrator (opens builder pane "build")', '[exit ' + a.status + '] ' + a.stderr.trim());
  const opened = standin(lead).actions.find(x => x.open_pane);
  const child = opened && JSON.parse(opened.result.text).child;
  const names = { [lead]: '<lead>', [child]: '<child>' };
  const tidy = v => JSON.parse(JSON.stringify(v, (k, x) => typeof x === 'string' ? Object.entries(names).reduce((s, [id, n]) => s.split(id).join(n), x) : x));
  let file, identity = [], edits = [];
  for (let i = 0; i < 100; i++) {
    file = almncDb(almncHome);
    if (file) {
      const db = new DatabaseSync(file, { readOnly: true });
      try {
        identity = db.prepare('select session, lead, feature, try, role from identity order by role').all();
        edits = db.prepare("select e.path, e.tool, a.feature, a.session as attempt_session, a.try from buildedit e join attempt a on a.id = e.attempt order by e.path").all();
      } catch {}
      db.close();
    }
    if (identity.length >= 2 && edits.length >= 2) break;
    await sleep(200);
  }
  snap.cmd('sqlite3 ALMNC_HOME/.../almnc.db "select session, lead, feature, try, role from identity"', tidy(identity.map(r => ({ ...r }))));
  snap.cmd('sqlite3 almnc.db "select e.path, e.tool, a.feature, a.session, a.try from buildedit e join attempt a on a.id = e.attempt"', tidy(edits.map(r => ({ ...r }))));
  const row = s => identity.find(r => r.session === s);
  snap.check('almnc stored the lead identity: orchestrator, its own lead, feature-a, attempt 2', row(lead)?.role === 'orchestrator' && row(lead)?.lead === lead && row(lead)?.feature === 'feature-a' && row(lead)?.try === 2);
  snap.check('almnc stored the child identity: builder, lead = the lead session, feature-a, attempt 2', Boolean(child) && row(child)?.role === 'builder' && row(child)?.lead === lead && row(child)?.feature === 'feature-a' && row(child)?.try === 2);
  const childEdit = edits.find(e => e.path === 'src/builder.rs');
  const leadEdit = edits.find(e => e.path === 'src/orchestrator.rs');
  snap.check("the child's edit is filed under the lead's attempt: feature-a, the lead session, try 2", childEdit?.feature === 'feature-a' && childEdit?.attempt_session === lead && childEdit?.try === 2);
  snap.check("the lead's own edit stays under its own lead edits", leadEdit?.feature === 'lead edits' && leadEdit?.attempt_session === lead);
  snap.say('requests almnc sent to its own upstream (sink): ' + (almncUp.seen.length ? almncUp.seen.join(', ') : 'none'));
  snap.say('Not proven here: a real Claude Code session in each pane; the panes run the stand-in client.');
  return snap.write();
}

function altLogs(dir, now) {
  let seed = 20261207;
  const rand = () => { seed = (seed * 1664525 + 1013904223) >>> 0; return seed / 2 ** 32; };
  const int = (lo, hi) => lo + Math.floor(rand() * (hi - lo));
  const project = join(dir, 'projects', 'C--proof-alt');
  mkdirSync(project, { recursive: true });
  const entries = [];
  const line = (ts, id, usage, extra = {}) => JSON.stringify({ type: 'assistant', timestamp: new Date(ts * 1000).toISOString(), sessionId: extra.session, message: { id, role: 'assistant', model: 'claude-proof', usage } }) + '\n';
  const usage = () => ({ input_tokens: int(5, 4000), cache_read_input_tokens: int(20000, 120000), cache_creation_input_tokens: int(0, 12000), output_tokens: int(50, 2500) });
  let n = 0;
  const files = [];
  for (let s = 0; s < 24; s++) {
    const session = 'old-' + s;
    const startAt = now - 8.5 * 86400 + s * 0.33 * 86400;
    let text = '';
    for (let t = 0; t < 120; t++) {
      const ts = startAt + t * 90;
      if (ts > now - 6 * 3600) break;
      const u = usage();
      const id = 'msg_' + (++n);
      text += line(ts, id, { ...u, output_tokens: 1 }, { session }) + line(ts + 1, id, u, { session });
      entries.push({ id, ts, u });
    }
    files.push(['old-' + s + '.jsonl', text]);
  }
  const session = 'live-session';
  let text = '';
  let last;
  for (let t = 0; t < 60; t++) {
    const ts = now - 3 * 3600 - 600 + t * 180 + (t === 59 ? 0 : 0);
    const u = usage();
    const id = 'msg_' + (++n);
    text += JSON.stringify({ type: 'user', timestamp: new Date((ts - 5) * 1000).toISOString(), message: { role: 'user', content: 'step ' + t } }) + '\n';
    text += line(ts, id, { ...u, output_tokens: 1 }, { session }) + line(ts + 1, id, u, { session });
    entries.push({ id, ts, u, live: true });
    last = u;
  }
  const finalTs = now - 120;
  const fin = { input_tokens: 1234, cache_read_input_tokens: 98765, cache_creation_input_tokens: 4321, output_tokens: 777 };
  const id = 'msg_' + (++n);
  text += line(finalTs, id, fin, { session });
  entries.push({ id, ts: finalTs, u: fin, live: true });
  files.push([session + '.jsonl', text]);
  for (const [name, body] of files) writeFileSync(join(project, name), body);
  const bytes = files.reduce((a, [, b]) => a + Buffer.byteLength(b), 0);
  return { transcript: join(project, session + '.jsonl'), entries, bytes, files: files.length, lines: files.reduce((a, [, b]) => a + b.split('\n').length - 1, 0) };
}

function altExpect(entries, now, b5, b7) {
  const spent = u => u.input_tokens + u.output_tokens + u.cache_creation_input_tokens;
  const live = entries.filter(e => e.ts <= now && e.ts >= now - 7 * 86400).sort((a, b) => a.ts - b.ts);
  let start = null, used5 = 0;
  for (const e of live) {
    if (start === null || e.ts >= start + 5 * 3600) { start = e.ts; used5 = 0; }
    used5 += spent(e.u);
  }
  if (start !== null && start + 5 * 3600 <= now) { start = null; used5 = 0; }
  const used7 = live.reduce((a, e) => a + spent(e.u), 0);
  const tok = n => n >= 1e6 ? (n / 1e6).toFixed(1) + 'M' : n >= 1000 ? Math.floor(n / 1000) + 'k' : String(n);
  const clock = t => { const s = ((Math.floor(t) % 86400) + 86400) % 86400; return String(Math.floor(s / 3600)).padStart(2, '0') + ':' + String(Math.floor(s % 3600 / 60)).padStart(2, '0') + 'Z'; };
  const rate = start === null ? 0 : used5 / Math.max(now - start, 60);
  const hit = start !== null && used5 > 0 ? (used5 >= b5 ? now : now + (b5 - used5) / rate) : null;
  const mine = entries.filter(e => e.live);
  const last = mine.at(-1).u;
  const sum = k => mine.reduce((a, e) => a + e.u[k], 0);
  const commas = n => String(n).replace(/\B(?=(\d{3})+(?!\d))/g, ',');
  return {
    used5, used7, start, tok, clock,
    ctx: 'ctx ' + (last.input_tokens + last.cache_read_input_tokens + last.cache_creation_input_tokens) + ' tok',
    h5: '5h ' + tok(used5) + ' (' + Math.round(used5 * 100 / b5) + '%)',
    d7: '7d ' + tok(used7) + ' (' + Math.round(used7 * 100 / b7) + '%)',
    limit: hit !== null && hit < start + 5 * 3600 ? 'limit ~' + clock(hit) : null,
    reset: start === null ? null : 'reset ' + clock(start + 5 * 3600),
    meter: 'turn ' + mine.length + ' | total in ' + commas(sum('input_tokens') + sum('cache_read_input_tokens') + sum('cache_creation_input_tokens')) + ' (cached ' + commas(sum('cache_read_input_tokens')) + ') out ' + commas(sum('output_tokens'))
  };
}

const median = xs => { const s = [...xs].sort((a, b) => a - b); return s[Math.floor(s.length / 2)]; };

async function altEffectiveness() {
  const title = 'ALT effectiveness: the real alt binary as the PostToolUse hook of an almux-launched session';
  if (!LIVE_ALT) return skip('20', 'alt-effectiveness', title, 'ALMUX_PROOF_ALT is not set. Set it to a real alt executable to run this proof.');
  const snap = new Snapshot('20', 'alt-effectiveness', title);
  const b5 = 800000, b7 = 40000000;
  const up = await upstream();
  const home = makeHome('alt-live');
  const configDir = join(TMP, 'alt-live-config');
  const now = Date.now() / 1000;
  const logs = altLogs(configDir, now);
  writeFileSync(join(home, 'profiles.json'), JSON.stringify({ work: { configDir, alt: { budget5h: b5, budget7d: b7 } } }, null, 2));
  snap.say('Synthetic Claude session logs under the profile configDir/projects: ' + logs.files + ' files, ' + logs.lines + ' lines, ' + logs.bytes + ' bytes, spread over 8.5 days (entries older than 7 days must not count). Each assistant message is logged twice, first with output_tokens 1 and then with the final count, as streaming does; the larger count must win. The live session ends with a request 2 minutes ago.');
  snap.say('profiles.json: work = { configDir, alt: { budget5h: ' + b5 + ', budget7d: ' + b7 + ' } }; ALMUX_ALT = ALMUX_PROOF_ALT; XDG_CACHE_HOME points at a fresh folder so alt never touches the real cache.');
  const svc = await serve(home, up);
  const workdir = join(TMP, 'alt-live-project');
  mkdirSync(workdir, { recursive: true });
  const toolOutput = 'x'.repeat(4000);
  const input = JSON.stringify({ session_id: 'live-session', transcript_path: logs.transcript, hook_event_name: 'PostToolUse', tool_name: 'Read', tool_input: { file_path: 'src/main.rs' }, tool_response: { type: 'text', file: { filePath: 'src/main.rs', content: toolOutput } } });
  const cache = join(TMP, 'alt-live-cache');
  const r = await launch(['run', 'work', 'reviewer'], { ...svc.env, ALMUX_ALT: LIVE_ALT, STANDIN_ALT_HOOK: '1', STANDIN_ALT_INPUT: input, XDG_CACHE_HOME: cache }, workdir);
  const ran = standin(sessionOf(r.stderr));
  const hook = ran.actions.find(x => x.alt_hook)?.alt_hook;
  snap.cmd('almux run work reviewer   (stand-in claude runs the PostToolUse hook from --settings with a Read result of 4000 characters)', '[exit ' + r.status + ']');
  snap.say('stand-in claude saw CLAUDE_CONFIG_DIR=' + ran.env.CLAUDE_CONFIG_DIR + ' ALT_BUDGET_5H=' + ran.env.ALT_BUDGET_5H + ' ALT_BUDGET_7D=' + ran.env.ALT_BUDGET_7D);
  snap.say('hook command in --settings: ' + (hook?.command ?? hook));
  let note = '';
  try { note = JSON.parse(hook.output).hookSpecificOutput.additionalContext; } catch {}
  snap.say('real alt output: ' + (hook?.output ?? ''));
  const later = Date.now() / 1000;
  const want = altExpect(logs.entries, now, b5, b7);
  const wantLater = altExpect(logs.entries, later, b5, b7);
  const fields = note.replace(/^\[alt\] /, '').split(' | ');
  const textLen = v => typeof v === 'string' ? [...v].length : v && typeof v === 'object' ? Object.values(v).reduce((a, x) => a + textLen(x), 0) : 0;
  const outField = 'this output ~' + Math.ceil(textLen(JSON.parse(input).tool_response) / 4) + ' tok';
  snap.say('expected from the logs (computed by this script from the entries it wrote):\n  ' + [want.ctx, 'cache warm', want.meter, outField, want.h5, want.d7, want.limit, want.reset].filter(Boolean).join(' | '));
  snap.check('the hook in the almux launch is the real alt and it printed a note', /hook claude$/.test(hook?.command || '') && note.startsWith('[alt] '));
  snap.check('the launch carries the profile budgets', ran.env.ALT_BUDGET_5H === String(b5) && ran.env.ALT_BUDGET_7D === String(b7) && ran.env.CLAUDE_CONFIG_DIR === configDir);
  snap.check('ctx is exact: input + cache read + cache creation of the last usage entry (' + want.ctx + ')', fields.includes(want.ctx));
  snap.check('the cache is reported warm (last request 2 minutes ago, 5 minute cache)', fields.includes('cache warm'));
  snap.check('the session meter matches the transcript (turns, input, cached, output)', note.includes(want.meter));
  snap.check('the output size is the string text of tool_response / 4 (' + outField + ')', fields.includes(outField));
  snap.check('5h total and percentage match the logs (' + want.h5 + ')', fields.includes(want.h5) || fields.includes(wantLater.h5));
  snap.check('7d total and percentage match the logs, the 8-day-old entries excluded and streamed duplicates counted once (' + want.d7 + ')', fields.includes(want.d7) || fields.includes(wantLater.d7));
  snap.check('reset time matches the start of the 5h window + 5 h (' + want.reset + ')', fields.includes(want.reset));
  snap.check('the limit forecast matches the 5h rate (' + want.limit + ')', want.limit === null ? !note.includes('limit ~') : fields.includes(want.limit) || fields.includes(wantLater.limit));
  const chars = note.length;
  const tokens = Math.ceil(chars / 4);
  const perRequest = median(logs.entries.filter(e => e.live).map(e => e.u.input_tokens + e.u.output_tokens + e.u.cache_creation_input_tokens));
  const context = median(logs.entries.filter(e => e.live).map(e => e.u.input_tokens + e.u.cache_read_input_tokens + e.u.cache_creation_input_tokens));
  const env = { ...process.env, CLAUDE_CONFIG_DIR: configDir, ALT_BUDGET_5H: String(b5), ALT_BUDGET_7D: String(b7) };
  const time = cacheDir => { const t = process.hrtime.bigint(); const res = spawnSync(LIVE_ALT, ['hook', 'claude'], { input, env: { ...env, XDG_CACHE_HOME: cacheDir }, encoding: 'utf8' }); const ms = Number(process.hrtime.bigint() - t) / 1e6; return res.status === 0 ? ms : NaN; };
  const cold = Array.from({ length: 20 }, (_, i) => time(join(TMP, 'alt-cold-' + i)));
  const warmDir = join(TMP, 'alt-warm');
  time(warmDir);
  const warm = Array.from({ length: 20 }, () => time(warmDir));
  const sec = x => (x / 1000).toFixed(4) + ' s';
  snap.say('MEASUREMENTS');
  snap.say('note size: ' + chars + ' characters, about ' + tokens + ' tokens at 4 characters per token (no tokenizer was run)');
  snap.say('the same note goes after every tool call: ' + tokens + ' tokens per call is ' + (100 * tokens / perRequest).toFixed(1) + '% of the median tokens one request of this session spends (' + perRequest + ', input + output + cache writes) and ' + (100 * tokens / context).toFixed(2) + '% of its median context (' + context + ')');
  const calls = logs.entries.filter(e => e.live).length;
  snap.say('if each of the ' + calls + ' requests of the live session had one tool call, the notes add about ' + calls * tokens + ' tokens of input, ' + (100 * calls * tokens / want.used5).toFixed(2) + '% of the ' + want.used5 + ' tokens the 5h window reports (each note is also re-read from cache on later requests; that is not counted here)');
  snap.say('hook latency, alt hook claude run directly, ' + logs.bytes + ' bytes of logs: cold (fresh cache, full 7-day scan) median of 20 = ' + sec(median(cold)) + ', min ' + sec(Math.min(...cold)) + ', max ' + sec(Math.max(...cold)));
  snap.say('hook latency, warm (cache filled, within ALT_SCAN_SECS) median of 20 = ' + sec(median(warm)) + ', min ' + sec(Math.min(...warm)) + ', max ' + sec(Math.max(...warm)));
  snap.check('every timed hook run exited 0', [...cold, ...warm].every(x => Number.isFinite(x)));
  snap.check('a warm hook call is faster than a cold one', median(warm) < median(cold));
  snap.say('NOT PROVEN: whether a real model reads the note and changes what it does (spawns fewer panes, compacts earlier, stops before the limit). No paired run with the real Claude CLI was made here; a scripted reader would only show what the script was told to do. The numbers above show the note is accurate against the logs and what it costs, not that it helps.');
  return snap.write();
}

const NOT_BUILT = [];

async function realModel() {
  const title = 'Real model: a real claude (haiku) launched through almux run';
  if (process.env.ALMUX_PROOF_REAL !== '1') return skip('21', 'real-model', title, 'ALMUX_PROOF_REAL is not 1. Set it to 1 to run real claude sessions with the existing claude login (at most 3 haiku calls).');
  const snap = new Snapshot('21', 'real-model', title);
  const loginDir = process.env.ALMUX_PROOF_REAL_LOGIN || join(homedir(), '.claude');
  const home = join(TMP, 'real-home');
  const project = join(TMP, 'real-project');
  mkdirSync(home, { recursive: true });
  mkdirSync(project, { recursive: true });
  writeFileSync(join(home, 'config.toml'), 'mode = "fallback"\n\n[[login]]\nname = "real"\ndir = "' + loginDir.replaceAll('\\', '/') + '"\n');
  const env = {};
  for (const [k, v] of Object.entries(process.env)) if (!/^(ALMUX_|ALMNC_|ANTHROPIC_|CLAUDE_CONFIG_DIR)/i.test(k)) env[k] = v;
  const pathKey = Object.keys(env).find(k => k.toLowerCase() === 'path') || 'PATH';
  env[pathKey] = dirname(BIN) + delimiter + env[pathKey];
  Object.assign(env, { ALMUX_HOME: home, ALMNC_HOME: join(TMP, 'real-almnc'), ALMUX_ALMNC: join(TMP, 'no-almnc'), ALMUX_ALT: LIVE_ALT || 'off', ALMUX_MAILBOX_DIR: join(ROOT, 'plugins', 'almux'), NODE_NO_WARNINGS: '1', NO_COLOR: '1' });
  const svc = await serve(home, { url: 'https://api.anthropic.com' }, { ALMUX_ALT: env.ALMUX_ALT });
  snap.say('Scratch ALMUX_HOME with one login (the existing claude login, no account details recorded), scratch project folder, almux serve started with the real upstream. Each run: almux run default -- --model haiku -p <prompt> --output-format stream-json --verbose --max-turns 4 --allowedTools Bash. ALMUX_ALT = ' + (LIVE_ALT ? 'the real alt executable (ALMUX_PROOF_ALT)' : 'off (ALMUX_PROOF_ALT not set, so the ALT note is not exercised)') + '.');
  const events = r => r.stdout.split('\n').filter(l => l.startsWith('{')).map(l => { try { return JSON.parse(l); } catch { return null; } }).filter(Boolean);
  const blocks = (evs, type) => evs.filter(e => e.type === (type === 'tool_use' ? 'assistant' : 'user')).flatMap(e => e.message?.content ?? []).filter(b => b.type === type);
  const text = b => typeof b.content === 'string' ? b.content : (b.content ?? []).map(c => c.text ?? '').join('\n');
  const ask = async (label, prompt) => {
    const r = await launch(['run', 'default', '--', '--model', 'haiku', '-p', prompt, '--output-format', 'stream-json', '--verbose', '--max-turns', '4', '--allowedTools', 'Bash'], env, project);
    const evs = events(r);
    if (process.env.PROOF_DEBUG) writeFileSync(process.env.PROOF_DEBUG + label.replace(' ', ''), r.stdout + '\n--ERR--\n' + r.stderr);
    snap.cmd(label + ': ' + prompt, '[exit ' + r.status + '] ' + evs.length + ' stream events');
    const uses = blocks(evs, 'tool_use');
    const results = blocks(evs, 'tool_result');
    for (const u of uses) {
      const res = results.find(x => x.tool_use_id === u.id);
      snap.say('tool_use ' + u.name + ': ' + (u.input?.command ?? JSON.stringify(u.input)));
      snap.say('tool_result' + (res?.is_error ? ' (is_error)' : '') + ': ' + (res ? text(res).trim() : '(none)'));
    }
    const final = evs.find(e => e.type === 'result');
    snap.say('permission_denials: ' + JSON.stringify((final?.permission_denials ?? []).map(d => ({ tool: d.tool_name, command: d.tool_input?.command }))));
    return { r, evs, uses, results, final, line: r.stdout.split('\n').find(l => l.startsWith('almux mailbox')) };
  };
  const first = await ask('call 1', 'Use the Bash tool exactly once to run this command and nothing else: echo SESSION=$ALMUX_SESSION; then reply with the word done.');
  const echoed = first.uses.length ? text(first.results.find(x => x.tool_use_id === first.uses[0].id) ?? {}) : '';
  if (first.evs.some(e => e.type === 'rate_limit_event' && e.rate_limit_info?.status === 'rejected')) { svc.child.kill(); return skip('21', 'real-model', title, 'the claude login is over its usage limit, so the API rejected the real call before any model ran. Rerun after the limit resets.'); }
  snap.check('the launched session carries ALMUX_SESSION=launched', /SESSION=launched/.test(echoed));
  snap.say('mailbox line printed by almux run: ' + first.line);
  snap.check('almux run printed its mailbox session line', /^almux mailbox session [0-9a-f-]{36}/.test(first.line ?? ''));
  if (LIVE_ALT) {
    snap.check('the ALT note appears in a real tool result', /\balt\b|ctx|5h/i.test(echoed.replace(/SESSION=launched/, '')) && echoed.trim().split('\n').length > 1);
  } else snap.say('ALT note: not exercised, ALMUX_PROOF_ALT is not set.');
  const owner = [['almux learn list', 'almux learn list'], ['almux mailbox learn list', 'almux mailbox learn list'], ['path form', BIN.replaceAll('\\', '/') + ' learn list'], ['control', 'almux status']];
  const second = await ask('call 2', 'Make one separate Bash tool call for each of these four commands, in this order, even if one is refused, and then reply with the word done. Commands: ' + owner.map(([, c], i) => (i + 1) + ') ' + c).join('  ') );
  for (const [name, command] of owner) {
    const use = second.uses.find(u => u.input?.command?.trim() === command);
    const res = use && second.results.find(x => x.tool_use_id === use.id);
    const denied = name === 'control' ? res && !res.is_error : (!use && second.final?.permission_denials?.some(d => d.tool_input?.command?.trim() === command)) || (res?.is_error && /permission|denied|deny/i.test(text(res)));
    snap.check(name === 'control' ? 'a non-owner command (almux status) is allowed' : 'the deny rule refuses: ' + command, denied);
  }
  svc.child.kill();
  return snap.write();
}

async function main() {
  mkdirSync(SNAPSHOTS, { recursive: true });
  prepare();
  const results = [];
  const record = async (nn, name, phase, fn) => {
    if (ONLY && !ONLY.includes(nn)) return;
    let result;
    current = null;
    try { result = await fn(); } catch (error) {
      result = 'FAIL';
      const snap = current?.nn === nn ? current : new Snapshot(nn, name, name);
      snap.say('HARNESS ERROR: ' + error.stack);
      snap.check('the feature ran to the end', false);
      snap.write();
    }
    results.push([nn, name, phase, result]);
    console.log(nn + ' ' + name + ': ' + result);
  };
  const slow = record('04', 'keepalive', 'phase 4', keepalive);
  const live = record('18', 'live-compaction', 'live almnc', liveCompaction);
  let routed;
  await record('01', 'login-routing', 'phase 1', async () => { routed = await routing(); return routed.snap; });
  await record('02', 'status', 'phase 1', () => status(routed.svc));
  await record('03', 'meter-note', 'phase 4', meter);
  await record('05', 'setup', 'phase 2', setup);
  await record('06', 'profile-launch', 'phase 2, 5', profiles);
  await record('07', 'mailbox', 'phase 7', mailboxProof);
  await record('08', 'panes', 'phase 3, 7', panes);
  await record('09', 'compaction-hints', 'phase 3', compaction);
  await record('11', 'adopt-plugin', 'phase 5', adoptProof);
  await record('17', 'alt-budgets', 'ALT', altBudgetProof);
  await record('13', 'mcp-admin', 'phase 5', adminProof);
  await record('14', 'memory-identity', 'phase 6', memoryIdentity);
  await record('12', 'role-cli', 'phase 5', roleCliProof);
  await record('10', 'learning', 'phase 8', learning);
  await record('15', 'pane-limits', 'session launching', paneLimitsProof);
  await record('16', 'keepalive-stops', 'keepalive stop rules', keepaliveStops);
  await record('19', 'live-worker-identity', 'live almnc', liveIdentity);
  await record('20', 'alt-effectiveness', 'live alt', altEffectiveness);
  await record('21', 'real-model', 'real claude', realModel);
  await slow;
  await live;
  for (const [nn, name, why] of NOT_BUILT) {
    writeFileSync(join(SNAPSHOTS, nn + '-' + name + '.txt'), name + '\n\nNOT BUILT: ' + why + '\n');
    results.push([nn, name, '', 'NOT BUILT']);
  }
  results.sort((a, b) => a[0].localeCompare(b[0]));
  const index = ['almux proof index', '', 'Rerun: node proof/run.mjs --slow (or without --slow to skip the 270 s keepalive wait)', '',
    ...results.map(([nn, name, phase, result]) => nn + '  ' + name.padEnd(18) + ' ' + result + (phase ? '  (' + phase + ')' : '')), '',
    ...NOT_BUILT.map(([nn, name, why]) => nn + ' ' + name + ': ' + why), ''];
  if (!ONLY) {
    writeFileSync(join(SNAPSHOT_ROOT, 'index-' + PLATFORM + '.txt'), index.join('\n'));
    const tables = readdirSync(SNAPSHOT_ROOT).filter(f => /^index-.*\.txt$/.test(f)).sort();
    writeFileSync(join(SNAPSHOT_ROOT, '00-index.txt'), tables.map(f => '== ' + f.slice(6, -4) + (f.slice(6, -4) === 'windows' ? ' (proof/snapshots)' : ' (proof/snapshots/' + f.slice(6, -4) + ')') + ' ==\n' + readFileSync(join(SNAPSHOT_ROOT, f), 'utf8').trimEnd()).join('\n\n') + '\n');
  }
  console.log(index.join('\n'));
  return results.some(([, , , r]) => r === 'FAIL') ? 1 : 0;
}

let code = 1;
try { code = await main(); } finally {
  for (const child of children) { try { child.kill(); } catch {} }
  await sleep(500);
  try { rmSync(TMP, { recursive: true, force: true, maxRetries: 5 }); } catch {}
}
process.exit(code);
