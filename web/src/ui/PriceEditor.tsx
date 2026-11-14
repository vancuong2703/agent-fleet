import { useEffect, useMemo, useRef, useState } from 'react';
import type { AgentId } from '../../../shared/types.js';
import type { EvalRow, EvalTokens, ModelPrice, ModelPrices } from '../../../shared/eval.js';
import { canonicalModel, estimateMarketCost, hasConfiguredPrice, isGenericModelName, resolveMarketPrice } from '../../../shared/eval.js';
import { formatUsd } from './usage-report.js';

/** Empty means "unknown", which must stay null rather than become a free zero. */
export function parsePriceField(text: string): number | null {
  const trimmed = text.trim();
  if (trimmed === '') return null;
  const value = Number(trimmed);
  if (!Number.isFinite(value) || value < 0) throw new Error('Giá phải ≥ 0');
  return value;
}

/** Blank stays null; valid 0..100 scores round to one decimal place. */
export function parseUserScoreField(text: string): number | null {
  const trimmed = text.trim();
  if (trimmed === '') return null;
  const value = Number(trimmed);
  if (!Number.isFinite(value) || value < 0 || value > 100) throw new Error('Điểm phải từ 0 đến 100');
  return Math.round(value * 10) / 10;
}

const today = (): string => new Date().toISOString().slice(0, 10);

/** Patch one model price while keeping aliases, equivalentOf, source and userScore intact. */
export function upsertModelPrice(
  prices: ModelPrices,
  key: string,
  patch: Partial<Pick<ModelPrice, 'input' | 'cachedInput' | 'output' | 'billing' | 'note' | 'userScore'>>,
): ModelPrices {
  const existing = prices.models[key] ?? { input: null, cachedInput: null, output: null };
  return {
    ...prices,
    models: { ...prices.models, [key]: { ...existing, ...patch, billing: 'api', updatedAt: today() } },
  };
}

/**
 * Map `aliasId` onto `targetKey`, merging any aliases from `prices.models[aliasId]`
 * and rewriting `equivalentOf` references so no ambiguous or dangling links remain.
 */
export function assignModelAlias(prices: ModelPrices, aliasId: string, targetKey: string): ModelPrices {
  const alias = aliasId.trim();
  if (!alias || alias === targetKey || !Object.hasOwn(prices.models, targetKey)) return prices;
  const sourceEntry = Object.hasOwn(prices.models, alias) ? prices.models[alias] : undefined;
  const absorbed = new Set<string>([alias, ...(sourceEntry?.aliases ?? [])].map(s => s.trim()).filter(Boolean));
  absorbed.delete(targetKey);

  const nextModels: Record<string, ModelPrice> = {};
  for (const [key, price] of Object.entries(prices.models)) {
    if (key === alias) continue;
    let updated: ModelPrice = { ...price };
    if (updated.equivalentOf === alias) {
      if (key === targetKey) delete updated.equivalentOf;
      else updated.equivalentOf = targetKey;
    }
    if (key !== targetKey && updated.aliases?.some(item => absorbed.has(item))) {
      const remaining = updated.aliases.filter(item => !absorbed.has(item));
      if (remaining.length > 0) updated.aliases = remaining;
      else delete updated.aliases;
    }
    nextModels[key] = updated;
  }

  const target = nextModels[targetKey]!;
  const mergedAliases: string[] = [];
  const seen = new Set<string>();
  for (const candidate of [...(target.aliases ?? []), ...absorbed]) {
    if (!candidate || candidate === targetKey || Object.hasOwn(nextModels, candidate) || seen.has(candidate)) continue;
    seen.add(candidate);
    mergedAliases.push(candidate);
  }
  nextModels[targetKey] = mergedAliases.length > 0
    ? { ...target, aliases: mergedAliases, updatedAt: today() }
    : { ...target, updatedAt: today() };

  return { ...prices, models: nextModels };
}

/** Remove one alias from `modelKey`. */
export function removeModelAlias(prices: ModelPrices, modelKey: string, alias: string): ModelPrices {
  if (!Object.hasOwn(prices.models, modelKey)) return prices;
  const existing = prices.models[modelKey]!;
  const current = existing.aliases ?? [];
  if (!current.includes(alias)) return prices;
  const filtered = current.filter(item => item !== alias);
  const nextEntry: ModelPrice = { ...existing, updatedAt: today() };
  if (filtered.length > 0) nextEntry.aliases = filtered;
  else delete nextEntry.aliases;
  return { ...prices, models: { ...prices.models, [modelKey]: nextEntry } };
}

/**
 * Create a new model entry in `prices.models` (or reuse an existing entry) and
 * optionally attach `aliasToMap` as an alias pointing to `newKey`.
 */
export function createModelEntry(
  prices: ModelPrices,
  newKey: string,
  initial: Partial<ModelPrice> = {},
  aliasToMap?: string | null,
): ModelPrices {
  const key = newKey.trim();
  if (!key) return prices;

  let next = prices;
  if (!Object.hasOwn(next.models, key)) {
    const cleanedModels: Record<string, ModelPrice> = {};
    for (const [existingKey, price] of Object.entries(next.models)) {
      if (price.aliases?.includes(key)) {
        const filtered = price.aliases.filter(item => item !== key);
        const copy: ModelPrice = { ...price };
        if (filtered.length > 0) copy.aliases = filtered;
        else delete copy.aliases;
        cleanedModels[existingKey] = copy;
      } else {
        cleanedModels[existingKey] = price;
      }
    }
    const created: ModelPrice = {
      input: initial.input ?? null,
      cachedInput: initial.cachedInput ?? null,
      output: initial.output ?? null,
      billing: 'api',
      userScore: initial.userScore ?? null,
      updatedAt: today(),
    };
    if (initial.note !== undefined) created.note = initial.note;
    if (initial.source !== undefined) created.source = initial.source;
    if (initial.equivalentOf !== undefined) created.equivalentOf = initial.equivalentOf;
    if (initial.aliases !== undefined) created.aliases = initial.aliases.filter(a => a.trim() && a !== key);
    next = { ...next, models: { ...cleanedModels, [key]: created } };
  }

  const alias = aliasToMap?.trim();
  if (alias && alias !== key) {
    next = assignModelAlias(next, alias, key);
  }
  return next;
}

/**
 * Rename `oldKey` to `newKey` in `prices.models`, preserving rates/metadata,
 * merging any existing `newKey` entry, keeping `oldKey` in `aliases`, and updating `equivalentOf` links.
 */
export function renameModelKey(prices: ModelPrices, oldKey: string, newKey: string): ModelPrices {
  const to = newKey.trim();
  if (!to || to === oldKey || !Object.hasOwn(prices.models, oldKey)) return prices;
  const oldEntry = prices.models[oldKey]!;
  const existingTarget = Object.hasOwn(prices.models, to) ? prices.models[to] : undefined;

  const nextModels: Record<string, ModelPrice> = {};
  for (const [key, price] of Object.entries(prices.models)) {
    if (key === oldKey || key === to) continue;
    const updated: ModelPrice = { ...price };
    if (updated.equivalentOf === oldKey) updated.equivalentOf = to;
    if (updated.aliases?.includes(to)) {
      const remaining = updated.aliases.filter(item => item !== to);
      if (remaining.length > 0) updated.aliases = remaining;
      else delete updated.aliases;
    }
    nextModels[key] = updated;
  }

  const merged: ModelPrice = {
    input: oldEntry.input ?? existingTarget?.input ?? null,
    cachedInput: oldEntry.cachedInput ?? existingTarget?.cachedInput ?? null,
    output: oldEntry.output ?? existingTarget?.output ?? null,
    userScore: oldEntry.userScore ?? existingTarget?.userScore ?? null,
    updatedAt: today(),
  };
  const billing = oldEntry.billing ?? existingTarget?.billing;
  if (billing !== undefined) merged.billing = billing;
  const note = oldEntry.note ?? existingTarget?.note;
  if (note !== undefined) merged.note = note;
  const source = oldEntry.source ?? existingTarget?.source;
  if (source !== undefined) merged.source = source;

  const eq = [oldEntry.equivalentOf, existingTarget?.equivalentOf].find(
    candidate => candidate !== undefined && candidate !== oldKey && candidate !== to,
  );
  if (eq !== undefined) merged.equivalentOf = eq;

  const mergedAliases: string[] = [];
  const seen = new Set<string>();
  for (const raw of [...(existingTarget?.aliases ?? []), ...(oldEntry.aliases ?? []), oldKey]) {
    const candidate = raw.trim();
    if (!candidate || candidate === to || Object.hasOwn(nextModels, candidate) || seen.has(candidate)) continue;
    seen.add(candidate);
    mergedAliases.push(candidate);
  }
  if (mergedAliases.length > 0) merged.aliases = mergedAliases;

  nextModels[to] = merged;
  return { ...prices, models: nextModels };
}

export interface MappedModelUsage {
  key: string;
  runs: number;
  tokens: EvalTokens;
  agents: AgentId[];
  totalCostUsd: number | null;
  pricedRows: number;
  totalRows: number;
}

export interface UnmappedModelUsage {
  aliasId: string;
  displayName: string;
  isGeneric: boolean;
  agents: AgentId[];
  runs: number;
  tokens: EvalTokens;
}

export interface UsageAggregation {
  byModel: Record<string, MappedModelUsage>;
  unmapped: UnmappedModelUsage[];
  totalTokens: number | null;
  totalCostUsd: number | null;
}

const addKnown = (a: number | null, b: number | null): number | null => a === null && b === null ? null : (a ?? 0) + (b ?? 0);
const addTokens = (a: EvalTokens, b: EvalTokens): EvalTokens => ({
  input: addKnown(a.input, b.input),
  cached: addKnown(a.cached, b.cached),
  output: addKnown(a.output, b.output),
  total: addKnown(a.total, b.total),
});
const emptyTokens = (): EvalTokens => ({ input: null, cached: null, output: null, total: null });

function formatTokens(value: number | null | undefined): string {
  if (typeof value !== 'number' || !Number.isFinite(value)) return '—';
  if (value >= 1e9) return `${+(value / 1e9).toFixed(2)}B`;
  if (value >= 1e6) return `${+(value / 1e6).toFixed(2)}M`;
  if (value >= 1e3) return `${+(value / 1e3).toFixed(1)}k`;
  return String(Math.round(value));
}

const AGENT_LABELS: Record<string, string> = {
  codex: 'Codex',
  qodercli: 'Qoder',
  agy: 'Antigravity',
  opencode: 'OpenCode',
  dsh: 'DSH',
  fake: 'Test agent',
};

/**
 * Group evaluation usage across all sources by canonical price key, computing live
 * market cost per row and collecting unmapped / generic models separately.
 */
export function aggregateUsageByModel(evalRows: readonly EvalRow[], prices: ModelPrices): UsageAggregation {
  const byModel: Record<string, MappedModelUsage> = {};
  const unmappedMap = new Map<string, UnmappedModelUsage>();
  let totalTokens: number | null = null;
  let costSum = 0;
  let anyCost = false;

  for (const row of evalRows) {
    totalTokens = addKnown(totalTokens, row.tokens.total);
    const resolvedKey = canonicalModel(row.priceKey ?? row.model, prices, row.agent);
    const rowAgents = row.agents?.length ? row.agents : row.agent ? [row.agent] : [];
    if (Object.hasOwn(prices.models, resolvedKey) && !isGenericModelName(resolvedKey)) {
      let bucket = byModel[resolvedKey];
      if (!bucket) {
        bucket = {
          key: resolvedKey,
          runs: 0,
          tokens: emptyTokens(),
          agents: [],
          totalCostUsd: null,
          pricedRows: 0,
          totalRows: 0,
        };
        byModel[resolvedKey] = bucket;
      }
      bucket.runs += row.runs;
      bucket.tokens = addTokens(bucket.tokens, row.tokens);
      bucket.totalRows += 1;
      for (const agent of rowAgents) {
        if (!bucket.agents.includes(agent)) bucket.agents.push(agent);
      }
      const rowCost = estimateMarketCost(row.tokens, resolvedKey, prices, row.agent);
      if (rowCost !== null) {
        bucket.totalCostUsd = (bucket.totalCostUsd ?? 0) + rowCost;
        bucket.pricedRows += 1;
        costSum += rowCost;
        anyCost = true;
      }
      continue;
    }

    const generic = isGenericModelName(row.model);
    const aliasId = generic && row.agent ? `${row.agent}:${row.model}` : row.model;
    let bucket = unmappedMap.get(aliasId);
    if (!bucket) {
      bucket = {
        aliasId,
        displayName: row.model,
        isGeneric: generic,
        agents: [],
        runs: 0,
        tokens: emptyTokens(),
      };
      unmappedMap.set(aliasId, bucket);
    }
    bucket.runs += row.runs;
    bucket.tokens = addTokens(bucket.tokens, row.tokens);
    for (const agent of rowAgents) {
      if (!bucket.agents.includes(agent)) bucket.agents.push(agent);
    }
  }

  return {
    byModel,
    unmapped: [...unmappedMap.values()],
    totalTokens,
    totalCostUsd: anyCost ? costSum : null,
  };
}

type RateField = 'input' | 'cachedInput' | 'output';

interface Draft {
  key: string;
  input: string;
  cachedInput: string;
  output: string;
  userScore: string;
  note: string;
  aliases: string[];
  equivalentOf?: string;
}

const text = (value: number | null | undefined): string => typeof value === 'number' && Number.isFinite(value) ? String(value) : '';
const isUnpricedGenericKey = (key: string, price: ModelPrice | undefined): boolean =>
  isGenericModelName(key) && !hasConfiguredPrice(price);

function rateSummaryOf(key: string, prices: ModelPrices): string | null {
  const price = resolveMarketPrice(key, prices) ?? prices.models[key];
  if (!price) return null;
  const rates = [price.input, price.cachedInput, price.output];
  if (!rates.some(rate => typeof rate === 'number' && Number.isFinite(rate))) return null;
  return rates.map(rate => typeof rate === 'number' && Number.isFinite(rate) ? String(rate) : '—').join(' / ');
}

function draftOf(key: string, price: ModelPrice | undefined, prices: ModelPrices): Draft {
  const rates = resolveMarketPrice(key, prices);
  return {
    key,
    input: text(rates?.input),
    cachedInput: text(rates?.cachedInput),
    output: text(rates?.output),
    userScore: text(price?.userScore),
    note: price?.note ?? '',
    aliases: price?.aliases ?? [],
    equivalentOf: price?.equivalentOf,
  };
}

export interface PriceEditorProps {
  value: ModelPrices;
  onChange: (next: ModelPrices) => void;
  focusKey?: string | null;
  language: string;
  /** Save stays disabled while an inline rate or score error is visible. */
  onValidityChange?: (valid: boolean) => void;
  evalRows?: EvalRow[];
}

/** Unified 5-column Model Price & Evaluation Table. */
export function PriceEditor({ value, onChange, focusKey, language, onValidityChange, evalRows = [] }: PriceEditorProps) {
  const vi = language === 'vi';
  const [drafts, setDrafts] = useState<Draft[]>(() =>
    Object.entries(value.models)
      .filter(([key, price]) => !isUnpricedGenericKey(key, price))
      .map(([key, price]) => draftOf(key, price, value)),
  );
  const [errors, setErrors] = useState<Record<string, string>>({});
  const [query, setQuery] = useState('');
  const [newKey, setNewKey] = useState('');
  const [openPopover, setOpenPopover] = useState<string | null>(null);
  const [genericNames, setGenericNames] = useState<Record<string, string>>({});
  const [unmappedErrors, setUnmappedErrors] = useState<Record<string, string>>({});
  const [renamingKey, setRenamingKey] = useState<string | null>(null);
  const [renameDraft, setRenameDraft] = useState('');
  const [renameError, setRenameError] = useState<string | null>(null);
  const refs = useRef<Record<string, HTMLInputElement | null>>({});
  const unmappedRefs = useRef<Record<string, HTMLInputElement | HTMLButtonElement | null>>({});
  const lastEmittedRef = useRef<ModelPrices | null>(null);

  const emitChange = (next: ModelPrices): void => {
    lastEmittedRef.current = next;
    onChange(next);
  };

  useEffect(() => {
    const isSelfEdit = value === lastEmittedRef.current;
    setDrafts(prev => {
      const byKey = new Map(prev.map(item => [item.key, item]));
      return Object.entries(value.models)
        .filter(([key, price]) => !isUnpricedGenericKey(key, price))
        .map(([key, price]) => {
          const existing = byKey.get(key);
          if (isSelfEdit && existing) {
            return {
              ...existing,
              aliases: price.aliases ?? [],
              equivalentOf: price.equivalentOf,
            };
          }
          return draftOf(key, price, value);
        });
    });
    if (renamingKey && !Object.hasOwn(value.models, renamingKey)) {
      setRenamingKey(null);
      setRenameError(null);
    }
    setErrors(current => {
      let changed = false;
      const next: Record<string, string> = {};
      for (const [errKey, errMsg] of Object.entries(current)) {
        if (errKey === 'new') { next[errKey] = errMsg; continue; }
        const dot = errKey.lastIndexOf('.');
        const modelKey = dot > 0 ? errKey.slice(0, dot) : errKey;
        if (Object.hasOwn(value.models, modelKey)) next[errKey] = errMsg;
        else changed = true;
      }
      return changed ? next : current;
    });
  }, [value]);

  useEffect(() => {
    onValidityChange?.(Object.keys(errors).every(key => key === 'new'));
  }, [errors, onValidityChange]);

  useEffect(() => {
    if (!focusKey) return;
    const input = refs.current[focusKey] ?? unmappedRefs.current[focusKey];
    if (!input) return;
    input.scrollIntoView({ block: 'nearest' });
    input.focus({ preventScroll: true });
  }, [focusKey]);

  useEffect(() => {
    if (!openPopover) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.stopPropagation();
        setOpenPopover(null);
      }
    };
    const onPointerDown = (event: MouseEvent) => {
      const target = event.target as HTMLElement | null;
      if (target?.closest('.eval-price-map-wrap')) return;
      setOpenPopover(null);
    };
    document.addEventListener('keydown', onKeyDown, true);
    document.addEventListener('mousedown', onPointerDown);
    return () => {
      document.removeEventListener('keydown', onKeyDown, true);
      document.removeEventListener('mousedown', onPointerDown);
    };
  }, [openPopover]);

  const agg = useMemo(() => aggregateUsageByModel(evalRows, value), [evalRows, value]);
  const modelKeys = Object.entries(value.models)
    .filter(([key, price]) => !isUnpricedGenericKey(key, price))
    .map(([key]) => key);
  const mappableModelKeys = modelKeys.filter(key => !isGenericModelName(key));

  const commit = (draft: Draft) => {
    const nextErrors: Record<string, string> = {};
    const rates: Partial<Record<RateField, number | null>> = {};
    for (const field of ['input', 'cachedInput', 'output'] as const) {
      try {
        rates[field] = parsePriceField(draft[field]);
      } catch (cause) {
        nextErrors[`${draft.key}.${field}`] = cause instanceof Error ? cause.message : String(cause);
      }
    }
    let parsedScore: number | null = null;
    try {
      parsedScore = parseUserScoreField(draft.userScore);
    } catch (cause) {
      nextErrors[`${draft.key}.userScore`] = cause instanceof Error ? cause.message : String(cause);
    }

    setErrors(current => {
      const merged = { ...current };
      for (const field of ['input', 'cachedInput', 'output', 'userScore'] as const) {
        delete merged[`${draft.key}.${field}`];
      }
      return { ...merged, ...nextErrors };
    });
    if (Object.keys(nextErrors).length > 0) return;

    emitChange(upsertModelPrice(value, draft.key, {
      input: rates.input ?? null,
      cachedInput: rates.cachedInput ?? null,
      output: rates.output ?? null,
      userScore: parsedScore,
      billing: 'api',
      note: draft.note.trim() || undefined,
    }));
  };

  const patch = (key: string, change: Partial<Draft>): void => {
    setDrafts(list => list.map(item => item.key === key ? { ...item, ...change } : item));
    const current = drafts.find(item => item.key === key);
    if (current) commit({ ...current, ...change });
  };

  const setRate = (key: string, field: RateField, valueText: string): void => {
    patch(key, { [field]: valueText } as Partial<Draft>);
  };

  const add = (): void => {
    const key = newKey.trim();
    if (!key) {
      setErrors(current => ({ ...current, new: vi ? 'Cần tên model.' : 'Model name is required.' }));
      return;
    }
    if (Object.hasOwn(value.models, key)) {
      setErrors(current => ({ ...current, new: vi ? 'Model này đã có.' : 'That model already exists.' }));
      return;
    }
    setErrors(current => { const merged = { ...current }; delete merged.new; return merged; });
    emitChange(createModelEntry(value, key));
    setNewKey('');
  };

  const mapAlias = (aliasId: string, targetKey: string): void => {
    setOpenPopover(null);
    setUnmappedErrors(current => { const copy = { ...current }; delete copy[aliasId]; return copy; });
    emitChange(assignModelAlias(value, aliasId, targetKey));
  };

  const removeAlias = (modelKey: string, alias: string): void => {
    emitChange(removeModelAlias(value, modelKey, alias));
  };

  const createFromUnmapped = (aliasId: string, candidateName: string): void => {
    const trimmed = candidateName.trim();
    if (!trimmed) {
      setUnmappedErrors(current => ({ ...current, [aliasId]: vi ? 'Nhập tên model trước khi tạo.' : 'Enter a model name first.' }));
      return;
    }
    if (isGenericModelName(trimmed)) {
      setUnmappedErrors(current => ({ ...current, [aliasId]: vi ? 'Hãy nhập tên model thật thay vì tên chung.' : 'Enter a specific model name instead of a generic placeholder.' }));
      return;
    }
    setUnmappedErrors(current => { const copy = { ...current }; delete copy[aliasId]; return copy; });
    setGenericNames(current => { const copy = { ...current }; delete copy[aliasId]; return copy; });
    emitChange(createModelEntry(value, trimmed, {}, aliasId));
  };

  const submitRename = (oldKey: string): void => {
    const trimmed = renameDraft.trim();
    if (!trimmed) {
      setRenameError(vi ? 'Nhập tên model trước khi lưu.' : 'Enter a model name first.');
      return;
    }
    if (isGenericModelName(trimmed)) {
      setRenameError(vi ? 'Hãy nhập tên model thật thay vì tên chung.' : 'Enter a specific model name instead of a generic placeholder.');
      return;
    }
    setRenamingKey(null);
    setRenameError(null);
    if (trimmed === oldKey) return;
    emitChange(renameModelKey(value, oldKey, trimmed));
  };

  const needle = query.trim().toLocaleLowerCase();
  const visible = needle
    ? drafts.filter(item => {
        if (item.key.toLocaleLowerCase().includes(needle)) return true;
        if (item.aliases.some(alias => alias.toLocaleLowerCase().includes(needle))) return true;
        const agents = agg.byModel[item.key]?.agents ?? [];
        return agents.some(agent => (AGENT_LABELS[agent] ?? agent).toLocaleLowerCase().includes(needle));
      })
    : drafts;

  const visibleUnmapped = needle
    ? agg.unmapped.filter(item =>
        item.aliasId === focusKey ||
        item.displayName.toLocaleLowerCase().includes(needle) ||
        item.aliasId.toLocaleLowerCase().includes(needle) ||
        item.agents.some(agent => (AGENT_LABELS[agent] ?? agent).toLocaleLowerCase().includes(needle)))
    : agg.unmapped;

  const rateLabel = (row: Draft, field: RateField): string => {
    const name = field === 'cachedInput' ? (vi ? 'Cache đọc' : 'Cache read') : field === 'output' ? 'Output' : 'Input';
    return `${row.key} · ${name} USD/1M`;
  };

  return <div className="eval-price-editor">
    <div className="eval-price-summary" aria-label={vi ? 'Tóm tắt bảng giá' : 'Pricing summary'}>
      <span className="eval-price-pill">
        <span>{vi ? 'Model' : 'Models'}</span>
        <b>{modelKeys.length}</b>
        {agg.unmapped.length > 0 && <small>+{agg.unmapped.length} {vi ? 'chưa gán' : 'unmapped'}</small>}
      </span>
      <span className="eval-price-pill">
        <span>{vi ? 'Tổng token' : 'Total tokens'}</span>
        <b>{formatTokens(agg.totalTokens)}</b>
      </span>
      <span className="eval-price-pill is-total">
        <span>{vi ? 'Tổng tiền ước tính' : 'Grand total'}</span>
        <b>{formatUsd(agg.totalCostUsd)}</b>
      </span>
    </div>

    <div className="eval-price-toolbar">
      <div className="eval-price-search-wrap">
        <input
          type="search"
          className="eval-price-search"
          value={query}
          onChange={event => setQuery(event.target.value)}
          aria-label={vi ? 'Tìm model' : 'Find model'}
          placeholder={vi ? 'Tìm model hoặc nguồn...' : 'Find a model or source...'}
        />
      </div>
      <div className="eval-price-rate-well" title={vi ? 'Đơn vị tính giá: USD trên 1 triệu token' : 'Price unit: USD per 1M tokens'}>
        <span className="eval-rate-well-badge">USD</span>
        <span className="eval-rate-well-text">/ 1M</span>
      </div>
      <div className="eval-price-add">
        <input
          value={newKey}
          onChange={event => setNewKey(event.target.value)}
          onKeyDown={event => { if (event.key === 'Enter') { event.preventDefault(); add(); } }}
          aria-label={vi ? 'Model mới' : 'New model'}
          placeholder="gpt-6.1-sol / deepseek-v4.1-flash"
          spellCheck={false}
        />
        <button type="button" className="btn eval-price-add-btn" onClick={add}>{vi ? 'Tạo mới' : 'Create new'}</button>
      </div>
    </div>
    {errors.new && <p className="eval-error" role="alert">{errors.new}</p>}

    {visibleUnmapped.length > 0 && <section className="eval-price-unmapped" aria-label={vi ? 'Model chưa đặt giá / chưa nhận diện' : 'Unmapped / Unknown models'}>
      <header className="eval-unmapped-head">
        <strong>{vi ? 'Model chưa đặt giá / chưa nhận diện' : 'Unmapped / Unknown models'}</strong>
        <span>{vi ? 'Chọn model đã có để gộp hoặc tạo model mới.' : 'Map to an existing model or create a new entry.'}</span>
      </header>
      <div className="eval-unmapped-list">
        {visibleUnmapped.map(item => {
          const popKey = `unmapped:${item.aliasId}`;
          const isOpen = openPopover === popKey;
          const isFocused = focusKey === item.aliasId || focusKey === item.displayName;
          const typedName = genericNames[item.aliasId] ?? (item.isGeneric ? '' : item.displayName);
          return <div key={item.aliasId} className={`eval-unmapped-item${isFocused ? ' is-focus' : ''}`} data-unmapped-key={item.aliasId}>
            <div className="eval-unmapped-info">
              <div className="eval-unmapped-title">
                <b>{item.displayName}</b>
                {item.agents.map(agent => <span className="eval-agent-tag" key={agent}>{AGENT_LABELS[agent] ?? agent}</span>)}
              </div>
              <small className="eval-unmapped-meta">
                {formatTokens(item.tokens.total)} {vi ? 'token' : 'tokens'} · {item.runs} {vi ? 'run' : item.runs === 1 ? 'run' : 'runs'}
              </small>
            </div>
            <div className="eval-unmapped-actions">
              {mappableModelKeys.length > 0 && <div className="eval-price-map-wrap">
                <button
                  type="button"
                  className="btn ghost eval-price-map-btn"
                  aria-expanded={isOpen}
                  aria-haspopup="listbox"
                  onClick={() => setOpenPopover(isOpen ? null : popKey)}
                >
                  {vi ? 'Chọn từ danh sách có sẵn ▾' : 'Choose existing model ▾'}
                </button>
                {isOpen && <div className="eval-price-popover" role="listbox" aria-label={vi ? 'Danh sách model có sẵn' : 'Existing models'}>
                  {mappableModelKeys.map(targetKey => {
                    const rateSummary = rateSummaryOf(targetKey, value);
                    return <button
                      type="button"
                      role="option"
                      aria-selected={false}
                      key={targetKey}
                      className="eval-price-popover-option"
                      onClick={() => mapAlias(item.aliasId, targetKey)}
                    >
                      <span>{targetKey}</span>
                      {rateSummary && <small className="eval-popover-rate">{rateSummary}</small>}
                    </button>;
                  })}
                </div>}
              </div>}
              <div className="eval-unmapped-create">
                <input
                  ref={element => { unmappedRefs.current[item.aliasId] = element; }}
                  value={typedName}
                  onChange={event => setGenericNames(current => ({ ...current, [item.aliasId]: event.target.value }))}
                  onKeyDown={event => { if (event.key === 'Enter') { event.preventDefault(); createFromUnmapped(item.aliasId, typedName); } }}
                  aria-label={vi ? `Tên model cho ${item.aliasId}` : `Model name for ${item.aliasId}`}
                  placeholder="gpt-6.1-sol / deepseek-v4.1-flash"
                  spellCheck={false}
                />
                <button
                  type="button"
                  className="btn"
                  onClick={() => createFromUnmapped(item.aliasId, typedName)}
                >
                  {vi ? 'Tạo & gán' : 'Create & map'}
                </button>
              </div>
            </div>
            {unmappedErrors[item.aliasId] && <p className="eval-error" role="alert">{unmappedErrors[item.aliasId]}</p>}
          </div>;
        })}
      </div>
    </section>}

    <div className="eval-price-table">
      <div className="eval-price-head" aria-hidden="true">
        <span>{vi ? 'Tên model' : 'Model'}</span>
        <span>{vi ? 'Điểm /100' : 'Score /100'}</span>
        <span>{vi ? 'Token' : 'Tokens'}</span>
        <span>{vi ? 'Giá USD/1M' : 'Price USD/1M'}</span>
        <span>{vi ? 'Tổng tiền' : 'Total cost'}</span>
      </div>
      <div className="eval-price-rows">
        {visible.map(row => {
          const usage = agg.byModel[row.key];
          const popKey = `row:${row.key}`;
          const isOpen = openPopover === popKey;
          const isRenaming = renamingKey === row.key;
          const mergeTargets = mappableModelKeys.filter(candidate => candidate !== row.key);
          return <div className={`eval-price-row${focusKey === row.key ? ' is-focus' : ''}`} key={row.key} data-price-key={row.key}>
            <div className="eval-price-name eval-price-col-model" title={row.key}>
              <div className="eval-price-model-top">
                <b>{row.key}</b>
                {usage?.agents.map(agent => <span className="eval-agent-tag" key={agent}>{AGENT_LABELS[agent] ?? agent}</span>)}
              </div>
              {row.equivalentOf && <small className="eval-price-equiv">≈ {row.equivalentOf}</small>}
              {row.aliases.length > 0 && <div className="eval-alias-list">
                {row.aliases.map(alias => <span className="eval-alias-chip" key={alias}>
                  <span>{alias}</span>
                  <button
                    type="button"
                    className="eval-alias-remove"
                    aria-label={vi ? `Xóa bí danh ${alias}` : `Remove alias ${alias}`}
                    onClick={() => removeAlias(row.key, alias)}
                  >
                    ×
                  </button>
                </span>)}
              </div>}
              <div className="eval-price-model-sub">
                {mergeTargets.length > 0 && <div className="eval-price-map-wrap">
                  <button
                    type="button"
                    className="eval-price-map-trigger"
                    aria-expanded={isOpen}
                    aria-haspopup="listbox"
                    onClick={() => setOpenPopover(isOpen ? null : popKey)}
                  >
                    {vi ? 'Chọn model có sẵn ▾' : 'Map to model ▾'}
                  </button>
                  {isOpen && <div className="eval-price-popover" role="listbox" aria-label={vi ? `Gộp ${row.key} vào model` : `Map ${row.key} to model`}>
                    {mergeTargets.map(targetKey => {
                      const rateSummary = rateSummaryOf(targetKey, value);
                      return <button
                        type="button"
                        role="option"
                        aria-selected={false}
                        key={targetKey}
                        className="eval-price-popover-option"
                        onClick={() => mapAlias(row.key, targetKey)}
                      >
                        <span>{targetKey}</span>
                        {rateSummary && <small className="eval-popover-rate">{rateSummary}</small>}
                      </button>;
                    })}
                  </div>}
                </div>}
                <button
                  type="button"
                  className="eval-price-map-trigger eval-price-rename-btn"
                  aria-expanded={isRenaming}
                  onClick={() => {
                    if (isRenaming) {
                      setRenamingKey(null);
                      setRenameError(null);
                    } else {
                      setOpenPopover(null);
                      setRenamingKey(row.key);
                      setRenameDraft(row.key);
                      setRenameError(null);
                    }
                  }}
                >
                  {vi ? 'Đổi tên' : 'Rename'}
                </button>
                <input
                  className="eval-price-note"
                  value={row.note}
                  onChange={event => patch(row.key, { note: event.target.value })}
                  aria-label={`${row.key} · ${vi ? 'Ghi chú' : 'Note'}`}
                  placeholder={vi ? 'Ghi chú...' : 'Note...'}
                />
              </div>
              {isRenaming && <div className="eval-price-rename-form">
                <input
                  value={renameDraft}
                  onChange={event => { setRenameDraft(event.target.value); if (renameError) setRenameError(null); }}
                  onKeyDown={event => {
                    if (event.key === 'Enter') { event.preventDefault(); submitRename(row.key); }
                    else if (event.key === 'Escape') { event.stopPropagation(); setRenamingKey(null); setRenameError(null); }
                  }}
                  aria-label={vi ? `Tên mới cho ${row.key}` : `New name for ${row.key}`}
                  spellCheck={false}
                />
                <button type="button" className="btn eval-price-rename-save" onClick={() => submitRename(row.key)}>
                  {vi ? 'Lưu' : 'OK'}
                </button>
              </div>}
              {isRenaming && renameError && <small className="eval-error" role="alert">{renameError}</small>}
            </div>

            <div className="eval-price-field eval-price-col-score" data-col-label={vi ? 'Điểm /100' : 'Score /100'}>
              <input
                inputMode="decimal"
                value={row.userScore}
                aria-label={`${row.key} · ${vi ? 'Điểm /100' : 'Score /100'}`}
                placeholder="0–100"
                onChange={event => patch(row.key, { userScore: event.target.value })}
              />
              {errors[`${row.key}.userScore`] && <small className="eval-error" role="alert">{errors[`${row.key}.userScore`]}</small>}
            </div>

            <div className="eval-price-col-tokens" data-col-label={vi ? 'Token' : 'Tokens'}>
              <b>{usage && usage.tokens.total !== null ? formatTokens(usage.tokens.total) : '—'}</b>
              {usage && usage.runs > 0 && <small>
                In {formatTokens(usage.tokens.input)} / Cache {formatTokens(usage.tokens.cached)} / Out {formatTokens(usage.tokens.output)}
              </small>}
            </div>

            <div className="eval-price-col-rates" data-col-label={vi ? 'Giá USD/1M' : 'Price USD/1M'}>
              {(['input', 'cachedInput', 'output'] as const).map(field => <span className="eval-price-field eval-price-rate-item" key={field}>
                <span className="eval-rate-tag">{field === 'cachedInput' ? 'Cache' : field === 'output' ? 'Out' : 'In'}</span>
                <input
                  ref={element => { if (field === 'input') { refs.current[row.key] = element; } }}
                  inputMode="decimal"
                  value={row[field]}
                  aria-label={rateLabel(row, field)}
                  placeholder={vi ? 'trống = chưa rõ' : 'blank = unknown'}
                  onChange={event => setRate(row.key, field, event.target.value)}
                />
                {errors[`${row.key}.${field}`] && <small className="eval-error" role="alert">{errors[`${row.key}.${field}`]}</small>}
              </span>)}
            </div>

            <div className="eval-price-col-total" data-col-label={vi ? 'Tổng tiền' : 'Total cost'}>
              <b>{formatUsd(usage?.totalCostUsd ?? null)}</b>
              <small>{usage ? `${usage.runs} run` : '0 run'}</small>
            </div>
          </div>;
        })}
      </div>
    </div>

    {visible.length === 0 && <p className="tablenote">{vi ? 'Không có model nào khớp tìm kiếm.' : 'No model matches this search.'}</p>}
    <p className="tablenote">{vi
      ? 'USD trên 1 triệu token. Token và tổng tiền được gộp chung theo tên model, không phân biệt nguồn chạy. Ô trống là chưa rõ giá.'
      : 'USD per million tokens. Tokens and total cost are unified by model name across all sources. Blank means unknown.'}</p>
  </div>;
}
