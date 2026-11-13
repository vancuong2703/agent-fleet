import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { afterEach, beforeEach, describe, expect, test } from 'vitest';
import { codexCachedModels } from '../../server/model-list.js';
import { ModelUsageLedger } from '../../server/model-usage.js';

describe('codexCachedModels', () => {
  let dir = '';
  const saved = process.env.CODEX_HOME;
  beforeEach(() => { dir = mkdtempSync(path.join(tmpdir(), 'codex-home-')); process.env.CODEX_HOME = dir; });
  afterEach(() => {
    if (saved === undefined) delete process.env.CODEX_HOME; else process.env.CODEX_HOME = saved;
    rmSync(dir, { recursive: true, force: true });
  });

  test('lists picker models with display names and skips hidden ones', async () => {
    writeFileSync(path.join(dir, 'models_cache.json'), JSON.stringify({ models: [
      { slug: 'gpt-6.1-sol', display_name: 'GPT-6.1-Sol', visibility: 'list' },
      { slug: 'gpt-reserve', display_name: 'GPT-Reserve', visibility: 'hide' },
      { slug: 'gpt-6-luna', visibility: 'list' },
    ] }));
    expect(await codexCachedModels()).toEqual([
      { id: 'gpt-6.1-sol', label: 'GPT-6.1-Sol' },
      { id: 'gpt-6-luna', label: 'gpt-6-luna' },
    ]);
  });

  test('a missing or malformed cache yields no models', async () => {
    expect(await codexCachedModels()).toEqual([]);
    writeFileSync(path.join(dir, 'models_cache.json'), '{not json');
    expect(await codexCachedModels()).toEqual([]);
  });
});

describe('sole configured model takes the unattributed residual', () => {
  test('Codex usage without a model name lands on the configured default', () => {
    const ledger = new ModelUsageLedger();
    ledger.addModel('gpt-6.1-sol', 'configured');
    ledger.addUsage({ kind: 'usage', inputTokens: 1000, outputTokens: 50 });
    const rows = ledger.rows('codex');
    expect(rows).toHaveLength(1);
    expect(rows[0]).toMatchObject({ model: 'gpt-6.1-sol', attribution: 'configured', inputTokens: 1000, outputTokens: 50 });
  });

  test('a reported model keeps the residual as unknown', () => {
    const ledger = new ModelUsageLedger();
    ledger.addModel('gpt-6.1-sol', 'configured');
    ledger.addUsage({ kind: 'usage', model: 'other', inputTokens: 10, outputTokens: 5 });
    ledger.addUsage({ kind: 'usage', inputTokens: 90, outputTokens: 5 });
    expect(ledger.rows('codex').some(row => row.model === null)).toBe(true);
  });
});
