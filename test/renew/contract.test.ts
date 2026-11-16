import { execFile } from 'node:child_process';
import { existsSync } from 'node:fs';
import { mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { expect, test } from 'vitest';
import { git } from '../../server/git.js';
import {
  captureContract,
  contractFile,
  normalizer,
  resolveRustCoreBin,
  resolveSlintUiBin,
  startRustCoreProcess,
} from '../../scripts/renew-contract.mjs';

const root = path.resolve(import.meta.dirname, '..', '..');

function execFileAsync(cmd: string, args: string[], env: NodeJS.ProcessEnv): Promise<{ code: number; stdout: string; stderr: string }> {
  return new Promise((resolve, reject) => {
    execFile(cmd, args, { env, cwd: root, shell: false, windowsHide: true, encoding: 'utf8', timeout: 20_000 }, (error, stdout, stderr) => {
      if (error && typeof error.code !== 'number') return reject(error);
      resolve({ code: typeof error?.code === 'number' ? error.code : 0, stdout, stderr });
    });
  });
}

test('Node wire behavior matches the reviewed renewal reference', async () => {
  const { contract } = await captureContract('node');
  const reference = JSON.parse(await readFile(contractFile, 'utf8'));
  expect(contract).toEqual(reference);
}, 60_000);

test('Rust agent-fleet-core wire behavior matches the reviewed renewal reference', async () => {
  const { contract } = await captureContract('rust');
  const reference = JSON.parse(await readFile(contractFile, 'utf8'));
  expect(contract).toEqual(reference);
}, 60_000);

test('Rust agent-fleet-core enforces single-writer core.lock and drives live AgentFleetSlint smoke', async () => {
  await mkdir(path.join(root, '.tmp'), { recursive: true });
  const directory = await mkdtemp(path.join(root, '.tmp', 'renew rust lock smoke '));
  const repo = path.join(directory, 'repo');
  await mkdir(repo);
  for (const args of [['init', '-b', 'main'], ['config', '--local', 'user.name', 'Lock Smoke'], ['config', '--local', 'user.email', 'lock@example.invalid']]) {
    expect((await git(repo, args)).code).toBe(0);
  }
  await writeFile(path.join(repo, 'README.md'), 'Baseline\n');
  expect((await git(repo, ['add', 'README.md'])).code).toBe(0);
  expect((await git(repo, ['commit', '-m', 'Init'])).code).toBe(0);

  const server = await startRustCoreProcess({ directory, port: 0 });
  const token = (await readFile(path.join(directory, 'token'), 'utf8')).trim();
  try {
    expect(existsSync(path.join(directory, 'core.lock'))).toBe(true);
    expect(existsSync(path.join(directory, 'server.pid'))).toBe(true);
    expect(existsSync(path.join(directory, 'server.json'))).toBe(true);

    // 1. A second writer targeting the same profile must fail immediately.
    const rustBin = await resolveRustCoreBin();
    const second = await execFileAsync(
      rustBin,
      ['--data-dir', directory, '--port', '0', '--print-ready'],
      { ...process.env, FLEET_DATA_DIR: directory },
    );
    expect(second.code).not.toBe(0);
    expect(second.stderr).toMatch(/already locked|core\.lock|live Fleet writer/i);

    // 2. First server remains healthy and can execute a real fake job for Slint --smoke.
    const planResp = await fetch(`${server.base}/api/plans`, {
      method: 'POST',
      headers: { 'x-fleet-token': token, 'content-type': 'application/json' },
      body: JSON.stringify({ name: 'Smoke Plan', repoPath: repo, baseBranch: 'main' }),
    });
    expect(planResp.status).toBe(200);
    const plan = (await planResp.json()) as { id: string };

    const taskResp = await fetch(`${server.base}/api/tasks`, {
      method: 'POST',
      headers: { 'x-fleet-token': token, 'content-type': 'application/json' },
      body: JSON.stringify({ planId: plan.id, agent: 'fake', title: 'Slint Smoke Task', brief: 'Fixture smoke' }),
    });
    expect(taskResp.status).toBe(200);
    const task = (await taskResp.json()) as { id: string };

    const waitResp = await fetch(`${server.base}/api/wait`, {
      method: 'POST',
      headers: { 'x-fleet-token': token, 'content-type': 'application/json' },
      body: JSON.stringify({ ids: [task.id], timeoutMs: 10_000 }),
    });
    expect(waitResp.status).toBe(200);

    // 3. AgentFleetSlint.exe connects to agent-fleet-core via server.json and passes --smoke.
    const slintBin = await resolveSlintUiBin();
    const smoke = await execFileAsync(
      slintBin,
      ['--data-dir', directory, '--smoke'],
      process.env,
    );
    expect(smoke.code).toBe(0);
    expect(smoke.stdout).toMatch(/SMOKE OK: 1 jobs; selected log \d+ bytes/);
  } finally {
    const exitCode = await server.stop(token);
    expect(exitCode).toBe(0);
  }
  expect(existsSync(path.join(directory, 'server.pid'))).toBe(false);
  expect(existsSync(path.join(directory, 'server.json'))).toBe(false);
}, 60_000);

test('renewal comparison preserves null versus zero and error/event semantics', () => {
  const normalize = normalizer({ 'C:\\fixture profile': '<profile>' });
  const value = {
    missing: null, measured: 0, model: null, reasoningEffort: 'off',
    event: { kind: 'usage', inputTokens: 0, outputTokens: 0, costUsd: 0 },
    run: { id: 'r-abc123', startedAt: null, endedAt: 1000, pid: null, durationMs: 0 },
    message: { runId: 'r-abc123', seq: 0, event: { kind: 'error', category: 'quota', text: 'fixture' } },
  };
  const output = normalize(value) as typeof value;
  expect(output.missing).toBeNull(); expect(output.measured).toBe(0);
  expect(output.event).toEqual(value.event);
  expect(output.run.startedAt).toBeNull(); expect(output.run.pid).toBeNull();
  expect(typeof output.run.endedAt).toBe('number');
  expect(output.message.runId).toBe(output.run.id);
  expect(output.message.seq).toBe(0); expect(output.message.event).toEqual(value.message.event);
  expect(output.reasoningEffort).toBe('off');
});
