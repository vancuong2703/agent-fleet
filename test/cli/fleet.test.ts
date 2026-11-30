import { execFile } from 'node:child_process';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:net';
import { createServer as createHttpServer } from 'node:http';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { setTimeout as delay } from 'node:timers/promises';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import { ensureServer } from '../../cli/client.js';
import type { AgyAccountInfo, AgyAccountsRegistryFile } from '../../shared/agy-accounts.js';
import type { GcEntry, Plan, ProbeResult, Run, StoredEvent, SyncResult, Task, TaskResult } from '../../shared/types.js';
import type { BenchScore, EvalResponse, TaskReview } from '../../shared/eval.js';
import type { FleetAgentModelsStatus, FleetStatusResponse } from '../../shared/status.js';
import { git } from '../../server/git.js';
import { makeTempRepo } from '../helpers/repo.js';

const bin = fileURLToPath(new URL('../../cli/fleet-bin.cjs', import.meta.url));
let dataDir: string;
let repo: string;
let port: number;

async function freePort(): Promise<number> {
  const server = createServer();
  await new Promise<void>((resolve, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', resolve);
  });
  const address = server.address();
  if (!address || typeof address === 'string') throw new Error('Expected TCP port');
  await new Promise<void>((resolve, reject) => server.close((error) => error ? reject(error) : resolve()));
  return address.port;
}

function cli(...args: string[]): Promise<{ code: number; stdout: string; stderr: string }> {
  return new Promise((resolve, reject) => {
    execFile(process.execPath, [bin, ...args], {
      env: { ...process.env, FLEET_DATA_DIR: dataDir },
      encoding: 'utf8', shell: false, windowsHide: true, timeout: 20_000,
    }, (error, stdout, stderr) => {
      if (error && typeof error.code !== 'number') return reject(error);
      resolve({ code: typeof error?.code === 'number' ? error.code : 0, stdout, stderr });
    });
  });
}

async function json<T>(...args: string[]): Promise<T> {
  const response = await cli(...args, '--json');
  expect(response.code, response.stderr).toBe(0);
  const parsed: T = JSON.parse(response.stdout);
  expect(response.stdout).toBe(JSON.stringify(parsed, null, 2) + '\n');
  return parsed;
}

async function api<T>(route: string): Promise<T> {
  const token = await readFile(path.join(dataDir, 'token'), 'utf8');
  const response = await fetch(`http://127.0.0.1:${port}${route}`, { headers: { 'x-fleet-token': token.trim() } });
  expect(response.ok).toBe(true);
  return response.json() as Promise<T>;
}

async function createPlan(): Promise<Plan> {
  return json<Plan>('plan', 'create', 'CLI plan', '--repo', repo, '--base', 'main');
}

async function run(brief = 'hi', extra: string[] = []): Promise<Task> {
  const plan = await createPlan();
  return json<Task>('run', '--plan', plan.id, '--agent', 'fake', '--title', 'T3 Toolbar', '--brief-text', brief, ...extra);
}

async function wait(id: string): Promise<TaskResult> {
  const results = await json<TaskResult[]>('wait', id, '--timeout', '10s');
  expect(results).toHaveLength(1);
  return results[0]!;
}

beforeEach(async () => {
  dataDir = await mkdtemp(path.join(os.tmpdir(), 'fleet-cli-data-'));
  repo = await makeTempRepo();
  port = await freePort();
  await writeFile(path.join(dataDir, 'fleet.config.json'), JSON.stringify({
    port, agents: Object.fromEntries(['codex', 'qodercli', 'agy', 'opencode', 'dsh'].map((id) => [id, { bin: null }])),
  }));
}, 10_000);

afterEach(async () => {
  try {
    const pid = Number(await readFile(path.join(dataDir, 'server.pid'), 'utf8'));
    process.kill(pid);
    // Windows termination is asynchronous; wait for SQLite handles to close.
    await delay(100);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== 'ENOENT') throw error;
  } finally {
    // Only remove the two roots created by this test.
    for (const [dir, prefix] of [[dataDir, 'fleet-cli-data-'], [path.dirname(repo), 'agent-fleet repo-']]) {
      const resolved = path.resolve(dir!);
      if (path.dirname(resolved) !== path.resolve(os.tmpdir()) || !path.basename(resolved).startsWith(prefix!)) {
        throw new Error(`Unexpected cleanup path: ${resolved}`);
      }
    }
    await rm(dataDir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
    await rm(path.dirname(repo), { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
  }
}, 15_000);

describe('fleet CLI', { timeout: 30_000 }, () => {
  test('initial health probe allows three seconds before starting another server', async () => {
    vi.stubEnv('FLEET_DATA_DIR', dataDir);
    const timeout = vi.spyOn(AbortSignal, 'timeout');
    vi.spyOn(globalThis, 'fetch').mockResolvedValue(new Response('{"ok":true,"service":"agent-fleet","instanceId":"inst-1"}'));
    try {
      expect(await ensureServer()).toBe(`http://127.0.0.1:${port}`);
      expect(timeout).toHaveBeenCalledExactlyOnceWith(3_000);
    } finally {
      vi.restoreAllMocks();
      vi.unstubAllEnvs();
    }
  });
  test('server stop shuts down the existing server and prints stopped', async () => {
    await createPlan();
    const response = await cli('server', 'stop');
    expect(response.code, response.stderr).toBe(0);
    expect(response.stdout.trim()).toBe('stopped');
    await expect(readFile(path.join(dataDir, 'server.pid'), 'utf8')).rejects.toMatchObject({ code: 'ENOENT' });
    await expect(fetch(`http://127.0.0.1:${port}/api/health`)).rejects.toThrow();
  });
  test('plan create --json returns an id and subsequent commands reuse the server', async () => {
    const plan = await createPlan();
    expect(plan.id).toMatch(/^p-[a-z0-9]{6}$/);
    const pid = await readFile(path.join(dataDir, 'server.pid'), 'utf8');
    expect(await json<Plan[]>('plan', 'list')).toEqual([plan]);
    expect(await readFile(path.join(dataDir, 'server.pid'), 'utf8')).toBe(pid);
  });

  test('run --agent fake --brief-text hi --json returns a task id', async () => {
    const task = await run();
    expect(task.id).toMatch(/^t-[a-z0-9]{6}$/);
    expect(task.agent).toBe('fake');
  });

  test('wait --json returns the raw API result with review status and exit code 0', async () => {
    const task = await run();
    const result = await wait(task.id);
    expect(result.task.status).toBe('review');
    expect(result.run).toMatchObject({ status: 'done', checkPassed: null });
    expect(result.run?.finalMessage).toBe('hi');
    expect(result).toEqual(await api(`/api/tasks/${task.id}`));
  });

  test('leader review and benchmark commands round trip through the real server', async () => {
    const task = await run();
    const result = await wait(task.id);
    const first = await json<TaskReview>('review', task.id, '--run', result.run!.id, '--score', '7', '--defects', '2', '--verdict', 'partial', '--category', 'code');
    const updated = await json<TaskReview>('review', task.id, '--run', result.run!.id, '--score', '9', '--defects', '0', '--verdict', 'pass', '--category', 'code');
    expect(updated.id).toBe(first.id);
    expect((await json<TaskReview[]>('reviews')).filter(r => r.runId === result.run!.id)).toEqual([updated]);
    const local = await json<BenchScore>('bench', 'add', '--model', 'fixture-model', '--benchmark', 'CLI fixture', '--score', '8', '--scale', '0-10', '--source', 'local', '--task', task.id, '--evaluator', 'leader');
    expect(local).toMatchObject({ model: 'fixture-model', score: 8, taskId: task.id, source: 'local' });
    const file = path.join(dataDir, 'published.json');
    await writeFile(file, JSON.stringify([{ model: 'published-only', benchmark: 'Published fixture', score: 62.4, scale: '%', source: 'web', url: 'https://example.com/results', measuredAt: Date.now() }]));
    expect(await json<BenchScore[]>('bench', 'import', file)).toHaveLength(1);
    expect(await json<BenchScore[]>('bench', 'list', '--model', 'published-only')).toHaveLength(1);
    expect((await api<EvalResponse>('/api/eval')).rows.some(r => r.model === 'published-only')).toBe(false);
    expect((await api<EvalResponse>('/api/eval?all=1')).rows.some(r => r.model === 'published-only')).toBe(true);
  });

  test('diff --stat prints fake.txt and --json keeps files and patch', async () => {
    const task = await run();
    await wait(task.id);
    const stat = await cli('diff', task.id, '--stat');
    expect(stat.code, stat.stderr).toBe(0);
    expect(stat.stdout).toContain('fake.txt');
    expect(stat.stdout).toContain('+1');
    expect((await cli('diff', task.id)).stdout).toContain('+fake agent completed');
    expect(await json('diff', task.id, '--stat')).toEqual(await api(`/api/tasks/${task.id}/diff`));
  });

  test('merge prints merged', async () => {
    const task = await run();
    await wait(task.id);
    const response = await cli('merge', task.id);
    expect(response.code, response.stderr).toBe(0);
    expect(response.stdout).toContain('merged');
    expect(await readFile(path.join(repo, 'fake.txt'), 'utf8')).toContain('fake agent completed');
  });

  test('wait on a failed run exits 1, leaves the task in failed status and preserves API JSON', async () => {
    const task = await run('[[fail]] x');
    const response = await cli('wait', task.id, '--json');
    expect(response.code).toBe(1);
    const results: TaskResult[] = JSON.parse(response.stdout);
    expect(results[0]?.task.status).toBe('failed');
    expect(results[0]?.run).toMatchObject({ status: 'failed' });
    expect(response.stdout).toBe(JSON.stringify(results, null, 2) + '\n');
  });

  test('failed checks make wait exit 1 and show a useful human diagnostic', async () => {
    const task = await run('hi', ['--check', 'exit 1']);
    const response = await cli('wait', task.id, '--json');
    expect(response.code).toBe(1);
    const results: TaskResult[] = JSON.parse(response.stdout);
    expect(results[0]?.run).toMatchObject({ status: 'failed', errorCategory: 'check', checkPassed: false });
    const human = await cli('result', task.id);
    expect(human.stdout).toContain('Kiểm tra thất bại');
    expect(human.stdout).toContain(`fleet log ${task.id}`);
    expect((await cli('merge', task.id)).code).toBe(1);
    expect((await cli('merge', task.id, '--force')).code).toBe(0);
  });

  test.each([{ checkPassed: false, errorCategory: null }, { checkPassed: true, errorCategory: 'permission' }])('wait rejects legacy done responses with %j', async (run) => {
    const result = { task: { id: 't-legacy', status: 'done' }, run, files: [] };
    await writeFile(path.join(dataDir, 'token'), 'test-token');
    const server = createHttpServer((request, response) => {
      response.setHeader('content-type', 'application/json');
      response.end(JSON.stringify(request.url === '/api/health' ? { ok: true, service: 'agent-fleet', instanceId: 'inst-1' } : [result]));
    });
    await new Promise<void>((resolve, reject) => { server.once('error', reject); server.listen(port, '127.0.0.1', resolve); });
    try {
      const response = await cli('wait', 't-legacy', '--json');
      expect(response.code).toBe(1);
      expect(JSON.parse(response.stdout)).toEqual([result]);
    } finally {
      await new Promise<void>((resolve, reject) => server.close((error) => error ? reject(error) : resolve()));
    }
  });

  test('list shows one task line with review status, agent, title, check and duration', async () => {
    const task = await run('hi', ['--check', 'exit 0']);
    await wait(task.id);
    const response = await cli('list', '--plan', task.planId, '--status', 'review');
    expect(response.code, response.stderr).toBe(0);
    expect(response.stdout.trim()).toMatch(new RegExp(`^${task.id}  review  fake  T3 Toolbar  \\(check ✓, \\d+s\\)$`));
    expect(await json('list', '--plan', task.planId, '--status', 'failed')).toEqual([]);
    expect(await json('list', '--plan', task.planId, '--status', 'done')).toEqual([]);
  });

  test('UTF-8 brief files preserve quotes, newlines and Vietnamese text', async () => {
    const plan = await createPlan();
    const brief = 'Sửa "lỗi" ở \'đây\'\nDòng 2 — ✓';
    const filename = path.join(dataDir, 'brief with space.md');
    await writeFile(filename, brief, 'utf8');
    const task = await json<Task>('run', '--plan', plan.id, '--agent', 'fake', '--title', 'Brief file', '--brief', filename);
    await wait(task.id);
    const result = await json<TaskResult>('result', task.id);
    expect(result.run?.finalMessage).toBe(brief);
    expect(result).toEqual(await api(`/api/tasks/${task.id}`));
  });

  test('retry forwards note and agent, and discard handles an empty API response', async () => {
    const task = await run();
    await wait(task.id);
    const retry = await json<Run>('retry', task.id, '--agent', 'fake', '--note', 'Sửa tiếp ✓');
    expect(retry).toMatchObject({ attempt: 2, agent: 'fake', note: 'Sửa tiếp ✓' });
    await wait(task.id);
    expect(await json('discard', task.id)).toBeNull();
    expect((await json<TaskResult>('result', task.id)).task.status).toBe('discarded');
  });

  test.each(['0.001m', '0.05s', '0.00001h'])('wait timeout %s returns current state with exit code 1; stop interrupts', async (timeout) => {
    const task = await run('[[hang]] x');
    const response = await cli('wait', task.id, '--timeout', timeout, '--json');
    expect(response.code).toBe(1);
    expect(['running', 'queued']).toContain(JSON.parse(response.stdout)[0].task.status);
    const stopped = await cli('stop', task.id);
    expect(stopped.code, stopped.stderr).toBe(0);
    expect(stopped.stdout).toContain('interrupted');
  });

  test('wait handles multiple ids and logs tail the latest run', async () => {
    const first = await run('first');
    const second = await run('second');
    const results = await json<TaskResult[]>('wait', first.id, second.id, '--timeout', '90s');
    expect(results.map((result) => result.task.status)).toEqual(['review', 'review']);
    const events = await json<StoredEvent[]>('log', first.id, '--tail', '2');
    expect(events).toHaveLength(2);
    expect(events).toEqual(await api(`/api/runs/${results[0]!.run!.id}/events?tail=2`));
    expect((await cli('log', first.id, '--tail', '50')).stdout).toContain('first');
  });

  test('log prints stored warning events', async () => {
    const task = await run('[[hang]] x', ['--timeout', '1s']);
    const waited = await cli('wait', task.id, '--timeout', '10s');
    expect(waited.code).toBe(1);
    const logged = await cli('log', task.id, '--tail', '50');
    expect(logged.code, logged.stderr).toBe(0);
    expect(logged.stdout).toContain('[warning] Cảnh báo:');
  });

  test('log --follow drains the final event and exits when the run stops', async () => {
    const task = await run('[[hang]] x');
    let follower: ReturnType<typeof execFile>;
    let started!: () => void;
    const firstOutput = new Promise<void>((resolve) => { started = resolve; });
    const finished = new Promise<{ code: number; stdout: string; stderr: string }>((resolve) => {
      follower = execFile(process.execPath, [bin, 'log', task.id, '--tail', '1', '--follow'], {
        env: { ...process.env, FLEET_DATA_DIR: dataDir },
        encoding: 'utf8', shell: false, windowsHide: true, timeout: 10_000,
      }, (error, stdout, stderr) => resolve({ code: error ? 1 : 0, stdout, stderr }));
      follower.stdout!.once('data', started);
    });
    try {
      await firstOutput;
      expect((await cli('stop', task.id)).code).toBe(0);
      const response = await finished;
      expect(response.code, response.stderr).toBe(0);
      expect(response.stdout.trim().split(/\r?\n/).at(-1)).toBe('interrupted');
    } finally {
      follower!.kill();
    }
  });

  test('doctor prints raw agent API JSON', async () => {
    expect(await json('doctor')).toEqual(await api('/api/agents'));
    expect((await cli('doctor')).stdout).toContain('opencode');
  });

  test('status and quota commands return live status JSON and formatted human output', async () => {
    const status = await json<FleetStatusResponse>('status');
    const apiStatus = await api<FleetStatusResponse>('/api/status');
    expect(status.agents).toEqual(apiStatus.agents);
    expect(status.startupCheck).toEqual(apiStatus.startupCheck);
    expect(status.agents.map((a) => a.agent)).toEqual(expect.arrayContaining(['codex', 'qodercli', 'agy', 'opencode', 'dsh']));
    expect(status).toMatchObject({
      generatedAt: expect.any(Number),
      startupCheck: expect.objectContaining({ state: expect.any(String) }),
      session: expect.objectContaining({
        startedAt: apiStatus.session.startedAt,
        runCount: expect.any(Number),
        activeRunCount: expect.any(Number),
        uptimeMs: expect.any(Number),
      }),
    });

    const human = await cli('status');
    expect(human.code, human.stderr).toBe(0);
    expect(human.stdout).toContain('Session:');
    for (const id of ['codex', 'qodercli', 'agy', 'opencode', 'dsh']) {
      expect(human.stdout).toContain(id);
    }

    const quotaCodex = await json<FleetStatusResponse>('quota', '--agent', 'codex');
    const apiCodex = await api<FleetStatusResponse>('/api/status?agent=codex');
    expect(quotaCodex.agents).toEqual(apiCodex.agents);
    expect(quotaCodex.agents.map((a) => a.agent)).toEqual(['codex']);
  });

  test('models command returns model catalog JSON with agent and all filters', async () => {
    const allAgents = await json<FleetAgentModelsStatus[]>('models');
    expect(allAgents).toEqual(await api('/api/models'));
    expect(allAgents.map((entry) => entry.agent)).toEqual(expect.arrayContaining(['codex', 'qodercli', 'agy', 'opencode', 'dsh']));

    const codexAll = await json<FleetAgentModelsStatus[]>('models', '--agent', 'codex', '--all');
    expect(codexAll).toEqual(await api('/api/models?agent=codex&all=1'));
    expect(codexAll.map((entry) => entry.agent)).toEqual(['codex']);

    const human = await cli('models', '--agent', 'codex');
    expect(human.code, human.stderr).toBe(0);
    expect(human.stdout).toContain('codex');
  });

  test('merge refusal is a nonzero exit with its raw API response', async () => {
    const task = await run();
    await wait(task.id);
    await writeFile(path.join(repo, 'dirty.txt'), 'keep');
    const response = await cli('merge', task.id, '--json');
    expect(response.code).toBe(1);
    expect(response.stdout).toBe(JSON.stringify({ ok: false, reason: 'dirty' }, null, 2) + '\n');
  });

  test('API errors exit nonzero and JSON errors retain the server shape', async () => {
    const response = await cli('result', 'missing', '--json');
    expect(response.code).toBe(1);
    const body = JSON.parse(response.stdout);
    expect(body).toMatchObject({ error: 'not_found', message: expect.stringContaining('missing') });
    expect(response.stdout).toBe(JSON.stringify(body, null, 2) + '\n');
    expect((await cli('result', 'missing')).stderr).toContain('missing');
  });

  test('agy-accounts --json and --agent agy2 / --account shorthand normalization', async () => {
    const regDir = path.join(dataDir, 'agy-accounts');
    await mkdir(regDir, { recursive: true });
    const registry: AgyAccountsRegistryFile = {
      version: 1,
      updatedAt: Date.now(),
      accounts: [{
        id: 'agy2',
        label: 'Account 2',
        windowsUser: 'agy2_synthetic',
        binPath: process.execPath,
        targetAgyBin: process.execPath,
        userCreated: true,
        agyInstalled: true,
        enabled: true,
        createdAt: Date.now(),
      }],
    };
    await writeFile(path.join(regDir, 'accounts.json'), JSON.stringify(registry), 'utf8');

    const accounts = await json<AgyAccountInfo[]>('agy-accounts');
    expect(accounts.map((a) => ({ id: a.id, isPrimary: a.isPrimary, installed: a.installed }))).toEqual([
      { id: 'agy', isPrimary: true, installed: false },
      { id: 'agy2', isPrimary: false, installed: true },
    ]);

    const humanAccounts = await cli('agy-accounts');
    expect(humanAccounts.code, humanAccounts.stderr).toBe(0);
    expect(humanAccounts.stdout).toContain('agy (primary)');
    expect(humanAccounts.stdout).toContain('agy2');

    const plan = await createPlan();
    const shorthandTask = await json<Task>('run', '--plan', plan.id, '--agent', 'agy2', '--title', 'AGY2 shorthand', '--brief-text', 'hi agy2');
    expect(shorthandTask.agent).toBe('agy');
    expect(shorthandTask.account).toBe('agy2');
    await cli('wait', shorthandTask.id, '--timeout', '5s');

    const listOutput = await cli('list', '--plan', plan.id);
    expect(listOutput.code, listOutput.stderr).toBe(0);
    expect(listOutput.stdout).toContain('agy(agy2)');

    const explicitTask = await json<Task>('run', '--plan', plan.id, '--agent', 'agy', '--account', 'agy2', '--title', 'AGY2 explicit', '--brief-text', 'hi agy2 explicit');
    expect(explicitTask.agent).toBe('agy');
    expect(explicitTask.account).toBe('agy2');
    await cli('wait', explicitTask.id, '--timeout', '5s');

    const badAccount = await cli('run', '--plan', plan.id, '--agent', 'fake', '--account', 'agy2', '--title', 'Bad', '--brief-text', 'x');
    expect(badAccount.code).toBe(1);
  });

  test('run, retry and continue forward --no-retry-on-capacity and --retry-on-capacity only when passed', async () => {
    const requests: Array<{ method: string; url: string; body: Record<string, unknown> | null }> = [];
    await writeFile(path.join(dataDir, 'token'), 'test-token');
    const server = createHttpServer((request, response) => {
      const chunks: Buffer[] = [];
      request.on('data', (chunk) => chunks.push(chunk));
      request.on('end', () => {
        const raw = Buffer.concat(chunks).toString('utf8');
        const body = raw ? (JSON.parse(raw) as Record<string, unknown>) : null;
        requests.push({ method: request.method ?? 'GET', url: request.url ?? '', body });
        response.setHeader('content-type', 'application/json');
        if (request.url === '/api/health') {
          response.end(JSON.stringify({ ok: true, service: 'agent-fleet', instanceId: 'inst-1' }));
        } else if (request.url === '/api/tasks' && request.method === 'POST') {
          response.end(JSON.stringify({
            id: 't-cap1', planId: 'p-1', title: 'Cap', agent: body?.agent ?? 'agy', status: 'queued',
            branch: 'fleet/p-1/t-cap1', worktreePath: 'C:\\wt\\t-cap1', checkCmd: null, createdAt: 1, finishedAt: null,
          }));
        } else if (request.url?.endsWith('/retry') && request.method === 'POST') {
          response.end(JSON.stringify({
            id: 'r-2', taskId: 't-cap1', attempt: 2, agent: 'agy', model: null, brief: 'hi', note: body?.note ?? '',
            status: 'queued', pid: null, exitCode: null, startedAt: null, endedAt: null, durationMs: null,
            checkPassed: null, inputTokens: null, outputTokens: null, costUsd: null, finalMessage: null,
            errorCategory: null, sessionId: null, retryOnCapacity: body?.retryOnCapacity,
          }));
        } else {
          response.statusCode = 404;
          response.end(JSON.stringify({ error: 'not_found', message: 'not found' }));
        }
      });
    });
    await new Promise<void>((resolve, reject) => { server.once('error', reject); server.listen(port, '127.0.0.1', resolve); });
    try {
      await json('run', '--plan', 'p-1', '--agent', 'agy', '--title', 'Cap', '--brief-text', 'hi', '--no-retry-on-capacity');
      await json('run', '--plan', 'p-1', '--agent', 'codex', '--title', 'Codex', '--brief-text', 'hi');
      await json('retry', 't-cap1', '--note', 'try again', '--no-retry-on-capacity');
      await json('continue', 't-cap1', '--note', 'keep going', '--no-retry-on-capacity');
      await json('continue', 't-cap1', '--note', 're-enable', '--retry-on-capacity');

      const postCalls = requests.filter((r) => r.method === 'POST');
      expect(postCalls).toHaveLength(5);
      expect(postCalls[0]!.body).toMatchObject({ agent: 'agy', retryOnCapacity: false });
      expect('retryOnCapacity' in postCalls[1]!.body!).toBe(false);
      expect(postCalls[2]!.body).toMatchObject({ note: 'try again', retryOnCapacity: false });
      expect(postCalls[3]!.body).toMatchObject({ note: 'keep going', retryOnCapacity: false });
      expect(postCalls[4]!.body).toMatchObject({ note: 're-enable', retryOnCapacity: true });
    } finally {
      await new Promise<void>((resolve, reject) => server.close((error) => error ? reject(error) : resolve()));
    }
  });

  test('result, list and log --follow render waiting_capacity status and follow auto-retry attempts', async () => {
    const retryAt = new Date(2026, 10, 23, 14, 25, 9).getTime();
    const pad = (n: number) => String(n).padStart(2, '0');
    const retryDate = new Date(retryAt);
    const expectedClock = `${pad(retryDate.getHours())}:${pad(retryDate.getMinutes())}:${pad(retryDate.getSeconds())}`;

    let followPolls = 0;
    const baseTask: Task = {
      id: 't-cap', planId: 'p-1', title: 'Capacity Task', agent: 'agy', status: 'waiting_capacity',
      branch: 'fleet/p-1/t-cap', worktreePath: 'C:\\wt\\t-cap', checkCmd: null, createdAt: 1, finishedAt: null,
      capacityRetryCount: 1, capacityMaxRetries: 3, capacityRetryAt: retryAt, capacityReason: '503 Model capacity exhausted',
    };
    const run1: Run = {
      id: 'r-1', taskId: 't-cap', attempt: 1, agent: 'agy', model: 'gemini-3-pro', brief: 'hi', note: null,
      status: 'failed', pid: null, exitCode: 1, startedAt: 10, endedAt: 1010, durationMs: 1000,
      checkPassed: null, inputTokens: 0, outputTokens: 0, costUsd: null, finalMessage: null,
      errorCategory: 'capacity', sessionId: null,
    };
    const run2: Run = {
      id: 'r-2', taskId: 't-cap', attempt: 2, agent: 'agy', model: 'gemini-3-pro', brief: 'hi', note: 'auto capacity retry',
      status: 'done', pid: null, exitCode: 0, startedAt: 2000, endedAt: 3000, durationMs: 1000,
      checkPassed: true, inputTokens: 10, outputTokens: 20, costUsd: null, finalMessage: 'Attempt 2 succeeded',
      errorCategory: null, sessionId: null,
    };

    await writeFile(path.join(dataDir, 'token'), 'test-token');
    const server = createHttpServer((request, response) => {
      response.setHeader('content-type', 'application/json');
      const url = request.url ?? '';
      if (url === '/api/health') {
        response.end(JSON.stringify({ ok: true, service: 'agent-fleet', instanceId: 'inst-1' }));
        return;
      }
      if (url === '/api/tasks' || url.startsWith('/api/tasks?')) {
        response.end(JSON.stringify([baseTask]));
        return;
      }
      if (url === '/api/tasks/t-cap') {
        const transitioned = followPolls >= 2;
        const currentTask: Task = transitioned ? { ...baseTask, status: 'review', finishedAt: 3000 } : baseTask;
        const currentRun = transitioned ? run2 : run1;
        response.end(JSON.stringify({ task: currentTask, run: currentRun, files: [] }));
        return;
      }
      if (url === '/api/tasks/t-cap/runs') {
        followPolls += 1;
        const runs = followPolls >= 2 ? [run1, run2] : [run1];
        response.end(JSON.stringify(runs));
        return;
      }
      if (url.startsWith('/api/runs/r-1/events')) {
        const isAfter = url.includes('afterSeq=');
        const evs: StoredEvent[] = isAfter ? [] : [{ runId: 'r-1', seq: 1, ts: 100, event: { kind: 'error', text: '503 capacity', category: 'capacity' } }];
        response.end(JSON.stringify(evs));
        return;
      }
      if (url.startsWith('/api/runs/r-2/events')) {
        const afterZero = url.includes('afterSeq=0');
        const evs: StoredEvent[] = afterZero ? [
          { runId: 'r-2', seq: 1, ts: 2100, event: { kind: 'message', text: 'Attempt 2 succeeded' } },
          { runId: 'r-2', seq: 2, ts: 3000, event: { kind: 'status', status: 'done' } },
        ] : [];
        response.end(JSON.stringify(evs));
        return;
      }
      response.statusCode = 404;
      response.end(JSON.stringify({ error: 'not_found', message: 'not found' }));
    });
    await new Promise<void>((resolve, reject) => { server.once('error', reject); server.listen(port, '127.0.0.1', resolve); });
    try {
      const listed = await cli('list');
      expect(listed.code, listed.stderr).toBe(0);
      expect(listed.stdout).toContain(`Chờ chỗ (1/3 · thử lại ${expectedClock})`);
      expect(listed.stdout).not.toContain('failed');
      expect(listed.stdout).not.toContain('error capacity');

      const resultOut = await cli('result', 't-cap');
      expect(resultOut.code, resultOut.stderr).toBe(0);
      expect(resultOut.stdout).toContain(`Chờ chỗ (1/3), thử lại lúc ${expectedClock}`);
      expect(resultOut.stdout).toContain('503 Model capacity exhausted');
      expect(resultOut.stdout).toContain('fleet log t-cap');

      followPolls = 0;
      const logFollow = await cli('log', 't-cap', '--follow');
      expect(logFollow.code, logFollow.stderr).toBe(0);
      expect(logFollow.stdout).toContain(`Chờ chỗ (1/3, thử lại lúc ${expectedClock}) — 503 Model capacity exhausted`);
      expect(logFollow.stdout).toContain('--- Attempt 2 ---');
      expect(logFollow.stdout).toContain('Attempt 2 succeeded');
    } finally {
      await new Promise<void>((resolve, reject) => server.close((error) => error ? reject(error) : resolve()));
    }
  });

  test('sync and gc commands dry-run, apply, and reject invalid older durations', async () => {
    const plan = await createPlan();
    const t1 = await json<Task>('run', '--plan', plan.id, '--agent', 'fake', '--title', 'Merged branch', '--brief-text', 'one');
    const t2 = await json<Task>('run', '--plan', plan.id, '--agent', 'fake', '--title', 'Unmerged branch', '--brief-text', 'two');
    await wait(t1.id);
    await wait(t2.id);

    await writeFile(path.join(t2.worktreePath, 'unmerged.txt'), 'unmerged\n');
    expect((await git(t2.worktreePath, ['add', '-A'])).code).toBe(0);
    expect((await git(t2.worktreePath, ['commit', '-m', 'unmerged work'])).code).toBe(0);
    expect((await git(repo, ['merge', '--ff-only', t1.branch])).code).toBe(0);

    const syncDry = await cli('sync', '--plan', plan.id);
    expect(syncDry.code, syncDry.stderr).toBe(0);
    expect(syncDry.stdout).toContain(`${t1.id}  ancestor  would mark`);
    expect(syncDry.stdout).toContain(`${t2.id}  no  kept`);

    const syncApplied = await json<SyncResult[]>('sync', '--plan', plan.id, '--apply');
    expect(syncApplied).toEqual([
      { taskId: t1.id, branch: t1.branch, verdict: 'ancestor', marked: true },
      { taskId: t2.id, branch: t2.branch, verdict: 'no', marked: false },
    ]);

    const badGc = await cli('gc', '--plan', plan.id, '--older', 'invalid');
    expect(badGc.code).toBe(1);
    expect(badGc.stderr).toContain('Invalid duration');

    const gcDry = await cli('gc', '--plan', plan.id, '--older', '0m');
    expect(gcDry.code, gcDry.stderr).toBe(0);
    expect(gcDry.stdout).toContain(`${t1.id}  would_remove  ${t1.worktreePath}`);

    const gcApplied = await json<GcEntry[]>('gc', '--plan', plan.id, '--older', '0m', '--apply');
    expect(gcApplied).toEqual([
      { taskId: t1.id, path: t1.worktreePath, action: 'removed' },
    ]);
  });

  test('probe command verifies fake agent', async () => {
    const humanOk = await cli('probe', '--repo', repo, '--agent', 'fake');
    expect(humanOk.code, humanOk.stderr).toBe(0);
    expect(humanOk.stdout).toMatch(/^ok  t-[a-z0-9]+  cwdMatches=true  commandRan=true  checkPassed=true/);

    const jsonOk = await json<ProbeResult>('probe', '--repo', repo, '--agent', 'fake');
    expect(jsonOk).toMatchObject({
      ok: true,
      cwdMatches: true,
      commandRan: true,
      checkPassed: true,
    });
  });

  test('probe command exits 1 when API returns ok: false', async () => {
    await writeFile(path.join(dataDir, 'token'), 'test-token');
    const server = createHttpServer((request, response) => {
      response.setHeader('content-type', 'application/json');
      if (request.url === '/api/health') {
        response.end(JSON.stringify({ ok: true, service: 'agent-fleet', instanceId: 'inst-1' }));
        return;
      }
      if (request.url === '/api/probe' && request.method === 'POST') {
        const failedProbe: ProbeResult = {
          taskId: 't-probe-fail',
          ok: false,
          cwdMatches: false,
          commandRan: false,
          checkPassed: false,
          reportedModel: null,
          detail: 'probe did not produce .fleet/probe.json',
        };
        response.end(JSON.stringify(failedProbe));
        return;
      }
      response.statusCode = 404;
      response.end(JSON.stringify({ error: 'not_found', message: 'not found' }));
    });
    await new Promise<void>((resolve, reject) => { server.once('error', reject); server.listen(port, '127.0.0.1', resolve); });
    try {
      const failed = await cli('probe', '--repo', repo, '--agent', 'fake');
      expect(failed.code).toBe(1);
      expect(failed.stdout).toContain('failed  t-probe-fail  cwdMatches=false  commandRan=false  checkPassed=false');
    } finally {
      await new Promise<void>((resolve, reject) => server.close((error) => error ? reject(error) : resolve()));
    }
  });

  test('run requires exactly one brief source and invalid durations fail', async () => {
    const plan = await createPlan();
    const args = ['run', '--plan', plan.id, '--agent', 'fake', '--title', 'Invalid'];
    expect((await cli(...args)).code).toBe(1);
    expect((await cli(...args, '--brief', 'missing', '--brief-text', 'x')).code).toBe(1);
    expect((await cli('wait', 'missing', '--timeout', 'oops')).code).toBe(1);
    expect(await json('list')).toEqual([]);
  });
});
