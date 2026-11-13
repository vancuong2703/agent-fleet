import { existsSync, readFileSync, renameSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { randomUUID } from 'node:crypto';
import { DEFAULT_RANK_WEIGHTS, type ModelPrice, type ModelPrices, type RankWeights } from '../shared/eval.js';
import type { AgentId } from '../shared/types.js';
import { dataDir } from './paths.js';

const AGENT_IDS: readonly AgentId[] = ['codex', 'qodercli', 'agy', 'opencode', 'dsh', 'fake'];

export function emptyPrices(): ModelPrices {
  return { currency: 'USD', models: {}, credits: {}, rankWeights: { ...DEFAULT_RANK_WEIGHTS } };
}

/** Leader-supplied defaults shipped with the app; missing file falls back to empty prices. */
export function defaultPrices(): ModelPrices {
  const file = new URL('../shared/model-prices.json', import.meta.url);
  if (!existsSync(file)) return emptyPrices();
  return validateModelPrices(JSON.parse(readFileSync(file, 'utf8')));
}

export function pricesPath(): string {
  return path.win32.join(dataDir(), 'model-prices.json');
}

/** Local prices win over defaults; a malformed stored file throws instead of being silently replaced. */
export function loadPrices(): ModelPrices {
  const file = pricesPath();
  if (!existsSync(file)) return defaultPrices();
  let parsed: unknown;
  try { parsed = JSON.parse(readFileSync(file, 'utf8')); }
  catch (error) { throw new Error(`model-prices.json is not valid JSON: ${String(error)}`); }
  return validateModelPrices(parsed);
}

/** Atomic validated save: write a temp file in the data dir, then rename over the target. */
export function savePrices(prices: unknown): ModelPrices {
  const validated = validateModelPrices(prices);
  const file = pricesPath();
  const tmp = `${file}.${randomUUID()}.tmp`;
  writeFileSync(tmp, `${JSON.stringify(validated, null, 2)}\n`, 'utf8');
  renameSync(tmp, file);
  return validated;
}

const isRecord = (v: unknown): v is Record<string, unknown> => typeof v === 'object' && v !== null && !Array.isArray(v);
const rate = (v: unknown): v is number | null => v === null || (typeof v === 'number' && Number.isFinite(v) && v >= 0);
const optionalString = (v: unknown): v is string | undefined => v === undefined || typeof v === 'string';

function validatePrice(value: unknown, name: string): ModelPrice {
  if (!isRecord(value)) throw new Error(`price for ${name} must be an object`);
  for (const key of ['input', 'cachedInput', 'output'] as const) {
    if (!rate(value[key])) throw new Error(`price for ${name}: ${key} must be a non-negative number or null`);
  }
  if (value.billing !== undefined && !['api', 'free', 'included'].includes(String(value.billing))) {
    throw new Error(`price for ${name}: billing must be api, free or included`);
  }
  if (!optionalString(value.equivalentOf)) throw new Error(`price for ${name}: equivalentOf must be a string`);
  if (value.aliases !== undefined && (!Array.isArray(value.aliases) || value.aliases.some(a => typeof a !== 'string'))) {
    throw new Error(`price for ${name}: aliases must be an array of strings`);
  }
  if (!optionalString(value.source) || !optionalString(value.note)) throw new Error(`price for ${name}: source/note must be strings`);
  if (value.updatedAt !== undefined && value.updatedAt !== null && typeof value.updatedAt !== 'string') {
    throw new Error(`price for ${name}: updatedAt must be a string or null`);
  }
  if (
    value.userScore !== undefined &&
    value.userScore !== null &&
    (typeof value.userScore !== 'number' || !Number.isFinite(value.userScore) || value.userScore < 0 || value.userScore > 100)
  ) {
    throw new Error(`price for ${name}: userScore must be between 0 and 100 or null`);
  }
  return value as unknown as ModelPrice;
}

function validateWeights(value: unknown): RankWeights {
  if (!isRecord(value)) throw new Error('rankWeights must be an object');
  for (const key of ['review', 'success', 'speed', 'cost'] as const) {
    const w = value[key];
    if (typeof w !== 'number' || !Number.isFinite(w) || w < 0) throw new Error(`rankWeights.${key} must be a non-negative number`);
  }
  if (['review', 'success', 'speed', 'cost'].every(key => value[key] === 0)) throw new Error('rankWeights must include a positive weight');
  return { review: value.review as number, success: value.success as number, speed: value.speed as number, cost: value.cost as number };
}

export function validateModelPrices(value: unknown): ModelPrices {
  if (!isRecord(value)) throw new Error('model prices must be an object');
  if (value.currency !== 'USD') throw new Error('model prices: currency must be USD');
  if (!isRecord(value.models)) throw new Error('model prices: models must be an object');
  const models: Record<string, ModelPrice> = Object.create(null);
  for (const [name, price] of Object.entries(value.models)) models[name] = validatePrice(price, name);
  const owners = new Map(Object.keys(models).map(name => [name, name]));
  for (const [name, price] of Object.entries(models)) {
    for (const alias of price.aliases ?? []) {
      if (!alias.trim() || (owners.has(alias) && owners.get(alias) !== name)) throw new Error(`Ambiguous model alias: ${alias}`);
      owners.set(alias, name);
    }
    const seen = new Set([name]);
    let equivalent = price.equivalentOf;
    while (equivalent !== undefined) {
      if (!Object.hasOwn(models, equivalent)) throw new Error(`Unknown equivalent model: ${equivalent}`);
      if (seen.has(equivalent)) throw new Error(`Cyclic equivalent model: ${name}`);
      seen.add(equivalent); equivalent = models[equivalent].equivalentOf;
    }
  }
  if (!isRecord(value.credits)) throw new Error('model prices: credits must be an object');
  const credits: ModelPrices['credits'] = {};
  for (const [agent, credit] of Object.entries(value.credits)) {
    if (!AGENT_IDS.includes(agent as AgentId)) throw new Error(`model prices: unknown agent ${agent}`);
    if (!isRecord(credit) || !rate(credit.usdPerCredit)) throw new Error(`model prices: credits.${agent}.usdPerCredit must be a non-negative number or null`);
    if (!optionalString(credit.source) || !optionalString(credit.note)) throw new Error(`model prices: credits.${agent} source/note must be strings`);
    if (credit.updatedAt !== undefined && credit.updatedAt !== null && typeof credit.updatedAt !== 'string') {
      throw new Error(`model prices: credits.${agent}.updatedAt must be a string or null`);
    }
    credits[agent as AgentId] = credit as unknown as ModelPrices['credits'][AgentId];
  }
  const rankWeights = value.rankWeights === undefined ? { ...DEFAULT_RANK_WEIGHTS } : validateWeights(value.rankWeights);
  return { currency: 'USD', models, credits, rankWeights };
}
