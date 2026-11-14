/** P0 reference capture: real HTTP/WS, Node CLI, SQLite, Git and a local fake agent. */
import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import type { EventEmitter } from 'node:events';
import { mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { existsSync } from 'node:fs';
import { createRequire } from 'node:module';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { setTimeout as delay } from 'node:timers/promises';
import { pathToFileURL } from 'node:url';
import { buildServer } from '../server/api.js';
import { Bus } from '../server/bus.js';
import { getAdapter } from '../server/adapters/index.js';
import type { FleetConfig } from '../server/config.js';
import { git } from '../server/git.js';
import { TaskService } from '../server/service.js';
import { Store } from '../server/store.js';
import type { BusMsg, Plan, StoredEvent, Task, TaskResult } from '../shared/types.js';

const root = path.resolve(import.meta.dirname, '..');
export const contractFile = path.join(root, 'test/fixtures/renew/contract-v1.json');
type Socket = EventEmitter & { close(): void; terminate(): void };
const WebSocket = createRequire(import.meta.url)('ws') as new (url: string, options: { headers: Record<string, string> }) => Socket;

/** Only volatile fields are normalized. Null, zero, enums, errors and content stay exact. */
export function normalizer(paths: Record<string, string>) {
  const ids = new Map<string, string>();
  const counters = new Map<string, number>();
  return function normalize(value: unknown, key = ''): unknown {
    if (value === null || value === undefined) return value;
    if (Array.isArray(value)) return value.map(item => normalize(item));
    if (typeof value === 'object') return Object.fromEntries(Object.entries(value).map(([k, v]) => [k, normalize(v, k)]));
    if (['createdAt', 'finishedAt', 'startedAt', 'endedAt', 'filesSnapshotAt', 'ts'].includes(key)) return 1_700_000_000_000;
    if (key === 'durationMs') return 100;
    if (key === 'pid') return 1234;
    if (key === 'instanceId') return '<instance>';
    if (typeof value !== 'string') return value;
    if (/^[ptr]-[a-z0-9]{6}$/.test(value)) {
      if (!ids.has(value)) { const prefix = value[0]!; const next = (counters.get(prefix) ?? 0) + 1; counters.set(prefix, next); ids.set(value, `${prefix}-${next}`); }
      return ids.get(value)!;
    }
    if (key === 'branch') return '<task-branch>';
    if (key === 'worktreePath') return '<worktree>';
    let text = value;
    for (const [original, label] of Object.entries(paths).sort((a, b) => b[0].length - a[0].length)) text = text.replaceAll(original, label);
    // IDs can also occur in an error message or a runner-generated brief path.
    for (const [original, label] of ids) text = text.replaceAll(original, label);
    return text;
  };
}

export async function captureNodeContract() {
  await mkdir(path.join(root, '.tmp'), { recursive: true });
  const directory = await mkdtemp(path.join(root, '.tmp', 'renew contract tiếng Việt '));
  const repo = path.join(directory, 'repo có dấu cách');
  await mkdir(repo);
  const previousDirectory = process.env.FLEET_DATA_DIR;
  process.env.FLEET_DATA_DIR = directory;
  const token = randomBytes(32).toString('hex');
  const agent = { bin: null, maxParallel: 1, extraArgs: [] };
  const config: FleetConfig = { port: 4500, agents: { codex: { ...agent }, qodercli: { ...agent }, agy: { ...agent }, opencode: { ...agent }, dsh: { ...agent } }, maxParallelTotal: 1, timeouts: { totalMin: 1, idleMin: 1, networkMin: 0 } };
  await writeFile(path.join(directory, 'fleet.config.json'), JSON.stringify(config));
  await writeFile(path.join(directory, 'token'), token);
  const store = new Store(path.join(directory, 'fleet.db'));
  const bus = new Bus();
  const service = new TaskService({ store, bus, config, adapters: id => id !== 'fake' ? getAdapter(id) : {
    ...getAdapter('fake'), headless: input => ({ cmd: process.execPath, args: [path.join(root, 'test/fixtures/renew-agent.mjs')], stdin: input.brief }),
  } });
  const app = buildServer({ service, store, bus, token });
  let socket: Socket | undefined;
  const normalize = normalizer({ [repo]: '<repo>', [directory]: '<profile>' });
  try {
    for (const args of [['init', '-b', 'main'], ['config', '--local', 'user.name', 'Renew Fixture'], ['config', '--local', 'user.email', 'renew@example.invalid'], ['config', '--local', 'core.autocrlf', 'false']]) {
      assert.equal((await git(repo, args)).code, 0, `Fixture git ${args[0]}`);
    }
    await writeFile(path.join(repo, 'README.md'), 'Renew baseline\n');
    assert.equal((await git(repo, ['add', 'README.md'])).code, 0);
    assert.equal((await git(repo, ['commit', '-m', 'Initialize renewal fixture'])).code, 0);
    const base = await app.listen({ host: '127.0.0.1', port: 0 });
    config.port = Number(new URL(base).port);
    await writeFile(path.join(directory, 'fleet.config.json'), JSON.stringify(config));
    const http = async (route: string, body?: unknown, headers: Record<string, string> = { 'x-fleet-token': token }) => {
      const response = await fetch(`${base}${route}`, { method: body === undefined ? 'GET' : 'POST', headers: { 'content-type': 'application/json', ...headers }, ...(body === undefined ? {} : { body: JSON.stringify(body) }), signal: AbortSignal.timeout(15_000) });
      return { status: response.status, body: response.status === 204 ? null : await response.json() };
    };
    const health = await http('/api/health', undefined, {});
    const childEnv = { ...process.env, FLEET_DATA_DIR: directory, FLEET_SERVER_URL: base, FLEET_SERVER_INSTANCE: (health.body as { instanceId: string }).instanceId, FLEET_TOKEN_FILE: path.join(directory, 'token') };
    const cli = (args: string[]) => new Promise<{ code: number; body: any }>((resolve, reject) => {
      execFile(process.execPath, [path.join(root, 'cli/fleet-bin.cjs'), ...args, '--json'], { env: childEnv, cwd: repo, shell: false, windowsHide: true, encoding: 'utf8', timeout: 20_000 }, (error, stdout) => {
        if (error && typeof error.code !== 'number') return reject(error);
        try { resolve({ code: typeof error?.code === 'number' ? error.code : 0, body: JSON.parse(stdout) }); } catch { reject(new Error(`CLI ${args[0]} did not return JSON`)); }
      });
    });
    const frames: BusMsg[] = [];
    socket = new WebSocket(`${base.replace('http:', 'ws:')}/ws`, { headers: { 'x-fleet-token': token } });
    socket.on('message', data => frames.push(JSON.parse(String(data))));
    await new Promise<void>((resolve, reject) => { socket!.once('open', resolve); socket!.once('error', reject); });
    const plan = await cli(['plan', 'create', 'Renew · kế hoạch', '--repo', repo, '--base', 'main']);
    assert.equal(plan.code, 0);
    const planId = (plan.body as Plan).id;
    const create = await cli(['run', '--plan', planId, '--agent', 'fake', '--title', 'Renew · kiểm chứng', '--brief-text', 'Fixture tiếng Việt']);
    assert.equal(create.code, 0);
    const taskId = (create.body as Task).id;
    const first = await cli(['wait', taskId, '--timeout', '10s']);
    assert.equal(first.code, 0);
    const result = (first.body as TaskResult[])[0]!;
    const runId = result.run!.id;
    const events = await http(`/api/runs/${runId}/events`);
    const afterSeq = await http(`/api/runs/${runId}/events?afterSeq=1`);
    const invalidState = await http(`/api/tasks/${taskId}/done`, {});
    const retry = await cli(['retry', taskId, '--note', 'Thử lại']);
    assert.equal(retry.code, 0);
    assert.equal((await cli(['wait', taskId, '--timeout', '10s'])).code, 0);
    const continued = await cli(['continue', taskId, '--note', 'Tiếp tục']);
    assert.equal(continued.code, 0);
    assert.equal((await cli(['wait', taskId, '--timeout', '10s'])).code, 0);
    const merge = await cli(['merge', taskId]);
    assert.equal(merge.code, 0);
    const merged = await cli(['result', taskId]);
    const mergedDiff = await http(`/api/tasks/${taskId}/diff`);
    assert.equal((merged.body as TaskResult).files.length, 2, 'Merged file snapshot must survive worktree removal');
    assert(!existsSync(result.task.worktreePath), 'Merged fixture worktree must be removed');
    const failed = await cli(['run', '--plan', planId, '--agent', 'fake', '--title', 'Failed fixture', '--brief-text', '[[fail]]']);
    assert.equal(failed.code, 0);
    const failedId = (failed.body as Task).id;
    const failedWait = await cli(['wait', failedId, '--timeout', '10s']);
    assert.equal(failedWait.code, 1);
    const failedResult = await cli(['result', failedId]);
    const errors = {
      unauthorized: await http('/api/tasks', undefined, {}),
      forbiddenOrigin: await http('/api/tasks', undefined, { 'x-fleet-token': token, origin: 'http://example.invalid' }),
      notFound: await http('/api/tasks/missing'),
      badRequest: await http('/api/tasks', { planId, agent: 'fake', title: 'Bad thinking', brief: '', reasoningEffort: 'bogus' }),
      invalidState,
    };
    const reasoning = await http('/api/agents/qodercli/reasoning?model=Qwen4-Max-Preview');
    const unknownReasoning = await http('/api/agents/qodercli/reasoning?model=future-model');
    const deadline = Date.now() + 3000;
    while (!frames.some(frame => frame.type === 'event' && frame.stored.runId === runId && frame.stored.seq === (events.body as StoredEvent[]).at(-1)!.seq)) {
      assert(Date.now() < deadline, 'WebSocket must deliver the same persisted events'); await delay(20);
    }
    const websocketEvents = frames.filter(frame => frame.type === 'event' && frame.stored.runId === runId).map(frame => (frame as Extract<BusMsg, { type: 'event' }>).stored);
    assert.deepEqual(websocketEvents, events.body);
    const db = new DatabaseSync(path.join(directory, 'fleet.db'), { readOnly: true });
    let schema: unknown;
    try {
      const tables = db.prepare("SELECT name FROM sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name").all() as Array<{ name: string }>;
      schema = { userVersion: db.prepare('PRAGMA user_version').get()!.user_version, tables: Object.fromEntries(tables.map(({ name }) => [name, db.prepare(`PRAGMA table_info("${name.replaceAll('"', '""')}")`).all()])) };
    } finally { db.close(); }
    // Project the wire result in a fixed traversal order so identity aliases are reproducible.
    const contract = normalize({ formatVersion: 1, health, plan, create, success: first, events, afterSeq, retry, continued, merge, merged, mergedDiff, failed: failedWait, failedResult, errors, reasoning, unknownReasoning, websocket: { types: [...new Set(frames.map(frame => frame.type))].sort(), events: websocketEvents }, schema });
    assert(!JSON.stringify(contract).includes(token), 'Never persist local credentials');
    return { contract, directory };
  } finally {
    socket?.terminate();
    await service.close();
    await app.close();
    store.close();
    if (previousDirectory === undefined) delete process.env.FLEET_DATA_DIR; else process.env.FLEET_DATA_DIR = previousDirectory;
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  const { contract, directory } = await captureNodeContract();
  const output = path.join(directory, 'contract-v1.json');
  await writeFile(output, JSON.stringify(contract, null, 2) + '\n');
  if (process.argv.includes('--write-reference')) {
    assert(!existsSync(contractFile), 'Reference already exists; review changes explicitly instead of overwriting it');
    await mkdir(path.dirname(contractFile), { recursive: true });
    await writeFile(contractFile, JSON.stringify(contract, null, 2) + '\n');
  } else assert.deepEqual(contract, JSON.parse(await readFile(contractFile, 'utf8')), 'Node contract drifted from the reviewed renewal baseline');
  console.log(`RENEW CONTRACT OK: HTTP/WS, CLI exit codes, SQLite, retry/continue, merge snapshot; capture ${path.relative(root, output)}`);
}
