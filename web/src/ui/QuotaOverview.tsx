import type { DashboardAgent, DashboardTool } from '../../../shared/dashboard.js';
import type { QuotaWindowEstimate } from '../../../shared/model-data.js';
import type { FleetAgentStatus, FleetStatusResponse } from '../../../shared/status.js';
import { Logo } from './Common.js';
import { useLanguage, type Language } from './language.js';
import { agentNames, formatGroupName, known, quotaRows, toolHealth } from './model.js';
import { formatCompactTokens } from './ModelManager.js';

export interface QuotaHeadline {
  value: number | null;
  unit: '%' | 'credits';
  label: string;
  resetAt: string | null;
  tone: 'ok' | 'warn' | 'bad' | 'plain';
}

type Translate = (en: string, vi: string) => string;
/** Pure callers (and tests without a provider) get the same Vietnamese default as LanguageContext. */
const defaultTranslate: Translate = (_en, vi) => vi;

/** Headroom is the single number the dashboard shows: below 15% blocks work, below 35% is a warning. */
function percentTone(pct: number): 'ok' | 'warn' | 'bad' {
  return pct < 15 ? 'bad' : pct < 35 ? 'warn' : 'ok';
}

function windowLabel(window: string, t: Translate): string {
  const labels: Record<string, string> = { '5h': t('5 hours', '5 giờ'), week: t('Week', 'Tuần'), day: t('Day', 'Ngày'), month: t('Month', 'Tháng'), plan: t('Plan', 'Gói') };
  return labels[window] ?? window;
}

/**
 * Picks the one number that matters for an agent: the lowest remaining quota.
 * Ordered by the rules in the brief — percent window, then key pool, then a raw
 * credit balance, then unknown — so the tile never invents a value.
 */
export function headline(tool: DashboardTool, t: Translate = defaultTranslate): QuotaHeadline {
  const check = tool.lastCheck;
  if (!check) return { value: null, unit: '%', label: t('Not checked', 'Chưa kiểm tra'), resetAt: null, tone: 'plain' };

  // Percent windows are the real headroom: the lowest one is the limit currently blocking work.
  const percent = quotaRows(check).filter(row => row.unit === 'percent' && known(row.remainingPct));
  if (percent.length) {
    const lowest = percent.reduce((best, row) => (row.remainingPct! < best.remainingPct! ? row : best));
    const groups = new Set((check.quotaWindows ?? []).map(row => row.group));
    const base = lowest.window === 'plan' ? (lowest.group || windowLabel('plan', t)) : windowLabel(lowest.window, t);
    // Name the model group only when several groups report separately, e.g. AGY: "Claude and GPT models · 5 giờ".
    const label = groups.size > 1 ? `${formatGroupName(lowest.group)} · ${base}` : base;
    return { value: lowest.remainingPct!, unit: '%', label, resetAt: lowest.resetAt ?? null, tone: percentTone(lowest.remainingPct!) };
  }

  // No percent window: fall back to the lowest key pool that still reports a value.
  // The lowest pool, not a weighted average — it is the pool that will run out first.
  const pools = (check.keyPools ?? []).filter(pool => known(pool.remainingPct)).sort((a, b) => a.remainingPct! - b.remainingPct!);
  if (pools.length) {
    const pool = pools[0]!;
    return { value: pool.remainingPct!, unit: '%', label: t('Key pool', 'Key pool'), resetAt: pool.resetAt ?? null, tone: percentTone(pool.remainingPct!) };
  }

  // Qoder reports its allowance as credits, so show the raw balance instead of inventing a percent.
  if (known(check.credits.remaining) && check.credits.unit === 'credits') {
    return { value: check.credits.remaining, unit: 'credits', label: t('Credits left', 'Credit còn lại'), resetAt: check.credits.resetAt ?? null, tone: 'plain' };
  }

  return { value: null, unit: '%', label: t('No quota reported', 'Không báo hạn mức'), resetAt: null, tone: 'plain' };
}

function resetText(value: string | null, language: Language): string | null {
  if (!value) return null;
  const parsed = Date.parse(value);
  return Number.isFinite(parsed) ? new Date(parsed).toLocaleDateString(language, { day: '2-digit', month: '2-digit' }) : value;
}

function figure(value: number | null, unit: '%' | 'credits', language: Language): string {
  if (value === null) return '—';
  return unit === '%' ? `${Math.round(value)}%` : value.toLocaleString(language);
}

/** Pick the primary estimated-tokens window for percent-based CLIs (5h first, then week, then any). */
function pickEstimateWindow(agentStatus: FleetAgentStatus | undefined): QuotaWindowEstimate | null {
  const windows = agentStatus?.windows ?? [];
  const hasEst = (w: QuotaWindowEstimate) => typeof w.estimatedRemainingTokens === 'number' && Number.isFinite(w.estimatedRemainingTokens);
  return (
    windows.find((w) => w.window === '5h' && hasEst(w))
    ?? windows.find((w) => w.window === 'week' && hasEst(w))
    ?? windows.find(hasEst)
    ?? null
  );
}

export function QuotaOverview({ tools, status, onOpen }: { tools: DashboardTool[]; status?: FleetStatusResponse | null; onOpen: (agent: DashboardAgent) => void }): JSX.Element {
  const { t, language } = useLanguage();
  return (
    <div className="quota-overview" role="group" aria-label={t('Quota overview', 'Tổng quan hạn mức')}>
      {tools.map(tool => {
        const head = headline(tool, t);
        const health = toolHealth(tool);
        const healthWord = { ok: t('Ready', 'Sẵn sàng'), warn: t('Warning', 'Cảnh báo'), bad: t('Failed', 'Lỗi'), plain: t('Unknown', 'Chưa rõ') }[health];
        const reset = resetText(head.resetAt, language);
        const amount = figure(head.value, head.unit, language);
        const valueText = head.value === null
          ? t('no quota data', 'chưa có dữ liệu hạn mức')
          : head.unit === '%' ? `${Math.round(head.value)}% ${t('remaining', 'còn lại')}` : `${amount} ${t('credit', 'credit')}`;
        const dotClass = head.value === null && health === 'ok' ? 'dot plain' : health === 'ok' ? 'dot' : `dot ${health}`;
        const agentStatus = (tool.agent === 'codex' || tool.agent === 'agy')
          ? status?.agents.find((entry) => entry.agent === tool.agent)
          : undefined;
        const estWindow = pickEstimateWindow(agentStatus);
        const est = estWindow?.estimatedRemainingTokens ?? null;
        return (
          <button
            type="button"
            key={tool.agent}
            className={`quota-tile ${head.tone}${head.value === null ? ' is-empty-quota' : ''}`}
            onClick={() => onOpen(tool.agent)}
            aria-label={`${agentNames[tool.agent]} ${valueText}, ${t('open Agent CLI', 'mở Agent CLI')}`}
          >
            <span className="quota-head">
              <Logo agent={tool.agent} small />
              <span className="quota-name">{agentNames[tool.agent]}</span>
              <span className={dotClass} role="img" aria-label={healthWord} title={healthWord} />
            </span>
            <span className="quota-figure">
              <span className="quota-value">{amount}</span>
              {head.unit === 'credits' && head.value !== null && <span className="quota-unit">{t('credit', 'credit')}</span>}
            </span>
            {head.unit === '%' && head.value !== null && (
              <span className="quota-bar" aria-hidden="true"><i style={{ width: `${Math.max(0, Math.min(100, head.value))}%` }} /></span>
            )}
            <span className="quota-meta">
              <span className="quota-label" title={head.label}>{head.label}</span>
              {reset && <span className="quota-reset" title={head.resetAt ?? undefined}>↻ {reset}</span>}
            </span>
            {est !== null && Number.isFinite(est) && (
              <span
                className="quota-est"
                title={`${t('Estimated remaining tokens', 'Ước tính token còn lại')}: ≈ ${Math.round(est).toLocaleString(language)} tok`}
              >
                ≈ {formatCompactTokens(est)} tok{estWindow?.rateSource === 'provisional' ? t(' · est', ' · tạm tính') : ''}
              </span>
            )}
          </button>
        );
      })}
    </div>
  );
}
