import { readFile } from 'node:fs/promises';
import { expect, test } from 'vitest';
import { captureNodeContract, contractFile, normalizer } from '../../scripts/renew-contract.mjs';

test('Node wire behavior matches the reviewed renewal reference', async () => {
  const { contract } = await captureNodeContract();
  const reference = JSON.parse(await readFile(contractFile, 'utf8'));
  expect(contract).toEqual(reference);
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
