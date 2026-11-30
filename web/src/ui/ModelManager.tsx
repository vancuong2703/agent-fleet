import { useCallback, useEffect, useState } from 'react';
import type { AgentId } from '../../../shared/types.js';
import type { DashboardAgent, DashboardTool } from '../../../shared/dashboard.js';
import type { AgentModel, AgentModelList, CalibratedRate, ConversionSource, ModelRates, RateUnit } from '../../../shared/model-data.js';
import { api } from '../api.js';
import { ModelRows } from './Dashboard.js';
import { RATE_UNIT_LABELS, modelTokensLabel } from '../components/ModelPicker.js';

export type ManagerFilter = 'used' | 'hidden' | 'all';

/** Cost units edited for one tool: credits for Qoder, both windows for Codex and AGY. */
export function rateUnits(agent: AgentId): RateUnit[] {
  if (agent === 'qodercli') return ['credit'];
  if (agent === 'codex' || agent === 'agy') return ['pct5h', 'pctWeek'];
  return [];
}

function matches(model: AgentModel, needle: string): boolean {
  return needle === '' || `${model.id} ${model.label}`.toLowerCase().includes(needle);
}

/** Rows shown under the current filter and search. Hidden models are excluded from "used". */
export function visibleManagerModels(models: readonly AgentModel[], filter: ManagerFilter, query: string): AgentModel[] {
  const needle = query.trim().toLowerCase();
  return models.filter((model) => {
    if (!matches(model, needle)) return false;
    if (filter === 'hidden') return model.hidden;
    if (filter === 'used') return !model.hidden && (model.pinned || (model.tokens7d ?? 0) > 0);
    return true;
  });
}

export interface RateView {
  manual: number | null;
  calibrated: number | null;
  enough: boolean;
  samples: number;
  deltaPct: number | null;
}

/** Manual rate, self-calibrated rate, sample count and the percentage gap between them. */
export function rateView(agent: AgentId, model: AgentModel, unit: RateUnit): RateView {
  void agent;
  const manual = typeof model.manualRates[unit] === 'number' && Number.isFinite(model.manualRates[unit]) ? model.manualRates[unit]! : null;
  const calibrated = model.calibrated.find((rate) => rate.unit === unit) ?? null;
  const per1M = calibrated?.per1M ?? null;
  const deltaPct = manual !== null && per1M !== null && per1M !== 0 ? ((manual - per1M) / per1M) * 100 : null;
  return { manual, calibrated: per1M, enough: calibrated?.enough ?? false, samples: calibrated?.samples ?? 0, deltaPct };
}

/** Resolve tokens consumed per 1% quota from manual or calibrated rate (per1M = % per 1M tokens). */
export function tokensPerPctFromRate(
  manual: number | null,
  calibrated: CalibratedRate | null | undefined,
): { tokensPerPct: number; source: ConversionSource; samples: number } | null {
  if (manual !== null && Number.isFinite(manual) && manual > 0) {
    return { tokensPerPct: Math.round(1_000_000 / manual), source: 'manual', samples: calibrated?.samples ?? 0 };
  }
  if (calibrated && calibrated.samples >= 1) {
    const resolved =
      typeof calibrated.tokensPerPct === 'number' && Number.isFinite(calibrated.tokensPerPct) && calibrated.tokensPerPct > 0
        ? calibrated.tokensPerPct
        : (typeof calibrated.per1M === 'number' && Number.isFinite(calibrated.per1M) && calibrated.per1M > 0
          ? Math.round(1_000_000 / calibrated.per1M)
          : null);
    if (resolved !== null && resolved > 0) {
      return { tokensPerPct: resolved, source: calibrated.enough ? 'calibrated' : 'provisional', samples: calibrated.samples };
    }
  }
  return null;
}

/** Compact token formatting without trailing .0 or .00 zeros. */
export function formatCompactTokens(tokens: number): string {
  if (!Number.isFinite(tokens)) return '—';
  const abs = Math.abs(tokens);
  if (abs < 1000) return `${Math.round(tokens)}`;
  if (abs < 1_000_000) return `${+(tokens / 1000).toFixed(1)}k`;
  return `${+(tokens / 1_000_000).toFixed(2)}M`;
}

const CONVERSION_BADGES: Record<ConversionSource, { en: string; vi: string }> = {
  manual: { en: 'Manual', vi: 'Nhập tay' },
  calibrated: { en: 'Calibrated', vi: 'Ổn định' },
  provisional: { en: 'Provisional', vi: 'Tạm tính' },
};

/** Format 1% -> token conversion readout and source badge. */
export function formatRateConversion(
  info: { tokensPerPct: number; source: ConversionSource } | null,
  lang: 'en' | 'vi' = 'vi',
): { rateText: string; badgeText: string; source: ConversionSource } | null {
  if (!info || !Number.isFinite(info.tokensPerPct) || info.tokensPerPct <= 0) return null;
  return {
    rateText: `1% ≈ ${formatCompactTokens(info.tokensPerPct)} tok`,
    badgeText: CONVERSION_BADGES[info.source][lang],
    source: info.source,
  };
}

/** Single write path for pin/hide/rate changes; the component uses it and the tests fake the client. */
export async function toggleModelPref(
  client: Pick<typeof api, 'patchAgentModel'>,
  agent: AgentId,
  model: string,
  patch: { pinned?: boolean; hidden?: boolean; rates?: ModelRates | null },
): Promise<AgentModel> {
  return client.patchAgentModel(agent, model, patch);
}

/** Swap one row in place so the list keeps its order after a PATCH. */
export function replaceModel(models: readonly AgentModel[], next: AgentModel): AgentModel[] {
  return models.map((model) => (model.id === next.id ? next : model));
}

function formatNumber(value: number | null): string {
  return value === null || !Number.isFinite(value) ? '—' : String(+value.toFixed(3));
}

function formatDelta(value: number | null): string {
  if (value === null || !Number.isFinite(value)) return '—';
  return `${value > 0 ? '+' : ''}${+value.toFixed(1)}%`;
}

/** One controlled rate input; it commits on blur or Enter, and an empty box clears the rate. */
function RateInput({ model, unit, onCommit }: { model: AgentModel; unit: RateUnit; onCommit: (value: number | null) => void }) {
  const initial = typeof model.manualRates[unit] === 'number' ? String(model.manualRates[unit]) : '';
  const [draft, setDraft] = useState(initial);
  const commit = () => {
    const parsed = Number(draft.replace(',', '.'));
    onCommit(draft.trim() !== '' && Number.isFinite(parsed) && parsed >= 0 ? parsed : null);
  };
  return (
    <label className="rate-field">
      <span className="rate-unit">{RATE_UNIT_LABELS[unit]}</span>
      <input
        type="text"
        inputMode="decimal"
        aria-label={`Chi phí ${RATE_UNIT_LABELS[unit]} của ${model.label}`}
        value={draft}
        onChange={(event) => setDraft(event.target.value)}
        onBlur={commit}
        onKeyDown={(event) => { if (event.key === 'Enter') { event.preventDefault(); commit(); } }}
      />
    </label>
  );
}

export interface ModelManagerProps {
  agent: DashboardAgent;
  tool: DashboardTool;
}

/**
 * Model table on the tool detail page: pin, hide, manual rate per 1M tokens,
 * self-calibrated rate with its sample count, the percentage gap and the
 * existing offer list. The list owns one bounded scroller so 15+ rows never
 * stretch the page.
 */
export function ModelManager({ agent, tool }: ModelManagerProps) {
  const [list, setList] = useState<AgentModelList | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [filter, setFilter] = useState<ManagerFilter>('all');
  const [query, setQuery] = useState('');
  const units = rateUnits(agent);

  const load = useCallback(async (refresh = false) => {
    setLoading(true);
    try {
      const next = await api.agentModels(agent, refresh);
      setList(next);
      setError(null);
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setLoading(false);
    }
  }, [agent]);

  useEffect(() => {
    let active = true;
    setList(null);
    setError(null);
    setLoading(true);
    void api.agentModels(agent).then(
      (next) => { if (active) { setList(next); setError(null); } },
      (cause) => { if (active) setError(cause instanceof Error ? cause.message : String(cause)); },
    ).finally(() => { if (active) setLoading(false); });
    return () => { active = false; };
  }, [agent]);

  const patch = async (model: AgentModel, change: { pinned?: boolean; hidden?: boolean; rates?: ModelRates | null }) => {
    try {
      const next = await toggleModelPref(api, agent, model.id, change);
      setList((current) => current ? { ...current, models: replaceModel(current.models, next) } : current);
      setError(null);
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    }
  };

  const setRate = (model: AgentModel, unit: RateUnit, value: number | null) => {
    const rates: ModelRates = { ...model.manualRates };
    if (value === null) delete rates[unit];
    else rates[unit] = value;
    void patch(model, { rates: Object.keys(rates).length > 0 ? rates : null });
  };

  const rows = visibleManagerModels(list?.models ?? [], filter, query);
  const filters: Array<{ id: ManagerFilter; label: string }> = [{ id: 'used', label: 'Đang dùng' }, { id: 'hidden', label: 'Ẩn' }, { id: 'all', label: 'Tất cả' }];

  return (
    <div className="model-manager" data-agent={agent}>
      <div className="model-manager-toolbar">
        <div className="model-manager-filters" role="group" aria-label="Lọc model">
          {filters.map((item) => <button type="button" key={item.id} className="chip model-filter" aria-pressed={filter === item.id} onClick={() => setFilter(item.id)}>{item.label}</button>)}
        </div>
        <label className="model-search"><input type="search" value={query} onChange={(event) => setQuery(event.target.value)} placeholder="Tìm model..." aria-label="Tìm model quản lý" /></label>
        <button type="button" className="text-button model-refresh" onClick={() => void load(true)} disabled={loading}>{loading ? 'Đang tải…' : 'Làm mới danh sách'}</button>
      </div>
      {error && <p className="model-error" role="alert">{error}</p>}
      <div className="model-manager-list">
        <div className="model-manager-rows" role="list" aria-label="Quản lý model">
          {rows.map((model) => (
            <div key={model.id} className={`model-manager-row${model.hidden ? ' is-hidden' : ''}`} role="listitem" data-model-id={model.id}>
              <div className="model-row-head">
                <button type="button" className="model-pin" aria-pressed={model.pinned} title={model.pinned ? `Bỏ ghim ${model.label}` : `Ghim ${model.label}`} onClick={() => void patch(model, { pinned: !model.pinned })}>{model.pinned ? '★' : '☆'}</button>
                <span className="model-name" title={model.id}>{model.label}</span>
                <button type="button" className="model-visibility" aria-pressed={model.hidden} aria-label={model.hidden ? `Hiện ${model.label}` : `Ẩn ${model.label}`} onClick={() => void patch(model, { hidden: !model.hidden })}>{model.hidden ? 'Hiện' : 'Ẩn'}</button>
              </div>
              {units.length > 0 ? (
                <div className="model-row-units">
                  {units.map((unit) => {
                    const view = rateView(agent, model, unit);
                    const calibratedRate = model.calibrated.find((rate) => rate.unit === unit) ?? null;
                    const conv = unit === 'pct5h' || unit === 'pctWeek'
                      ? formatRateConversion(tokensPerPctFromRate(view.manual, calibratedRate), 'vi')
                      : null;
                    return (
                      <div className="model-unit" key={unit}>
                        <RateInput model={model} unit={unit} onCommit={(value) => setRate(model, unit, value)} />
                        <span className="model-calibrated">{formatNumber(view.calibrated)}{view.samples > 0 && <span className="model-samples">{view.samples} mẫu</span>}{!view.enough && <span className="model-samples">Chưa đủ mẫu</span>}</span>
                        <span className="model-delta" title={`Chênh lệch ${RATE_UNIT_LABELS[unit]}`}>{formatDelta(view.deltaPct)}</span>
                        {conv && (
                          <span className="model-pct-conv">
                            {conv.rateText} <span className={`model-conv-tag is-${conv.source}`}>{conv.badgeText}</span>
                          </span>
                        )}
                      </div>
                    );
                  })}
                </div>
              ) : (
                <div className="model-row-units">
                  <span className="model-tokens7d">{modelTokensLabel(model.tokens7d) ?? 'Chưa có dữ liệu token 7 ngày'}</span>
                </div>
              )}
            </div>
          ))}
        </div>
        {rows.length === 0 && <p className="model-empty">{loading ? 'Đang tải model…' : 'Chưa có model để hiển thị.'}</p>}
      </div>
      <ModelRows tool={tool} limit={1000} />
    </div>
  );
}