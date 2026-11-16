import { readFile } from 'node:fs/promises';
import { expect, test } from 'vitest';
import {
  captureContractV2,
  captureNodeContractV2,
  contractV2File,
  normalizerV2,
} from '../../scripts/renew-contract-v2.mjs';

test('Node wire contract v2 matches the reviewed P0-B reference', async () => {
  const { contract } = await captureNodeContractV2();
  const reference = JSON.parse(await readFile(contractV2File, 'utf8'));
  expect(contract).toEqual(reference);
}, 60_000);

test('Rust wire contract v2 matches sections 1–6 of the reviewed P0-B reference', async () => {
  const { contract } = await captureContractV2('rust');
  const reference = JSON.parse(await readFile(contractV2File, 'utf8'));
  const { dbMaintenance: _ignoredUntilP6, ...expectedSections1To6 } = reference as Record<string, unknown>;
  expect(contract).toEqual(expectedSections1To6);
}, 60_000);

test('contract-v2 normalizer retains null vs zero and aliases v2 ids cleanly', () => {
  const normalize = normalizerV2({ 'C:\\repo v2': '<repo>' });
  const input = {
    costUsd: null,
    measuredUsd: 0,
    revId: 'rv-abc123',
    benchId: 'bs-xyz789',
    termId: 'term-001',
    tokPerSec: 12.3456,
    repo: 'C:\\repo v2\\sub',
  };
  const out = normalize(input) as typeof input;
  expect(out.costUsd).toBeNull();
  expect(out.measuredUsd).toBe(0);
  expect(out.revId).toBe('rv-1');
  expect(out.benchId).toBe('bs-1');
  expect(out.termId).toBe('term-1');
  expect(out.tokPerSec).toBe(12.35);
  expect(out.repo).toBe('<repo>\\sub');
});
