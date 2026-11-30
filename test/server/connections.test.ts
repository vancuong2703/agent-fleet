import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import type { FastifyInstance } from 'fastify';
import { afterEach, describe, expect, test, vi } from 'vitest';
import type { ConnectionHistoryEntry } from '../../shared/connections.js';
import type { Plan } from '../../shared/types.js';
import { buildServer } from '../../server/api.js';
import { Bus } from '../../server/bus.js';
import type { FleetConfig } from '../../server/config.js';
import { ConnectionRegistry, resolveProjectName } from '../../server/connections.js';
import { files } from '../../server/paths.js';
import { TaskService } from '../../server/service.js';
import { Store } from '../../server/store.js';
import { usageDay } from '../../server/usage-recorder.js';

const tempDirs: string[] = [];

async function makeTempDir(): Promise<string> {
  const dir = await mkdtemp(path.join(os.tmpdir(), 'fleet-conn-'));
  tempDirs.push(dir);
  return dir;
}

afterEach(async () => {
  vi.restoreAllMocks();
  vi.unstubAllEnvs();
  while (tempDirs.length > 0) {
    const dir = tempDirs.pop()!;
    await rm(dir, { recursive: true, force: true });
  }
});

describe('resolveProjectName', () => {
  const plans: Pick<Plan, 'name' | 'repoPath'>[] = [
    { name: 'Agent Fleet', repoPath: 'C:\\code\\agent-fleet' },
    { name: 'Root Plan', repoPath: 'D:/' },
  ];

  test('returns null for null, empty, whitespace, and bare drive/root paths', () => {
    expect(resolveProjectName(null, plans)).toBeNull();
    expect(resolveProjectName('', plans)).toBeNull();
    expect(resolveProjectName('   ', plans)).toBeNull();
    expect(resolveProjectName('C:', plans)).toBeNull();
    expect(resolveProjectName('C:/', plans)).toBeNull();
    expect(resolveProjectName('C:\\', plans)).toBeNull();
    expect(resolveProjectName('/', plans)).toBeNull();
  });

  test('matches plan repoPath case-insensitively and for nested subdirectories', () => {
    expect(resolveProjectName('c:\\code\\agent-fleet', plans)).toBe('agent-fleet');
    expect(resolveProjectName('C:/code/agent-fleet///', plans)).toBe('agent-fleet');
    expect(resolveProjectName('c:/code/agent-fleet/server/api', plans)).toBe('agent-fleet');
    expect(resolveProjectName('d:/nested/folder', plans)).toBe('Root Plan');
  });

  test('extracts project name from worktree paths and falls back to directory basename', () => {
    expect(resolveProjectName('C:\\data\\worktrees\\AGENT-FLEET\\task-1', plans)).toBe('agent-fleet');
    expect(resolveProjectName('/home/user/.fleet/worktrees/other-repo/task-2/src', plans)).toBe('other-repo');
    expect(resolveProjectName('C:\\standalone\\my-workspace\\', plans)).toBe('my-workspace');
  });
});

describe('ConnectionRegistry', () => {
  test('works with zero arguments and records live + history entries', () => {
    const reg = new ConnectionRegistry();
    expect(reg.list()).toEqual([]);
    expect(reg.history()).toEqual([]);
    expect(reg.daily(7)).toHaveLength(7);

    const recorded = reg.record(
      {
        'x-fleet-client-tool': 'codex',
        'x-fleet-client-pid': '4242',
        'x-fleet-client-cwd': encodeURIComponent('C:\\code\\agent-fleet'),
        'x-fleet-client-cmd': encodeURIComponent('fleet status'),
      },
      '/api/status',
      'GET',
      [{ name: 'Fleet', repoPath: 'C:\\code\\agent-fleet' }],
    );

    expect(recorded).toMatchObject({
      toolId: 'codex',
      projectName: 'agent-fleet',
      pid: 4242,
      requestCount: 1,
    });
    expect(reg.history()).toHaveLength(1);
    expect(reg.history()[0]).toMatchObject({
      toolId: 'codex',
      projectName: 'agent-fleet',
      requestCount: 1,
    });
  });

  test('groups sessions within 30m, splits on >30m idle, live PID, session header, cwd, and instance change', () => {
    let clockMs = new Date(2026, 10, 23, 10, 0, 0, 0).getTime();
    const alivePids = new Set<number>([100]);
    const reg = new ConnectionRegistry({
      instanceId: 'inst-1',
      now: () => clockMs,
      isProcessAlive: (pid) => alivePids.has(pid),
    });
    const plans = [{ name: 'Fleet', repoPath: 'C:\\code\\agent-fleet' }];
    const baseHeaders = {
      'x-fleet-client-tool': 'agy',
      'x-fleet-client-cwd': 'C:\\code\\agent-fleet',
    };

    // 1. First request (PID 100, alive)
    reg.record({ ...baseHeaders, 'x-fleet-client-pid': '100', 'x-fleet-client-cmd': 'fleet plans' }, '/api/plans', 'GET', plans);
    expect(reg.history()).toHaveLength(1);

    // 2. Within 30 min, same PID -> reuses entry
    clockMs += 10 * 60_000;
    reg.record({ ...baseHeaders, 'x-fleet-client-pid': '100', 'x-fleet-client-cmd': 'fleet status' }, '/api/status', 'GET', plans);
    expect(reg.history()).toHaveLength(1);
    expect(reg.history()[0]?.requestCount).toBe(2);
    expect(reg.history()[0]?.lastCommand).toBe('fleet status');

    // 3. Different PID while PID 100 is alive -> splits into a new session
    clockMs += 60_000;
    alivePids.add(200);
    reg.record({ ...baseHeaders, 'x-fleet-client-pid': '200', 'x-fleet-client-cmd': 'fleet run' }, '/api/tasks', 'POST', plans);
    expect(reg.history()).toHaveLength(2);

    // 4. Different PID when latest PID (200) is dead -> reuses latest entry
    alivePids.delete(200);
    clockMs += 60_000;
    reg.record({ ...baseHeaders, 'x-fleet-client-pid': '300', 'x-fleet-client-cmd': 'fleet diff' }, '/api/tasks/1/diff', 'GET', plans);
    expect(reg.history()).toHaveLength(2);
    expect(reg.history()[0]?.pid).toBe(300);
    expect(reg.history()[0]?.requestCount).toBe(2);

    // 5. Idle > 30 minutes -> splits into a new session
    clockMs += 31 * 60_000;
    reg.record({ ...baseHeaders, 'x-fleet-client-pid': '300', 'x-fleet-client-cmd': 'fleet wait' }, '/api/wait', 'POST', plans);
    expect(reg.history()).toHaveLength(3);

    // 6. Explicit session header splits from headerless session and from other session keys
    reg.record({ ...baseHeaders, 'x-fleet-client-session': 'sess-a', 'x-fleet-client-cmd': 'fleet a' }, '/api/plans', 'GET', plans);
    reg.record({ ...baseHeaders, 'x-fleet-client-session': 'sess-a', 'x-fleet-client-cmd': 'fleet a2' }, '/api/plans', 'GET', plans);
    reg.record({ ...baseHeaders, 'x-fleet-client-session': 'sess-b', 'x-fleet-client-cmd': 'fleet b' }, '/api/plans', 'GET', plans);
    expect(reg.history()).toHaveLength(5);

    // 7. Different cwd splits into a new session
    reg.record({ 'x-fleet-client-tool': 'agy', 'x-fleet-client-cwd': 'C:\\code\\other', 'x-fleet-client-cmd': 'fleet other' }, '/api/plans', 'GET', plans);
    expect(reg.history()).toHaveLength(6);
  });

  test('enforces 200 history entry cap and handles instance restart split', async () => {
    const dir = await makeTempDir();
    const historyPath = path.join(dir, 'connection-history.json');
    let clockMs = new Date(2026, 10, 23, 12, 0, 0, 0).getTime();

    const reg1 = new ConnectionRegistry({
      historyPath,
      instanceId: 'inst-1',
      now: () => clockMs,
      isProcessAlive: () => false,
    });

    for (let i = 0; i < 205; i += 1) {
      clockMs += 1000;
      reg1.record(
        {
          'x-fleet-client-tool': 'codex',
          'x-fleet-client-cwd': `C:\\repos\\proj-${i}`,
          'x-fleet-client-cmd': `cmd-${i}`,
        },
        '/api/plans',
        'GET',
      );
    }

    expect(reg1.history()).toHaveLength(200);
    expect(reg1.history()[0]?.lastCommand).toBe('cmd-204');

    // Restart with a different instanceId: even same cwd creates a new entry
    const reg2 = new ConnectionRegistry({
      historyPath,
      instanceId: 'inst-2',
      now: () => clockMs + 5000,
      isProcessAlive: () => false,
    });
    expect(reg2.history()).toHaveLength(200);

    reg2.record(
      {
        'x-fleet-client-tool': 'codex',
        'x-fleet-client-cwd': 'C:\\repos\\proj-204',
        'x-fleet-client-cmd': 'cmd-restarted',
      },
      '/api/plans',
      'GET',
    );
    expect(reg2.history()).toHaveLength(200);
    expect(reg2.history()[0]?.lastCommand).toBe('cmd-restarted');
    expect(reg2.history()[0]?.instanceId).toBe('inst-2');
    expect(reg2.history()[1]?.lastCommand).toBe('cmd-204');
  });

  test('ignores corrupt JSON, backfills Slint entries into daily stats, tracks 90-day stats, and clears history', async () => {
    const dir = await makeTempDir();
    const historyPath = path.join(dir, 'connection-history.json');

    // Corrupt JSON does not throw
    await writeFile(historyPath, '{broken json', 'utf8');
    const corruptReg = new ConnectionRegistry({ historyPath, instanceId: 'inst-1' });
    expect(corruptReg.history()).toEqual([]);

    // Slint-format history file (no `daily` field) backfills daily stats
    const baseMs = new Date(2026, 10, 23, 14, 0, 0, 0).getTime();
    const yesterdayMs = baseMs - 86_400_000;
    const veryOldMs = baseMs - 95 * 86_400_000;
    const slintEntries: ConnectionHistoryEntry[] = [
      {
        id: 'ch-slint-1',
        toolId: 'agy',
        toolName: 'Antigravity CLI',
        pid: 111,
        projectName: 'agent-fleet',
        cwd: 'C:\\code\\agent-fleet',
        lastCommand: 'fleet status',
        connectedAt: yesterdayMs - 60_000,
        lastSeenAt: yesterdayMs,
        requestCount: 4,
        instanceId: 'slint-1',
      },
      {
        id: 'ch-slint-old',
        toolId: 'codex',
        toolName: 'Codex CLI',
        pid: 222,
        projectName: 'legacy',
        cwd: 'C:\\code\\legacy',
        lastCommand: 'fleet plans',
        connectedAt: veryOldMs,
        lastSeenAt: veryOldMs,
        requestCount: 3,
        instanceId: 'slint-0',
      },
    ];
    await writeFile(historyPath, JSON.stringify({ version: 1, entries: slintEntries }), 'utf8');

    let clockMs = baseMs;
    const reg = new ConnectionRegistry({
      historyPath,
      instanceId: 'node-1',
      now: () => clockMs,
      isProcessAlive: () => false,
    });

    // Today: 1 session with 2 requests + 1 session of another tool with 1 request
    reg.record(
      { 'x-fleet-client-tool': 'codex', 'x-fleet-client-cwd': 'C:\\code\\agent-fleet', 'x-fleet-client-cmd': 'fleet 1' },
      '/api/plans',
      'GET',
      [{ name: 'Fleet', repoPath: 'C:\\code\\agent-fleet' }],
    );
    clockMs += 60_000;
    reg.record(
      { 'x-fleet-client-tool': 'codex', 'x-fleet-client-cwd': 'C:\\code\\agent-fleet', 'x-fleet-client-cmd': 'fleet 2' },
      '/api/status',
      'GET',
      [{ name: 'Fleet', repoPath: 'C:\\code\\agent-fleet' }],
    );
    reg.record(
      { 'x-fleet-client-tool': 'agy', 'x-fleet-client-cwd': 'C:\\code\\agent-fleet', 'x-fleet-client-cmd': 'fleet 3' },
      '/api/tasks',
      'POST',
      [{ name: 'Fleet', repoPath: 'C:\\code\\agent-fleet' }],
    );

    const daily = reg.daily(3);
    expect(daily).toHaveLength(3);
    expect(daily[0]?.day).toBe(usageDay(baseMs - 2 * 86_400_000));
    expect(daily[0]?.sessions).toBe(0);
    expect(daily[0]?.firstSeenAt).toBeNull();

    // Backfilled yesterday bucket
    expect(daily[1]).toMatchObject({
      day: usageDay(yesterdayMs),
      sessions: 1,
      requests: 4,
      projects: ['agent-fleet'],
    });

    // Today bucket: 2 sessions, 3 requests, sorted tools (codex: 2, agy: 1)
    expect(daily[2]).toMatchObject({
      day: usageDay(baseMs),
      sessions: 2,
      requests: 3,
      projects: ['agent-fleet'],
    });
    expect(daily[2]?.tools.map((tool) => [tool.toolId, tool.sessions, tool.requests])).toEqual([
      ['codex', 1, 2],
      ['agy', 1, 1],
    ]);

    // Older than 90 days bucket pruned
    const daily90 = reg.daily(90);
    expect(daily90.some((row) => row.day === usageDay(veryOldMs))).toBe(false);

    // Clear history wipes memory & disk
    reg.clearHistory();
    expect(reg.list()).toEqual([]);
    expect(reg.history()).toEqual([]);
    expect(reg.daily(3).every((row) => row.sessions === 0 && row.requests === 0)).toBe(true);

    const saved = JSON.parse(await readFile(historyPath, 'utf8')) as { version: number; entries: unknown[]; daily: Record<string, unknown> };
    expect(saved).toEqual({ version: 1, entries: [], daily: {} });
  });
});

describe('Connections HTTP API routes', () => {
  const token = 'abcdef0123456789abcdef0123456789';
  const authHeaders = { 'x-fleet-token': token };

  test('enforces auth, validates query params, resolves projectName from plans, and supports DELETE with cookie & header auth', async () => {
    const dir = await makeTempDir();
    vi.stubEnv('FLEET_DATA_DIR', dir);
    const config: FleetConfig = {
      port: 4500,
      agents: {
        codex: { bin: null, maxParallel: 1, extraArgs: [] },
        qodercli: { bin: null, maxParallel: 1, extraArgs: [] },
        agy: { bin: null, maxParallel: 1, extraArgs: [] },
        opencode: { bin: null, maxParallel: 1, extraArgs: [] },
        dsh: { bin: null, maxParallel: 1, extraArgs: [] },
      },
      maxParallelTotal: 2,
      timeouts: { totalMin: 1, idleMin: 1 },
    };
    await writeFile(files.config(), JSON.stringify(config), 'utf8');
    const store = new Store(files.db());
    store.createPlan({ name: 'Demo Plan', repoPath: 'C:\\repos\\demo-app', baseBranch: 'main' });
    const bus = new Bus();
    const service = new TaskService({ store, bus, config });
    const app: FastifyInstance = buildServer({ service, store, bus, token });

    try {
      // Unauthenticated checks
      expect((await app.inject({ method: 'GET', url: '/api/connections/history' })).statusCode).toBe(401);
      expect((await app.inject({ method: 'GET', url: '/api/connections/daily' })).statusCode).toBe(401);
      expect((await app.inject({ method: 'DELETE', url: '/api/connections/history' })).statusCode).toBe(401);

      // Query validation
      expect((await app.inject({ method: 'GET', url: '/api/connections/history?limit=0', headers: authHeaders })).statusCode).toBe(400);
      expect((await app.inject({ method: 'GET', url: '/api/connections/history?limit=201', headers: authHeaders })).statusCode).toBe(400);
      expect((await app.inject({ method: 'GET', url: '/api/connections/daily?days=0', headers: authHeaders })).statusCode).toBe(400);
      expect((await app.inject({ method: 'GET', url: '/api/connections/daily?days=91', headers: authHeaders })).statusCode).toBe(400);

      // Record client headers from a plan repo subpath
      const recRes = await app.inject({
        method: 'GET',
        url: '/api/plans',
        headers: {
          ...authHeaders,
          'x-fleet-client-tool': 'codex',
          'x-fleet-client-pid': '9876',
          'x-fleet-client-cwd': encodeURIComponent('C:\\repos\\demo-app\\packages\\web'),
          'x-fleet-client-cmd': encodeURIComponent('fleet plans'),
        },
      });
      expect(recRes.statusCode).toBe(200);

      // History reflects resolved projectName and limit=1 works
      const histRes = await app.inject({ method: 'GET', url: '/api/connections/history?limit=1', headers: authHeaders });
      expect(histRes.statusCode).toBe(200);
      const hist = histRes.json<ConnectionHistoryEntry[]>();
      expect(hist).toHaveLength(1);
      expect(hist[0]).toMatchObject({
        toolId: 'codex',
        pid: 9876,
        projectName: 'demo-app',
        lastCommand: 'fleet plans',
      });

      // Daily returns requested window
      const dailyRes = await app.inject({ method: 'GET', url: '/api/connections/daily?days=7', headers: authHeaders });
      expect(dailyRes.statusCode).toBe(200);
      const daily = dailyRes.json<Array<{ day: string; sessions: number; requests: number; projects: string[] }>>();
      expect(daily).toHaveLength(7);
      expect(daily[6]).toMatchObject({
        sessions: 1,
        requests: 1,
        projects: ['demo-app'],
      });

      // Cookie auth DELETE with `{}` JSON body clears history
      const delCookie = await app.inject({
        method: 'DELETE',
        url: '/api/connections/history',
        headers: {
          cookie: `fleet_token=${token}`,
          'content-type': 'application/json',
        },
        payload: {},
      });
      expect(delCookie.statusCode).toBe(200);
      expect(delCookie.json()).toEqual({ ok: true });
      expect((await app.inject({ method: 'GET', url: '/api/connections/history', headers: authHeaders })).json()).toEqual([]);

      // Header auth DELETE with empty body and client headers must NOT re-record the DELETE call
      const delHeader = await app.inject({
        method: 'DELETE',
        url: '/api/connections/history',
        headers: {
          ...authHeaders,
          'x-fleet-client-tool': 'agy',
          'x-fleet-client-cmd': 'fleet clear',
        },
      });
      expect(delHeader.statusCode).toBe(200);
      expect(delHeader.json()).toEqual({ ok: true });
      expect((await app.inject({ method: 'GET', url: '/api/connections/history', headers: authHeaders })).json()).toEqual([]);
    } finally {
      await app.close();
      await service.close();
      store.close();
    }
  });
});
