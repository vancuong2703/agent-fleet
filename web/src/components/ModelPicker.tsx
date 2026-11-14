import { useState } from 'react';
import type { AgentId } from '../../../shared/types.js';
import type { AgentModel, AgentModelList, RateUnit } from '../../../shared/model-data.js';
import { Icon } from './Icon.js';

/** Cost units per tool, as required by the spec. */
export const RATE_UNIT_LABELS: Record<RateUnit, string> = {
  credit: 'credit/1M',
  pct5h: '%5h/1M',
  pctWeek: '%tuần/1M',
};

function formatNumber(value: number): string {
  return String(+value.toFixed(3));
}

function formatCompact(value: number): string {
  return value >= 1e6 ? `${+(value / 1e6).toFixed(1)}M` : value >= 1e3 ? `${+(value / 1e3).toFixed(1)}K` : String(value);
}

/** Tokens used in the last seven days; missing data stays null, never 0. */
export function modelTokensLabel(tokens7d: number | null): string | null {
  if (typeof tokens7d !== 'number' || !Number.isFinite(tokens7d) || tokens7d <= 0) return null;
  return `${formatCompact(tokens7d)} token/7 ngày`;
}

function effective(model: AgentModel, unit: RateUnit): number | null {
  const manual = model.manualRates[unit];
  if (typeof manual === 'number' && Number.isFinite(manual)) return manual;
  const calibrated = model.calibrated.find((rate) => rate.unit === unit && rate.enough);
  return calibrated?.per1M ?? null;
}

/**
 * Cost per 1M tokens of one model. Qoder uses credits; Codex and AGY carry one
 * column per quota window; OpenCode has no quota, so it gets no cost column.
 */
export function modelCostLabel(agent: AgentId, model: AgentModel): string | null {
  if (agent === 'opencode') return null;
  if (agent === 'qodercli') {
    const value = effective(model, 'credit');
    return value === null ? null : `${formatNumber(value)} ${RATE_UNIT_LABELS.credit}`;
  }
  const parts: string[] = [];
  for (const unit of ['pct5h', 'pctWeek'] as const) {
    const value = effective(model, unit);
    if (value !== null) parts.push(`${formatNumber(value)} ${RATE_UNIT_LABELS[unit]}`);
  }
  return parts.length > 0 ? parts.join(' · ') : null;
}

export interface PickerGroups {
  pinned: AgentModel[];
  others: AgentModel[];
  hidden: AgentModel[];
  hiddenCount: number;
}

/**
 * Order for the picker: pinned models first, every other visible model, then the
 * hidden section only when it is expanded. A search covers the whole catalogue,
 * so a hidden model is still found while typing.
 */
export function partitionModels(models: readonly AgentModel[], query: string, expanded: boolean): PickerGroups {
  const needle = query.trim().toLowerCase();
  const hiddenCount = models.filter((model) => model.hidden).length;
  if (needle.length > 0) {
    const matched = models.filter((model) => `${model.id} ${model.label}`.toLowerCase().includes(needle));
    return { pinned: matched.filter((model) => model.pinned), others: matched.filter((model) => !model.pinned), hidden: [], hiddenCount };
  }
  return {
    pinned: models.filter((model) => model.pinned && !model.hidden),
    others: models.filter((model) => !model.pinned && !model.hidden),
    hidden: expanded ? models.filter((model) => model.hidden) : [],
    hiddenCount,
  };
}

export interface ModelPickerProps {
  agent: AgentId;
  list: AgentModelList | null;
  value: string | null;
  onChange: (model: string | null) => void;
  loading?: boolean;
  error?: string | null;
  onRefresh?: () => void;
}

/**
 * Model chooser shared by the composer and the retry form. The first option is
 * always the configured default; picking a model writes its id.
 */
export function ModelPicker({ agent, list, value, onChange, loading = false, error = null, onRefresh }: ModelPickerProps) {
  const [query, setQuery] = useState('');
  const [expanded, setExpanded] = useState(false);
  const groups = partitionModels(list?.models ?? [], query, expanded);
  const defaultLabel = list?.defaultModel ? `Mặc định (theo config: ${list.defaultModel})` : 'Mặc định (theo config)';

  const row = (model: AgentModel) => {
    const cost = modelCostLabel(agent, model);
    const tokens = modelTokensLabel(model.tokens7d);
    return (
      <button
        type="button"
        key={model.id}
        data-model-id={model.id}
        aria-pressed={value === model.id}
        className={`model-option${value === model.id ? ' is-active' : ''}${model.hidden ? ' is-hidden' : ''}`}
        onClick={() => onChange(model.id)}
      >
        <span className="model-option-label" title={model.id}>{model.label}</span>
        {(cost !== null || tokens !== null) && <span className="model-option-meta">{cost !== null && <span className="model-cost">{cost}</span>}{tokens !== null && <span className="model-tokens">{tokens}</span>}</span>}
      </button>
    );
  };

  return (
    <div className="field-card model-picker">
      <div className="field-card-head model-picker-head">
        <span className="field-card-label model-picker-title">Model</span>
        <span className="field-card-meta">
          {list?.defaultModel ? `Config: ${list.defaultModel}` : ''}
          {onRefresh && (
            <button type="button" className="text-button model-refresh" onClick={onRefresh} disabled={loading} style={{ marginLeft: 8 }}>
              Làm mới danh sách
            </button>
          )}
        </span>
      </div>
      <button type="button" className={`model-option model-default${value === null ? ' is-active' : ''}`} aria-pressed={value === null} onClick={() => onChange(null)}>
        <span className="model-option-label">{defaultLabel}</span>
      </button>
      <label className="model-search"><Icon name="search" size={13} /><input type="search" value={query} onChange={(event) => setQuery(event.target.value)} placeholder="Tìm model..." aria-label="Tìm model" /></label>
      <div className="model-picker-list" role="group" aria-label="Danh sách model">
        {groups.pinned.map(row)}
        {groups.others.map(row)}
        {groups.pinned.length === 0 && groups.others.length === 0 && <p className="model-empty">{loading ? 'Đang tải model...' : list?.verified === false ? 'Chưa đọc được danh sách model. Chạy “Làm mới danh sách”.' : 'Không có model phù hợp.'}</p>}
      </div>
      {groups.hiddenCount > 0 && <button type="button" className="model-hidden-toggle" aria-expanded={expanded} onClick={() => setExpanded((open) => !open)}>Đã ẩn ({groups.hiddenCount})</button>}
      {expanded && <div className="model-picker-list is-hidden-list" role="group" aria-label="Model đã ẩn">{groups.hidden.map(row)}</div>}
      {error && <p className="model-error" role="alert">{error}</p>}
    </div>
  );
}
