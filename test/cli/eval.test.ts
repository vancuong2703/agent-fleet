import { execFile } from 'node:child_process';
import { createServer, type Server } from 'node:http';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterEach, beforeEach, expect, test } from 'vitest';

let server: Server; let root: string; let url: string;
let calls: { method: string; url: string; body: unknown }[];
const bin = fileURLToPath(new URL('../../cli/fleet-bin.cjs', import.meta.url));
beforeEach(async () => {
  root = await mkdtemp(path.join(os.tmpdir(), 'fleet-eval-cli-'));
  await writeFile(path.join(root, 'token'), 'test-only-eval-auth');
  calls = [];
  server = createServer(async (req, res) => {
    res.setHeader('content-type', 'application/json');
    if (req.url === '/api/health') { res.end(JSON.stringify({ ok: true, service: 'agent-fleet', instanceId: 'eval-cli-fixture' })); return; }
    let text = ''; for await (const chunk of req) text += chunk;
    const body = text ? JSON.parse(text) : undefined;
    calls.push({ method: req.method!, url: req.url!, body });
    const review = { id: 'rv-one', taskId: 't-one', runId: 'r-one', agent: 'codex', model: 'gpt-6-astra', provider: null, score: null, defects: 0, verdict: 'pass', category: null, note: null, reviewer: 'user', createdAt: 1, ...body };
    const bench = { id: 'bs-one', model: 'gpt-6-astra', benchmark: 'fixture', score: 8, scale: '0-10', source: 'local', measuredAt: 1794355200000, ...body };
    res.end(JSON.stringify(req.url?.includes('/review') ? req.method === 'GET' ? [review] : review : req.url?.endsWith('/import') ? body : req.method === 'GET' ? [bench] : bench));
  });
  await new Promise<void>(resolve => server.listen(0, '127.0.0.1', resolve));
  const addr = server.address(); if (!addr || typeof addr === 'string') throw new Error('Missing port');
  url = `http://127.0.0.1:${addr.port}`;
});
afterEach(async () => {
  await new Promise<void>((resolve, reject) => server.close(e => e ? reject(e) : resolve()));
  const resolved = path.resolve(root);
  if (path.dirname(resolved) !== path.resolve(os.tmpdir()) || !path.basename(resolved).startsWith('fleet-eval-cli-')) throw new Error('Unexpected fixture directory');
  await rm(resolved, { recursive: true, force: true });
});
function cli(...args: string[]): Promise<{ code: number; stdout: string; stderr: string }> {
  return new Promise((resolve, reject) => execFile(process.execPath, [bin, ...args], {
    env: { ...process.env, FLEET_DATA_DIR: root, FLEET_TOKEN_FILE: path.join(root, 'token'), FLEET_SERVER_URL: url, FLEET_SERVER_INSTANCE: 'eval-cli-fixture' },
    encoding: 'utf8', windowsHide: true, timeout: 15_000,
  }, (err, stdout, stderr) => {
    if (err && typeof err.code !== 'number') return reject(err);
    resolve({ code: typeof err?.code === 'number' ? err.code : 0, stdout, stderr });
  }));
}
test('review sends numeric score, defects and explicit run; JSON round trips', async () => {
  const r = await cli('review', 't-one', '--score', '8.5', '--defects', '2', '--verdict', 'partial', '--run', 'r-two', '--category', 'ui', '--note', 'Cần sửa', '--json');
  expect(r.code, r.stderr).toBe(0);
  expect(calls).toEqual([{ method: 'POST', url: '/api/tasks/t-one/review', body: { score: 8.5, defects: 2, verdict: 'partial', category: 'ui', note: 'Cần sửa', runId: 'r-two' } }]);
  expect(JSON.parse(r.stdout)).toMatchObject({ score: 8.5, defects: 2 });
});
test.each([['--score', '11'], ['--score', 'NaN'], ['--defects', '1.5']])('rejects invalid review %s=%s before any API write', async (flag, value) => {
  const r = await cli('review', 't-one', '--verdict', 'pass', flag, value);
  expect(r.code).toBe(1); expect(calls).toEqual([]);
});
test('benchmark carries an explicit published date, source and scale', async () => {
  const r = await cli('bench', 'add', '--model', 'gpt-6-astra', '--benchmark', 'fixture', '--score', '62.4', '--scale', '%', '--source', 'web', '--url', 'https://example.com/results', '--at', '2026-11-01', '--json');
  expect(r.code, r.stderr).toBe(0);
  expect(calls[0]).toMatchObject({ url: '/api/bench-scores', body: { score: 62.4, scale: '%', source: 'web', measuredAt: Date.parse('2026-11-01'), url: 'https://example.com/results' } });
});
test('rejects impossible measurement dates', async () => {
  const r = await cli('bench', 'add', '--model', 'm', '--benchmark', 'b', '--score', '1', '--source', 'web', '--at', '2026-02-30');
  expect(r.code).toBe(1); expect(calls).toEqual([]);
});
test('import posts the entire array once and rejects other JSON shapes', async () => {
  const file = path.join(root, 'bench.json');
  const rows = [{ model: 'm', benchmark: 'fixture', score: 0, source: 'local' }];
  await writeFile(file, JSON.stringify(rows));
  expect((await cli('bench', 'import', file, '--json')).code).toBe(0);
  expect(calls).toEqual([{ method: 'POST', url: '/api/bench-scores/import', body: rows }]);
  calls = []; await writeFile(file, '{}');
  expect((await cli('bench', 'import', file)).code).toBe(1); expect(calls).toEqual([]);
  expect(await readFile(file, 'utf8')).toBe('{}');
});
test('list filters encode model ids safely', async () => {
  expect((await cli('reviews', '--model', 'route/model#high', '--json')).code).toBe(0);
  expect(calls[0].url).toBe('/api/reviews?model=route%2Fmodel%23high');
  expect((await cli('bench', 'list', '--model', 'route/model', '--json')).code).toBe(0);
  expect(calls[1].url).toBe('/api/bench-scores?model=route%2Fmodel');
});
