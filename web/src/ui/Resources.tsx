import { Fragment, useMemo, useState } from 'react';
import type { ObservabilitySnapshot, ResourceSample, SessionUsageSummary } from '../../../shared/observability.js';
import type { UsageReportAgent, UsageReportDay, UsageReportModel } from '../../../shared/usage-report.js';
import { DEFAULT_USD_VND } from '../../../shared/usage-report.js';
import type { CliWorkspace } from '../cli-workspace.js';
import type { FleetState } from '../store.js';
import { Icon } from '../components/Icon.js';
import { ResourceChart } from '../components/usage/ResourceChart.js';
import { exportReport, formatBytes } from '../observability.js';
import { Logo, Meter, Notice, PageHead, PeriodPicker } from './Common.js';
import { useLanguage } from './language.js';
import { agentNames, clock, compact, creditWindow, duration, known, useStats } from './model.js';
import { buildDailyBars, costCoverage, coverageLabel, dailyBarMax, formatFullDay, formatMoney, hasDayActivity, hasUsageEntries, parseVndRate, readStoredRate, reportForWindow, uncachedInput, useUsageReport, writeStoredRate, type UsageDayBar, type UsageReportState } from './usage-report.js';
import '../styles/usage-report.css';

export { memoryTooltip, MemoryBreakdown } from './MemoryReadout.js';
import { memoryTooltip, MemoryBreakdown } from './MemoryReadout.js';

type UsageSplitRow = UsageReportAgent | UsageReportModel;

function usageRowName(row: UsageSplitRow): { primary: string; provider: string | null } {
  return 'model' in row
    ? { primary: row.model, provider: row.provider }
    : { primary: agentNames[row.agent] ?? row.agent, provider: null };
}

/** One split table reused for the agent and model views; both use the same range. */
function UsageSplitTable({ caption, rows, t, money }: { caption: string; rows: readonly UsageSplitRow[]; t: (en: string, vi: string) => string; money: (value: number | null | undefined) => string }) {
  const hasPartial = rows.some(row => !!row.incompleteInputEntries || (costCoverage(row.cost).known && !costCoverage(row.cost).complete));
  return <div className="ur-table-wrap"><h5>{caption}</h5><div className="ur-tscroll"><table className="ur-table" aria-label={caption}><thead><tr>
    <th>{t('Agent / Model', 'Agent / Model')}</th><th>{t('IN (no cache)', 'IN (không Cache)')}</th><th>Cache</th><th>OUT</th><th>{t('Cost', 'Chi phí')}</th><th>{t('Runs', 'Lần chạy')}</th><th>{t('Priced', 'Định giá')}</th>
  </tr></thead><tbody>{rows.length === 0
    ? <tr><td className="ur-empty-row" colSpan={7}>{t('No entries in range', 'Không có mục trong khoảng')}</td></tr>
    : rows.map((row, index) => {
      const info = usageRowName(row);
      const cov = costCoverage(row.cost);
      return <tr key={index}>
        <td><span className="ur-model"><Logo agent={row.agent} small /><code title={info.primary}>{info.primary}</code>{info.provider && <span className="ur-prov">{info.provider}</span>}</span></td>
        <td className="mono" title={row.incompleteInputEntries ? t(`${row.incompleteInputEntries} entries lack a valid input/cache split`, `${row.incompleteInputEntries} mục thiếu dữ liệu tách Input/Cache`) : undefined}>{compact(uncachedInput(row.tokens))}{!!row.incompleteInputEntries && <span className="ur-partial" aria-label={t('Partial split', 'Thiếu tách Input/Cache')}>*</span>}</td>
        <td className="mono">{compact(row.tokens.cached)}</td>
        <td className="mono">{compact(row.tokens.output)}</td>
        <td className="mono">{money(row.cost.marketUsd)}</td>
        <td className="mono">{row.runs}</td>
        <td className="mono">{cov.known ? (cov.complete ? `${cov.priced}/${cov.total}` : <span className="ur-partial">{cov.priced}/{cov.total}</span>) : '—'}</td>
      </tr>;
    })}</tbody></table></div>{hasPartial && <p className="ur-table-footnote"><span className="ur-partial">*</span> {t('Incomplete input/cache split or partial pricing coverage', 'Thiếu tách Input/Cache hoặc chưa định giá đủ các mục')}</p>}</div>;
}

/** Daily breakdown table (newest first) with active-day filter and per-day model drilldown. */
function UsageDailyTable({
  days,
  onlyActive,
  onFilterChange,
  selectedDay,
  expandedDays,
  onToggleDay,
  t,
  money,
}: {
  days: readonly UsageReportDay[];
  onlyActive: boolean;
  onFilterChange: (activeOnly: boolean) => void;
  selectedDay: string | null;
  expandedDays: Readonly<Record<string, boolean>>;
  onToggleDay: (day: string) => void;
  t: (en: string, vi: string) => string;
  money: (value: number | null | undefined) => string;
}) {
  const ordered = useMemo(() => [...days].reverse(), [days]);
  const visible = useMemo(() => (onlyActive ? ordered.filter(hasDayActivity) : ordered), [ordered, onlyActive]);
  const hasPartial = visible.some(day => !!day.incompleteInputEntries || (costCoverage(day.cost).known && !costCoverage(day.cost).complete));
  return <div className="ur-daily-wrap">
    <div className="ur-daily-toolbar">
      <div className="ur-daily-filters" role="group" aria-label={t('Filter days', 'Lọc theo ngày')}>
        <button
          type="button"
          className={onlyActive ? 'ur-filter-chip is-active' : 'ur-filter-chip'}
          aria-pressed={onlyActive}
          onClick={() => onFilterChange(true)}
        >
          {t('Active days only', 'Chỉ ngày có dữ liệu')}
        </button>
        <button
          type="button"
          className={!onlyActive ? 'ur-filter-chip is-active' : 'ur-filter-chip'}
          aria-pressed={!onlyActive}
          onClick={() => onFilterChange(false)}
        >
          {t(`All ${days.length} days`, `Tất cả ${days.length} ngày`)}
        </button>
      </div>
    </div>
    <div className="ur-tscroll">
      <table className="ur-table ur-daily-table" aria-label={t('Daily breakdown', 'Thống kê chi tiết theo ngày')}>
        <thead>
          <tr>
            <th>{t('Day', 'Ngày')}</th>
            <th>{t('Runs', 'Lần chạy')}</th>
            <th>{t('IN (no cache)', 'IN (không Cache)')}</th>
            <th>Cache</th>
            <th>OUT</th>
            <th>{t('Total', 'Tổng token')}</th>
            <th>{t('Cost', 'Giá thị trường')}</th>
            <th>{t('Details', 'Chi tiết')}</th>
          </tr>
        </thead>
        <tbody>
          {visible.length === 0 ? (
            <tr><td className="ur-empty-row" colSpan={8}>{t('No active days in range', 'Không có ngày có dữ liệu trong khoảng')}</td></tr>
          ) : visible.map(day => {
            const fullDay = formatFullDay(day.day);
            const subRows: readonly UsageSplitRow[] = day.byModel?.length ? day.byModel : (day.byAgent ?? []);
            const canExpand = subRows.length > 0;
            const isExpanded = canExpand && !!expandedDays[day.day];
            const isSelected = selectedDay === day.day;
            const cov = costCoverage(day.cost);
            const rowClass = [isSelected ? 'is-selected' : '', !hasDayActivity(day) ? 'is-idle-day' : ''].filter(Boolean).join(' ') || undefined;
            return (
              <Fragment key={day.day}>
                <tr className={rowClass}>
                  <td className="mono">{fullDay}</td>
                  <td className="mono">{day.runs}</td>
                  <td className="mono" title={day.incompleteInputEntries ? t(`${day.incompleteInputEntries} entries lack a valid input/cache split`, `${day.incompleteInputEntries} mục thiếu dữ liệu tách Input/Cache`) : undefined}>
                    {compact(uncachedInput(day.tokens))}
                    {!!day.incompleteInputEntries && <span className="ur-partial" aria-label={t('Partial split', 'Thiếu tách Input/Cache')}>*</span>}
                  </td>
                  <td className="mono">{compact(day.tokens.cached)}</td>
                  <td className="mono">{compact(day.tokens.output)}</td>
                  <td className="mono">{compact(day.tokens.total)}</td>
                  <td className="mono">
                    {money(day.cost.marketUsd)}
                    {cov.known && !cov.complete && <span className="ur-partial" aria-label={t('Partial pricing', 'Định giá một phần')}>*</span>}
                  </td>
                  <td className="ur-day-actions">
                    {canExpand ? (
                      <button
                        type="button"
                        className="ur-day-expand"
                        aria-expanded={isExpanded}
                        aria-label={isExpanded
                          ? t(`Collapse details for ${fullDay}`, `Thu gọn chi tiết ngày ${fullDay}`)
                          : t(`Expand details for ${fullDay}`, `Xem chi tiết ngày ${fullDay}`)}
                        onClick={() => onToggleDay(day.day)}
                      >
                        <span className={isExpanded ? 'ur-expand-chev is-open' : 'ur-expand-chev'} aria-hidden="true">
                          <Icon name="chevron-right" size={13} />
                        </span>
                        <span className="mono">{subRows.length}</span>
                      </button>
                    ) : <span className="ur-muted-dash">—</span>}
                  </td>
                </tr>
                {isExpanded && (
                  <tr className="ur-day-subrow">
                    <td colSpan={8}>
                      <div className="ur-day-subwrap">
                        <table className="ur-subtable" aria-label={t(`Breakdown for ${fullDay}`, `Chi tiết model ngày ${fullDay}`)}>
                          <thead>
                            <tr>
                              <th>{t('Agent / Model', 'Agent / Model')}</th>
                              <th>{t('Runs', 'Lần chạy')}</th>
                              <th>{t('IN (no cache)', 'IN (không Cache)')}</th>
                              <th>Cache</th>
                              <th>OUT</th>
                              <th>{t('Cost', 'Giá thị trường')}</th>
                            </tr>
                          </thead>
                          <tbody>
                            {subRows.map((row, idx) => {
                              const info = usageRowName(row);
                              return (
                                <tr key={idx}>
                                  <td>
                                    <span className="ur-model">
                                      <Logo agent={row.agent} small />
                                      <code title={info.primary}>{info.primary}</code>
                                      {info.provider && <span className="ur-prov">{info.provider}</span>}
                                    </span>
                                  </td>
                                  <td className="mono">{row.runs}</td>
                                  <td className="mono">
                                    {compact(uncachedInput(row.tokens))}
                                    {!!row.incompleteInputEntries && <span className="ur-partial" aria-label={t('Partial split', 'Thiếu tách Input/Cache')}>*</span>}
                                  </td>
                                  <td className="mono">{compact(row.tokens.cached)}</td>
                                  <td className="mono">{compact(row.tokens.output)}</td>
                                  <td className="mono">{money(row.cost.marketUsd)}</td>
                                </tr>
                              );
                            })}
                          </tbody>
                        </table>
                      </div>
                    </td>
                  </tr>
                )}
              </Fragment>
            );
          })}
        </tbody>
      </table>
    </div>
    {hasPartial && <p className="ur-table-footnote"><span className="ur-partial">*</span> {t('Incomplete input/cache split or partial pricing coverage', 'Thiếu tách Input/Cache hoặc chưa định giá đủ các mục')}</p>}
  </div>;
}

/** Daily IN / Cache / OUT grouped bars; a day with no usage keeps a gap, not a zero bar. */
function UsageBarChart({ rows, onInspectDay, t, money }: { rows: readonly UsageDayBar[]; onInspectDay?: (day: string) => void; t: (en: string, vi: string) => string; money: (value: number | null | undefined) => string }) {
  const [activeIndex, setActiveIndex] = useState<number | null>(null);
  const max = dailyBarMax(rows);
  const lastPopulated = useMemo(() => {
    for (let i = rows.length - 1; i >= 0; i--) if (rows[i]?.hasData) return i;
    return -1;
  }, [rows]);
  if (max <= 0) return <div className="ur-empty">{t('No token data in this range.', 'Chưa có token trong khoảng ngày này.')}</div>;
  const count = Math.max(1, rows.length);
  const group = 900 / count;
  const bar = Math.max(4, Math.min(26, group * 0.24));
  const height = (value: number | null) => value === null || value <= 0 ? 0 : Math.max(3, value / max * 180);
  const label = (index: number) => count <= 10 || index % 5 === 0;
  const effectiveIndex = activeIndex !== null && rows[activeIndex]?.hasData ? activeIndex : lastPopulated;
  const activeRow = effectiveIndex >= 0 ? rows[effectiveIndex] : null;
  const isPinnedHover = activeIndex !== null && rows[activeIndex]?.hasData;
  return <>
    <div className="ur-chart-head">
      <div className="ur-legend"><span className="in"><i />{t('IN (no cache)', 'IN (không Cache)')}</span><span className="cache"><i />Cache</span><span className="out"><i />OUT</span></div>
      {activeRow && <div className="ur-day-detail" aria-live="polite">
        <span className="ur-day-tag">{isPinnedHover ? activeRow.label : `${t('Latest', 'Gần nhất')} · ${activeRow.label}`}</span>
        <span><b>IN</b> {compact(activeRow.input)}</span>
        <span><b>Cache</b> {compact(activeRow.cached)}</span>
        <span><b>OUT</b> {compact(activeRow.output)}</span>
        <span><b>{t('Cost', 'Chi phí')}</b> {money(activeRow.cost)}</span>
        {onInspectDay && (
          <button
            type="button"
            className="ur-day-inspect"
            aria-label={t(`Inspect day ${activeRow.label}`, `Chi tiết ngày ${activeRow.label}`)}
            onClick={() => onInspectDay(activeRow.day)}
          >
            {t(`Details ${activeRow.label}`, `Chi tiết ngày ${activeRow.label}`)}
          </button>
        )}
      </div>}
    </div>
    <svg className="ur-chart" viewBox="0 0 980 232" role="img" aria-label={t('Daily input, cache and output tokens', 'Token input, cache và output theo ngày')}>
      {[0, 1, 2].map(index => <g key={index}><line className="grid" x1="64" x2="964" y1={208 - index * 90} y2={208 - index * 90} /><text className="lbl" x="56" y={212 - index * 90} textAnchor="end">{compact(max * index / 2)}</text></g>)}
      <line className="axis" x1="64" x2="964" y1="208" y2="208" />
      {rows.map((row, index) => {
        const groupX = 64 + index * group;
        const x0 = groupX + (group - bar * 3) / 2;
        const hi = height(row.input); const hc = height(row.cached); const ho = height(row.output);
        const isActive = isPinnedHover && activeIndex === index;
        return <g
          key={row.day}
          className={`ur-day-group${row.hasData ? ' is-interactive' : ''}${isActive ? ' is-active' : ''}`}
          tabIndex={row.hasData ? 0 : undefined}
          onMouseEnter={row.hasData ? () => setActiveIndex(index) : undefined}
          onMouseLeave={row.hasData ? () => setActiveIndex(null) : undefined}
          onFocus={row.hasData ? () => setActiveIndex(index) : undefined}
          onBlur={row.hasData ? () => setActiveIndex(null) : undefined}
        ><title>{`${row.day} · ${row.runs} ${t('runs', 'lần chạy')}`}</title>
          {row.hasData && <rect className="ur-day-hit" x={groupX + 2} y="16" width={Math.max(4, group - 4)} height="192" rx="6" />}
          {hi > 0 && <rect className="b-in" x={x0} y={208 - hi} width={bar} height={hi} rx="2" />}
          {hc > 0 && <rect className="b-cache" x={x0 + bar} y={208 - hc} width={bar} height={hc} rx="2" />}
          {ho > 0 && <rect className="b-out" x={x0 + bar * 2} y={208 - ho} width={bar} height={ho} rx="2" />}
          {label(index) && <text className="lbl" x={x0 + bar * 1.5} y="226" textAnchor="middle">{row.label}</text>}
        </g>;
      })}
    </svg>
  </>;
}

/**
 * The primary report: IN / Cache / OUT split and a market-value estimate. The
 * estimate is a budget at public prices, never an invoice, and it reports its
 * own coverage. EN shows USD; VI converts for display only with an editable,
 * remembered reference rate. A report whose window no longer matches `days` is
 * never shown, so a 7-day total can never wear a 30-day label.
 */
export function UsageMarketPanel({ usage, days, language, t }: { usage: UsageReportState; days: number; language: string; t: (en: string, vi: string) => string }) {
  const [rate, setRate] = useState(() => readStoredRate() ?? DEFAULT_USD_VND.rate);
  const [rateDraft, setRateDraft] = useState(() => String(rate));
  const [dailyOpen, setDailyOpen] = useState(false);
  const [onlyActiveDays, setOnlyActiveDays] = useState(true);
  const [selectedDay, setSelectedDay] = useState<string | null>(null);
  const [expandedDays, setExpandedDays] = useState<Record<string, boolean>>({});
  const parsedRate = parseVndRate(rateDraft);
  const money = (value: number | null | undefined) => formatMoney(value, language, rate);
  const applyRate = (value: string) => { setRateDraft(value); const next = parseVndRate(value); if (next !== null) { setRate(next); writeStoredRate(next); } };
  const report = reportForWindow(usage.report, days);
  const tokens = report?.totals.tokens ?? null;
  const cost = report?.totals.cost ?? null;
  const bars = report ? buildDailyBars(report.daily) : [];
  const activeDayCount = report ? report.daily.filter(hasDayActivity).length : 0;
  const inspectDay = (day: string) => {
    setDailyOpen(true);
    setSelectedDay(day);
    setExpandedDays(prev => ({ ...prev, [day]: true }));
  };
  const toggleDay = (day: string) => {
    setSelectedDay(day);
    setExpandedDays(prev => ({ ...prev, [day]: !prev[day] }));
  };
  return <section className="panel usage-report" aria-label={t('Market value and token split', 'Giá thị trường và chia token')}>
    <div className="ur-fx">
      <div className="ur-fx-controls">
        <label><span>{t('Display rate (VND per USD)', 'Tỷ giá hiển thị (VND/USD)')}</span><input inputMode="decimal" aria-label={t('Display rate VND per USD', 'Tỷ giá hiển thị VND trên USD')} value={rateDraft} onChange={event => applyRate(event.target.value)} /></label>
        {parsedRate === null && <span className="ur-fx-error" role="alert">{t('Enter a positive rate', 'Nhập tỷ giá dương hợp lệ')}</span>}
      </div>
      <span className="ur-fx-src">{rate === DEFAULT_USD_VND.rate ? t('Reference', 'Tham chiếu') : t('Custom rate · Reference', 'Tỷ giá tùy chỉnh · Tham chiếu')}: <a href={DEFAULT_USD_VND.source} target="_blank" rel="noreferrer">Vietcombank</a> · {DEFAULT_USD_VND.updatedAt}</span>
    </div>
    {usage.error && <div className="ur-error" role="alert"><span>{usage.error}</span><button className="btn" onClick={usage.retry}>{t('Retry', 'Thử lại')}</button></div>}
    {report ? (hasUsageEntries(report) ? <>
      <div className="ur-kpis">
        <div className="ur-kpi in"><span className="k"><i className="ur-dot" aria-hidden="true" />{t('Input (no cache)', 'Input (không Cache)')}</span><span className="v">{compact(uncachedInput(tokens))}</span><span className="n">{report.totals.incompleteInputEntries ? t(`Partial · ${report.totals.incompleteInputEntries} entries missing a split`, `Chưa đầy đủ · ${report.totals.incompleteInputEntries} mục thiếu breakdown`) : t('Separate from cache', 'Tách riêng khỏi Cache')}</span></div>
        <div className="ur-kpi cache"><span className="k"><i className="ur-dot" aria-hidden="true" />Cache</span><span className="v">{compact(tokens?.cached)}</span><span className="n">{t('Cached input read', 'Input đọc từ cache')}</span></div>
        <div className="ur-kpi out"><span className="k"><i className="ur-dot" aria-hidden="true" />Output</span><span className="v">{compact(tokens?.output)}</span><span className="n">{t('Reasoning is not added on top', 'Không cộng thêm reasoning')}</span></div>
        <div className="ur-kpi cost"><span className="k"><i className="ur-dot" aria-hidden="true" />{t('Market value (USD)', 'Giá thị trường (VND)')}</span><span className="v">{money(cost?.marketUsd)}</span><span className="n">{coverageLabel(cost, t)}</span></div>
      </div>
      <div className="ur-analysis"><div className="ur-daily"><UsageBarChart rows={bars} onInspectDay={inspectDay} t={t} money={money} /></div><UsageSplitTable caption={t('Split by agent', 'Chia theo agent')} rows={report.byAgent} t={t} money={money} /></div>
      <div className="ur-details-row">
        <details className="ur-daily-details" open={dailyOpen} onToggle={event => setDailyOpen(event.currentTarget.open)}>
          <summary><span className="ur-summary-title"><span className="ur-chevron" aria-hidden="true"><Icon name="chevron-right" size={14} /></span>{t('Daily breakdown', 'Thống kê chi tiết theo ngày')}</span><span className="ur-daily-count">{activeDayCount}/{report.daily.length} {t('days', 'ngày')}</span></summary>
          <UsageDailyTable
            days={report.daily}
            onlyActive={onlyActiveDays}
            onFilterChange={setOnlyActiveDays}
            selectedDay={selectedDay}
            expandedDays={expandedDays}
            onToggleDay={toggleDay}
            t={t}
            money={money}
          />
        </details>
        <details className="ur-model-details"><summary><span className="ur-summary-title"><span className="ur-chevron" aria-hidden="true"><Icon name="chevron-right" size={14} /></span>{t('Split by model', 'Chia theo model')}</span><span className="ur-summary-count">{report.byModel.length} {t(report.byModel.length === 1 ? 'model' : 'models', 'model')}</span></summary><UsageSplitTable caption={t('Split by model', 'Chia theo model')} rows={report.byModel} t={t} money={money} /></details>
      </div>
    </> : <div className="ur-empty">{t('No usage in this range. Run a job with a CLI that reports tokens to populate the split.', 'Chưa có mức sử dụng trong khoảng này. Chạy công việc với CLI có báo token để hiển thị.')}</div>)
      : !usage.error ? <div className="ur-loading">{t('Loading usage...', 'Đang tải mức sử dụng...')}</div> : null}
  </section>;
}

function SessionUsagePanel({ session, t }: { session: SessionUsageSummary | undefined; t: (en: string, vi: string) => string }) {
  return (
    <section className="panel ur-session-panel" data-testid="session-usage-panel" aria-label={t('Current session usage', 'Mức sử dụng phiên hiện tại')}>
      <div className="ur-session-head">
        <h4>{t('Current session', 'Phiên hiện tại')}</h4>
        <span className="ur-session-uptime">
          {t('Uptime', 'Thời lượng')}: <b>{duration(session?.uptimeMs)}</b>
        </span>
      </div>
      {session ? (
        <>
          <div className="ur-session-grid">
            <div className="ur-session-stat">
              <span className="k">{t('Total tokens', 'Tổng token phiên')}</span>
              <span className="v">{session.totalTokens !== null ? compact(session.totalTokens) : '—'}</span>
            </div>
            <div className="ur-session-stat">
              <span className="k">{t('Runs', 'Lượt chạy')}</span>
              <span className="v">{session.runCount}</span>
              <span className="n">{session.activeRunCount} {t('active', 'đang chạy')} · {session.completedRunCount} {t('done', 'xong')}</span>
            </div>
            <div className="ur-session-stat">
              <span className="k">{t('Avg / run', 'TB / lượt')}</span>
              <span className="v">{session.tokensPerRun !== null ? compact(session.tokensPerRun) : '—'}</span>
            </div>
            <div className="ur-session-stat">
              <span className="k">Input / Cache</span>
              <span className="v">{compact(session.inputTokens)} / {compact(session.cachedInputTokens)}</span>
            </div>
            <div className="ur-session-stat">
              <span className="k">Output / Reasoning</span>
              <span className="v">{compact(session.outputTokens)} / {compact(session.reasoningTokens)}</span>
            </div>
          </div>
          {(session.byAgent.length > 0 || session.byModel.length > 0) && (
            <div className="ur-session-splits">
              {session.byAgent.length > 0 && (
                <div className="ur-session-chips">
                  <span className="ur-session-split-title">{t('By agent', 'Theo agent')}:</span>
                  {session.byAgent.map((item) => (
                    <span className="ur-session-chip" key={item.agent}>
                      <Logo agent={item.agent} small />
                      <span>{agentNames[item.agent] ?? item.agent}</span>
                      <b>{item.totalTokens !== null ? `${compact(item.totalTokens)} tok` : '—'}</b>
                      <small>{item.runCount} {t('runs', 'lượt')}{item.activeRunCount > 0 ? ` (${item.activeRunCount} ${t('live', 'chạy')})` : ''}</small>
                    </span>
                  ))}
                </div>
              )}
              {session.byModel.length > 0 && (
                <div className="ur-session-chips">
                  <span className="ur-session-split-title">{t('By model', 'Theo model')}:</span>
                  {session.byModel.map((item) => (
                    <span className="ur-session-chip" key={`${item.agent}:${item.model}`}>
                      <code>{item.model}</code>
                      <b>{item.totalTokens !== null ? `${compact(item.totalTokens)} tok` : '—'}</b>
                      <small>{item.runCount} {t('runs', 'lượt')}</small>
                    </span>
                  ))}
                </div>
              )}
            </div>
          )}
        </>
      ) : (
        <p className="ur-session-empty">{t('Waiting for session telemetry…', 'Đang chờ số liệu phiên…')}</p>
      )}
    </section>
  );
}

export function Resources({ cli, state, snapshot, error, onRefresh }: { cli: CliWorkspace; state: FleetState; snapshot: ObservabilitySnapshot | null; error: string | null; onRefresh: () => void }) {
  const { t, language } = useLanguage(); const [days, setDays] = useState(7); const stats = useStats(days);
  // Pass the actual collections, not a row count: editing an existing run or
  // model-usage row replaces the object and must refetch the report.
  const usageRevision = useMemo(() => ({ runs: state.runsByTask, modelUsage: state.modelUsageByTask }), [state.runsByTask, state.modelUsageByTask]);
  const usage = useUsageReport(days, usageRevision);
  const qoder = cli.snapshot?.tools.find(tool => tool.agent === 'qodercli'); const window = creditWindow(qoder?.lastCheck);
  const runTotal = stats.loaded && !stats.error ? stats.rows.reduce((sum, row) => sum + row.runs, 0) : null;
  const timed = stats.rows.filter(row => known(row.avgDurationMs) && row.runs > 0); const timedCount = timed.reduce((sum, row) => sum + row.runs, 0);
  const average = timedCount && !stats.error ? timed.reduce((sum, row) => sum + row.avgDurationMs! * row.runs, 0) / timedCount : null;
  const today = new Date().setHours(0, 0, 0, 0);
  const refresh = () => { onRefresh(); stats.retry(); usage.retry(); };
  const exportUsage = () => { if (snapshot) { const report = { ...snapshot, usageReport: reportForWindow(usage.report, days) }; exportReport(report); } };
  return <div className="wrap resources-page usage-page" data-page="usage"><PageHead title="RE" accent="SOURCES" label={t('Resources & usage', 'Tài nguyên & sử dụng')} eyebrow={t('Budget & hardware', 'Ngân sách & phần cứng')} actions={<><PeriodPicker days={days} onChange={setDays} /><span className="stamp">{t(`Last ${days} days`, `${days} ngày gần nhất`)} {clock(snapshot?.sampledAt).slice(0, 5)}</span><button className="btn ghost" disabled={!snapshot || !reportForWindow(usage.report, days)} onClick={exportUsage} aria-label={t('Export report', 'Xuất báo cáo')}><Icon name="download" size={14} />{t('Export report', 'Xuất báo cáo')}</button><button className="btn" onClick={refresh} aria-label={t('Refresh', 'Làm mới')}><Icon name="refresh" size={14} />{t('Refresh', 'Làm mới')}</button></>} />
    {(error || stats.error) && <Notice message={error ?? stats.error!} error onRetry={refresh} />}
    <UsageMarketPanel usage={usage} days={days} language={language} t={t} />
    <div className="kpis kpis-3 usage-kpis"><section className="panel"><h4>{t('Qoder credits left', 'Credit Qoder còn lại')}</h4><div className="kpi"><b>{known(qoder?.lastCheck?.credits.remaining) ? qoder.lastCheck.credits.remaining.toLocaleString(language) : '—'}</b>{known(window?.limit) && <small>/ {window.limit.toLocaleString(language)}</small>}</div>{known(window?.remainingPct) ? <Meter pct={window?.remainingPct} /> : <span className="ur-qoder-status">{t('No active quota window', 'Chưa có dữ liệu hạn mức')}</span>}<p className="ksub">{t('Current plan state, not window-scoped', 'Trạng thái gói hiện tại, độc lập với khoảng ngày')}</p></section><section className="panel"><h4>{t('Jobs run', 'Lần chạy')}</h4><div className="kpi"><b>{runTotal ?? '—'}</b><small>{t('across all agents', 'trên các agent')}</small></div><p className="ksub">{state.tasks.filter(task => task.createdAt >= today).length} {t('jobs today', 'công việc hôm nay')}</p></section><section className="panel"><h4>{t('Avg duration', 'Thời gian trung bình')}</h4><div className="kpi"><b>{duration(average)}</b><small>/ {t('run', 'lần chạy')}</small></div><p className="ksub">{t('Measured from recorded runs', 'Đo từ các lần chạy đã ghi nhận')}</p></section></div>
    <SessionUsagePanel session={snapshot?.session} t={t} />
    <details className="panel diagnostics"><summary>{t('Hardware measurements & model breakdown', 'Số đo phần cứng & chi tiết model')}</summary>{snapshot && <><div className="diagnostic-charts"><div><h4>CPU · {snapshot.resource.cpuPercent?.toFixed(1) ?? '—'}%</h4><ResourceChart history={snapshot.history} kind="cpu" /></div><div title={memoryTooltip(snapshot.resource, language)}><h4>RAM · {formatBytes(snapshot.resource.privateMemoryBytes ?? snapshot.resource.memoryBytes)}</h4><MemoryBreakdown resource={snapshot.resource} /><ResourceChart history={snapshot.history.map(sample => ({ ...sample, memoryBytes: sample.privateMemoryBytes ?? sample.memoryBytes }))} kind="memory" /></div></div><div className="tscroll"><table className="table" aria-label={t('Usage by model', 'Mức sử dụng theo model')}><thead><tr><th>Model</th><th>{t('Source', 'Nguồn')}</th><th>Input</th><th>Output</th><th>{t('Billable credits', 'Credit thanh toán')}</th><th>{t('Nominal credits', 'Credit danh nghĩa')}</th></tr></thead><tbody>{snapshot.usageByModel.map((row, index) => <tr key={index}><td>{row.model ?? t('Unattributed model', 'Chưa gán được model')}</td><td>{row.attribution}</td><td>{compact(row.inputTokens)}</td><td>{compact(row.outputTokens)}</td><td>{row.credits ?? '—'}</td><td>{row.reportedCredits ?? '—'}</td></tr>)}</tbody></table></div><p className="tablenote">{t('Model breakdown is all recorded history; the time range above applies to the main report.', 'Chi tiết model là toàn bộ lịch sử; khoảng ngày phía trên áp dụng cho báo cáo chính.')}</p></>}</details>
  </div>;
}
