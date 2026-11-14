import { afterEach, describe, expect, test, vi } from 'vitest';

import { api } from '../../web/src/api.js';
import { busUrl } from '../../web/src/ws.js';

afterEach(() => {
  vi.unstubAllGlobals();
});

function okJson(body: unknown): Response {
  return {
    ok: true,
    status: 200,
    statusText: 'OK',
    text: async () => JSON.stringify(body),
  } as unknown as Response;
}

describe('api', () => {
  test('every POST sends JSON including an empty object for bodyless actions', async () => {
    const fetchMock = vi.fn(async () => okJson({ ok: true }));
    vi.stubGlobal('fetch', fetchMock);
    await api.createPlan({ name: 'p', repoPath: 'C:\\repo' });
    await api.createTask({ planId: 'p', agent: 'fake', title: 't', brief: 'hi' });
    await api.wait(['t'], 100);
    await api.retry('t', { note: 'again' });
    for (const action of ['stop', 'takeover', 'markDone', 'merge', 'discard'] as const) await api[action]('t');
    for (const [, init] of fetchMock.mock.calls as unknown as [string, RequestInit][]) {
      expect(init.method).toBe('POST');
      expect(init.headers).toEqual({ 'content-type': 'application/json' });
      expect(() => JSON.parse(init.body as string)).not.toThrow();
    }
    expect((fetchMock.mock.calls as unknown as [string, RequestInit][]).slice(-5).map(([, init]) => init.body)).toEqual(Array(5).fill('{}'));
  });
  test('reads plans with same-origin credentials', async () => {
    const fetchMock = vi.fn(async () => okJson([]));
    vi.stubGlobal('fetch', fetchMock);

    const plans = await api.plans();

    expect(plans).toEqual([]);
    expect(fetchMock).toHaveBeenCalledWith(
      '/api/plans',
      expect.objectContaining({ credentials: 'same-origin' }),
    );
  });

  test('posts JSON actions and parses the response', async () => {
    const fetchMock = vi.fn(async () => okJson({ ok: true }));
    vi.stubGlobal('fetch', fetchMock);

    const result = await api.merge('t-1');

    expect(result).toEqual({ ok: true });
    expect(fetchMock).toHaveBeenCalledWith(
      '/api/tasks/t-1/merge',
      expect.objectContaining({ method: 'POST', credentials: 'same-origin' }),
    );
  });

  test('tolerates an empty action response', async () => {
    vi.stubGlobal(
      'fetch',
      vi.fn(async () => ({
        ok: true,
        status: 200,
        statusText: 'OK',
        text: async () => '',
      })) as unknown as typeof fetch,
    );

    await expect(api.stop('t-1')).resolves.toBeUndefined();
  });

  test('throws with the status when the server rejects a request', async () => {
    vi.stubGlobal(
      'fetch',
      vi.fn(async () => ({
        ok: false,
        status: 404,
        statusText: 'Not Found',
        text: async () => 'task not found',
      })) as unknown as typeof fetch,
    );

    await expect(api.task('t-404')).rejects.toThrow(/404/);
  });

  test('adds query parameters for event tails', async () => {
    const fetchMock = vi.fn(async () => okJson([]));
    vi.stubGlobal('fetch', fetchMock);

    await api.events('r-1', { afterSeq: 4, tail: 50 });

    expect(fetchMock).toHaveBeenCalledWith(
      '/api/runs/r-1/events?afterSeq=4&tail=50',
      expect.objectContaining({ credentials: 'same-origin' }),
    );
  });

  test('reads the agent model list and asks for a refresh when requested', async () => {
    const fetchMock = vi.fn(async () => okJson({ agent: 'codex', defaultModel: null, verified: false, fetchedAt: null, models: [] }));
    vi.stubGlobal('fetch', fetchMock);

    await api.agentModels('codex');
    await api.agentModels('codex', true);

    expect(fetchMock).toHaveBeenNthCalledWith(1, '/api/agents/codex/models', expect.objectContaining({ credentials: 'same-origin' }));
    expect(fetchMock).toHaveBeenNthCalledWith(2, '/api/agents/codex/models?refresh=1', expect.objectContaining({ credentials: 'same-origin' }));
  });

  test('patches one model and encodes the model id', async () => {
    const fetchMock = vi.fn(async () => okJson({ id: 'a/b#c' }));
    vi.stubGlobal('fetch', fetchMock);

    await api.patchAgentModel('opencode', 'a/b#c', { hidden: true });

    expect(fetchMock).toHaveBeenCalledWith(
      '/api/agents/opencode/models/a%2Fb%23c',
      expect.objectContaining({ method: 'PATCH', credentials: 'same-origin' }),
    );
    expect(JSON.parse((fetchMock.mock.calls[0] as unknown as [string, RequestInit])[1].body as string)).toEqual({ hidden: true });
  });

  test('reads per-model usage for a task', async () => {
    const fetchMock = vi.fn(async () => okJson([]));
    vi.stubGlobal('fetch', fetchMock);

    await api.taskModelUsage('t-1');

    expect(fetchMock).toHaveBeenCalledWith('/api/tasks/t-1/model-usage', expect.objectContaining({ credentials: 'same-origin' }));
  });

  test('sends a selected model with a new task and leaves it out otherwise', async () => {
    const fetchMock = vi.fn(async () => okJson({ id: 't' }));
    vi.stubGlobal('fetch', fetchMock);

    await api.createTask({ planId: 'p', agent: 'codex', title: 't', brief: 'b', model: 'gpt-5.1-codex' });
    await api.createTask({ planId: 'p', agent: 'codex', title: 't', brief: 'b' });

    const bodies = (fetchMock.mock.calls as unknown as [string, RequestInit][]).map(([, init]) => JSON.parse(init.body as string));
    expect(bodies[0]).toMatchObject({ model: 'gpt-5.1-codex' });
    expect(bodies[1]).not.toHaveProperty('model');
  });

  test('payloads support new Batch 3 parameters', async () => {
    const fetchMock = vi.fn(async () => okJson({ ok: true }));
    vi.stubGlobal('fetch', fetchMock);

    await api.createPlan({ name: 'p', repoPath: 'C:\\repo', depsMode: 'copy' });
    await api.createTask({
      planId: 'p',
      agent: 'agy',
      title: 't',
      brief: 'b',
      depsMode: 'install',
      timeoutMin: 45,
      allowedReadDirs: ['C:\\docs'],
      retryOnQuota: true,
    });
    await api.retry('t-1', {
      note: 'retry note',
      timeoutMin: 30,
      allowedReadDirs: ['C:\\shared'],
      retryOnQuota: true,
    });
    await api.merge('t-1', { force: true, allowDirtyUnrelated: true });
    await api.wait(['t-1'], 5000, { any: true });

    const calls = fetchMock.mock.calls as unknown as [string, RequestInit][];
    expect(calls).toHaveLength(5);

    expect(JSON.parse(calls[0][1].body as string)).toMatchObject({ depsMode: 'copy' });
    expect(JSON.parse(calls[1][1].body as string)).toMatchObject({
      depsMode: 'install',
      timeoutMin: 45,
      allowedReadDirs: ['C:\\docs'],
      retryOnQuota: true,
    });
    expect(JSON.parse(calls[2][1].body as string)).toMatchObject({
      note: 'retry note',
      timeoutMin: 30,
      allowedReadDirs: ['C:\\shared'],
      retryOnQuota: true,
    });
    expect(JSON.parse(calls[3][1].body as string)).toEqual({ force: true, allowDirtyUnrelated: true });
    expect(JSON.parse(calls[4][1].body as string)).toEqual({ ids: ['t-1'], timeoutMs: 5000, any: true });
  });
});

describe('busUrl', () => {
  test('uses ws for http and wss for https', () => {
    expect(busUrl({ protocol: 'http:', host: '127.0.0.1:4500' })).toBe(
      'ws://127.0.0.1:4500/ws',
    );
    expect(busUrl({ protocol: 'https:', host: 'fleet.local' })).toBe(
      'wss://fleet.local/ws',
    );
  });
});
