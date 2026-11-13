import { useMemo, useState } from 'react';
import type { ObservabilitySnapshot, ResourceSample } from '../../../shared/observability.js';
import type { UsageReportAgent, UsageReportModel } from '../../../shared/usage-report.js';
import { DEFAULT_USD_VND } from '../../../shared/usage-report.js';
import type { CliWorkspace } from '../cli-workspace.js';
import type { FleetState } from '../store.js';
import { Icon } from '../components/Icon.js';
import { ResourceChart } from '../components/usage/ResourceChart.js';
import { exportReport, formatBytes } from '../observability.js';
import { Logo, Meter, Notice, PageHead, PeriodPicker } from './Common.js';
import { useLanguage } from './language.js';
import { agentNames, clock, compact, creditWindow, duration, known, useStats } from './model.js';
import { buildDailyBars, costCoverage, coverageLabel, dailyBarMax, formatMoney, hasUsageEntries, parseVndRate, readStoredRate, reportForWindow, useUsageReport, writeStoredRate, type UsageDayBar, type UsageReportState } from './usage-report.js';
import '../styles/usage-report.css';

export function memoryTooltip(resource: ResourceSample | null | undefined, language: string): string {
  const privateMemory = resource?.privateMemoryBytes !== undefined;
  const label = language === 'vi'
    ? privateMemory ? 'Bộ nhớ riêng · 3 tiến trình nặng nhất' : 'Working Set · 3 tiến trình nặng nhất'
    : privateMemory ? 'Private memory · Top 3 processes' : 'Working set · Top 3 processes';
  const processes = resource?.topProcesses ?? [];
  return `${label}\n${processes.length ? processes.map(process => `${process.name} (${process.pid}): ${formatBytes(process.privateMemoryBytes ?? process.memoryBytes)}`).join('\n') : language === 'vi' ? 'Chưa có dữ liệu tiến trình' : 'Process data unavailable'}`;
}

export function MemoryBreakdown({ resource }: { resource: ResourceSample | null | undefined }) {
  return <small style={{ display: 'block', marginTop: 4, fontSize: 11, lineHeight: 1.4, color: 'var(--muted)' }}>App {formatBytes(resource?.appMemoryBytes)} · Agent {formatBytes(resource?.agentMemoryBytes)}</small>;
}

type UsageSplitRow = UsageReportAgent | UsageReportModel;

function usageRowName(row: UsageSplitRow): { primary: string; provider: string | null } {
  return 'model' in row
    ? { primary: row.model, provider: row.provider }
    : { primary: agentNames[row.agent] ?? row.agent, provider: null };
}

/** One split table reused for the agent and model views; both use the same range. */
function UsageSplitTable({ caption, rows, t, money }: { caption: string; rows: readonly UsageSplitRow[]; t: (en: string, vi: string) => string; money: (value: number | null | undefined) => string }) {
  return <div className="ur-table-wrap"><h5>{caption}</h5><div className="ur-tscroll"><table className="ur-table" aria-label={caption}><thead><tr>
    <th>{t('Agent / Model', 'Agent / Model')}</th><th>{t('IN (incl. cache)', 'IN (gồm Cache)')}</th><th>Cache</th><th>OUT</th><th>{t('Cost', 'Chi phí')}</th><th>{t('Runs', 'Lần chạy')}</th><th>{t('Priced', 'Định giá')}</th>
  </tr></thead><tbody>{rows.length === 0
    ? <tr><td className="ur-empty-row" colSpan={7}>{t('No entries in range', 'Không có mục trong khoảng')}</td></tr>
    : rows.map((row, index) => {
      const info = usageRowName(row);
      const cov = costCoverage(row.cost);
      return <tr key={index}>
        <td><span className="ur-model"><Logo agent={row.agent} small /><code title={info.primary}>{info.primary}</code>{info.provider && <span className="ur-prov">{info.provider}</span>}</span></td>
        <td className="mono">{compact(row.tokens.input)}</td>
        <td className="mono">{compact(row.tokens.cached)}</td>
        <td className="mono">{compact(row.tokens.output)}</td>
        <td className="mono">{money(row.cost.marketUsd)}</td>
        <td className="mono">{row.runs}</td>
        <td className="mono">{cov.known ? <span className={cov.complete ? undefined : 'ur-partial'}>{cov.priced}/{cov.total}</span> : '—'}</td>
      </tr>;
    })}</tbody></table></div></div>;
}

/** Daily IN / Cache / OUT grouped bars; a day with no usage keeps a gap, not a zero bar. */
function UsageBarChart({ rows, t }: { rows: readonly UsageDayBar[]; t: (en: string, vi: string) => string }) {
  const max = dailyBarMax(rows);
  if (max <= 0) return <div className="ur-empty">{t('No token data in this range.', 'Chưa có token trong khoảng ngày này.')}</div>;
  const count = Math.max(1, rows.length);
  const group = 1230 / count;
  const bar = Math.max(3, group * 0.22);
  const height = (value: number | null) => value === null || value <= 0 ? 0 : Math.max(1.5, value / max * 170);
  const label = (index: number) => count <= 10 || index % 5 === 0;
  return <>
    <div className="ur-legend"><span className="in"><i />{t('IN (incl. cache)', 'IN (gồm Cache)')}</span><span className="cache"><i />Cache</span><span className="out"><i />OUT</span></div>
    <svg className="ur-chart" viewBox="0 0 1320 240" role="img" aria-label={t('Daily input, cache and output tokens', 'Token input, cache và output theo ngày')}>
      {[0, 1, 2].map(index => <g key={index}><line className="grid" x1="70" x2="1300" y1={195 - index * 85} y2={195 - index * 85} /><text className="lbl" x="62" y={199 - index * 85} textAnchor="end">{compact(max * index / 2)}</text></g>)}
      <line className="axis" x1="70" x2="1300" y1="195" y2="195" />
      {rows.map((row, index) => {
        const x0 = 70 + index * group + (group - bar * 3) / 2;
        const hi = height(row.input); const hc = height(row.cached); const ho = height(row.output);
        return <g key={row.day}><title>{`${row.day} · ${row.runs} ${t('runs', 'lần chạy')}`}</title>
          {hi > 0 && <rect className="b-in" x={x0} y={195 - hi} width={bar} height={hi} rx="2" />}
          {hc > 0 && <rect className="b-cache" x={x0 + bar} y={195 - hc} width={bar} height={hc} rx="2" />}
          {ho > 0 && <rect className="b-out" x={x0 + bar * 2} y={195 - ho} width={bar} height={ho} rx="2" />}
          {count <= 10 && hi > 0 && <text className="val" x={x0 + bar / 2} y={191 - hi} textAnchor="middle">{compact(row.input)}</text>}
          {label(index) && <text className="lbl" x={x0 + bar * 1.5} y="216" textAnchor="middle">{row.label}</text>}
        </g>;
      })}
    </svg>
    <p className="ur-chart-note">{t('Each day shows IN, the Cache subset inside it, and OUT. Input already contains cache, so the three are not summed.', 'Mỗi ngày hiển thị IN, phần Cache nằm trong IN và OUT. Input đã chứa cache nên ba cột không cộng lại.')}</p>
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
  const parsedRate = parseVndRate(rateDraft);
  const money = (value: number | null | undefined) => formatMoney(value, language, rate);
  const applyRate = (value: string) => { setRateDraft(value); const next = parseVndRate(value); if (next !== null) { setRate(next); writeStoredRate(next); } };
  const report = reportForWindow(usage.report, days);
  const tokens = report?.totals.tokens ?? null;
  const cost = report?.totals.cost ?? null;
  const bars = report ? buildDailyBars(report.daily) : [];
  return <section className="panel usage-report" aria-label={t('Market value and token split', 'Giá thị trường và chia token')}>
    <div className="ur-head"><div><h4>{t('Token usage & market cost', 'Token & chi phí thị trường')}</h4><p className="ur-caveat">{t('Estimated API cost, including free and subscription usage. Missing prices are excluded. Input includes cache; never add cache twice.', 'Chi phí API dự trù, gồm cả lượt miễn phí và gói trọn. Phần thiếu giá chưa được tính. Input đã bao gồm Cache; không cộng Cache lần hai.')}</p></div><span className="stamp">{t(`Last ${days} days`, `${days} ngày gần nhất`)}</span></div>
    <div className="ur-fx"><label><span>{t('Display rate (VND per USD)', 'Tỷ giá hiển thị (VND/USD)')}</span><input inputMode="decimal" aria-label={t('Display rate VND per USD', 'Tỷ giá hiển thị VND trên USD')} value={rateDraft} onChange={event => applyRate(event.target.value)} /></label>{parsedRate === null && <span className="ur-fx-error" role="alert">{t('Enter a positive rate', 'Nhập tỷ giá dương hợp lệ')}</span>}<span className="ur-fx-src">{rate === DEFAULT_USD_VND.rate ? t('Reference', 'Tham chiếu') : t('Custom rate · Reference', 'Tỷ giá tùy chỉnh · Tham chiếu')}: <a href={DEFAULT_USD_VND.source} target="_blank" rel="noreferrer">Vietcombank</a> · {DEFAULT_USD_VND.updatedAt}</span></div>
    {usage.error && <div className="ur-error" role="alert"><span>{usage.error}</span><button className="btn" onClick={usage.retry}>{t('Retry', 'Thử lại')}</button></div>}
    {report ? (hasUsageEntries(report) ? <>
      <div className="ur-kpis">
        <div className="ur-kpi in"><span className="k">{t('Input (incl. cache)', 'Input (gồm Cache)')}</span><span className="v">{compact(tokens?.input)}</span><span className="n">{t('Cache is a subset, not added again', 'Cache là tập con, không cộng thêm')}</span></div>
        <div className="ur-kpi cache"><span className="k">Cache</span><span className="v">{compact(tokens?.cached)}</span><span className="n">{t('Part of input', 'Nằm trong Input')}</span></div>
        <div className="ur-kpi out"><span className="k">Output</span><span className="v">{compact(tokens?.output)}</span><span className="n">{t('Reasoning is not added on top', 'Không cộng thêm reasoning')}</span></div>
        <div className="ur-kpi cost"><span className="k">{t('Market value (USD)', 'Giá thị trường (VND)')}</span><span className="v">{money(cost?.marketUsd)}</span><span className="n">{coverageLabel(cost, t)}</span></div>
      </div>
      <UsageBarChart rows={bars} t={t} />
      <UsageSplitTable caption={t('Split by agent', 'Chia theo agent')} rows={report.byAgent} t={t} money={money} />
      <UsageSplitTable caption={t('Split by model', 'Chia theo model')} rows={report.byModel} t={t} money={money} />
    </> : <div className="ur-empty">{t('No usage in this range. Run a job with a CLI that reports tokens to populate the split.', 'Chưa có mức sử dụng trong khoảng này. Chạy công việc với CLI có báo token để hiển thị.')}</div>)
      : !usage.error ? <div className="ur-loading">{t('Loading usage...', 'Đang tải mức sử dụng...')}</div> : null}
  </section>;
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
  return <div className="wrap resources-page usage-page" data-page="usage"><PageHead title="RE" accent="SOURCES" label={t('Resources & usage', 'Tài nguyên & sử dụng')} eyebrow={t('Budget & hardware', 'Ngân sách & phần cứng')} actions={<><PeriodPicker days={days} onChange={setDays} /><span className="stamp">{t(`Last ${days} days`, `${days} ngày gần nhất`)} {clock(snapshot?.sampledAt).slice(0, 5)}</span><button className="btn ghost" disabled={!snapshot || !reportForWindow(usage.report, days)} onClick={exportUsage}><Icon name="download" size={14} />{t('Export report', 'Xuất báo cáo')}</button><button className="btn" onClick={refresh}><Icon name="refresh" size={14} />{t('Refresh', 'Làm mới')}</button></>} />
    {(error || stats.error) && <Notice message={error ?? stats.error!} error onRetry={refresh} />}
    <UsageMarketPanel usage={usage} days={days} language={language} t={t} />
    <div className="kpis kpis-3"><section className="panel"><h4>{t('Qoder credits left', 'Credit Qoder còn lại')}</h4><div className="kpi"><b>{known(qoder?.lastCheck?.credits.remaining) ? qoder.lastCheck.credits.remaining.toLocaleString(language) : '—'}</b>{known(window?.limit) && <small>/ {window.limit.toLocaleString(language)}</small>}</div><Meter pct={window?.remainingPct} /><p className="ksub">{t('Current plan state, not window-scoped', 'Trạng thái gói hiện tại, độc lập với khoảng ngày')}</p></section><section className="panel"><h4>{t('Jobs run', 'Lần chạy')}</h4><div className="kpi"><b>{runTotal ?? '—'}</b><small>{t('across all agents', 'trên các agent')}</small></div><p className="ksub">{state.tasks.filter(task => task.createdAt >= today).length} {t('jobs today', 'công việc hôm nay')}</p></section><section className="panel"><h4>{t('Avg duration', 'Thời gian trung bình')}</h4><div className="kpi"><b>{duration(average)}</b><small>/ {t('run', 'lần chạy')}</small></div><p className="ksub">{t('Measured from recorded runs', 'Đo từ các lần chạy đã ghi nhận')}</p></section></div>
    <details className="panel diagnostics"><summary>{t('Hardware measurements & model breakdown', 'Số đo phần cứng & chi tiết model')}</summary>{snapshot && <><div className="diagnostic-charts"><div><h4>CPU · {snapshot.resource.cpuPercent?.toFixed(1) ?? '—'}%</h4><ResourceChart history={snapshot.history} kind="cpu" /></div><div title={memoryTooltip(snapshot.resource, language)}><h4>RAM · {formatBytes(snapshot.resource.privateMemoryBytes ?? snapshot.resource.memoryBytes)}</h4><MemoryBreakdown resource={snapshot.resource} /><ResourceChart history={snapshot.history.map(sample => ({ ...sample, memoryBytes: sample.privateMemoryBytes ?? sample.memoryBytes }))} kind="memory" /></div></div><div className="tscroll"><table className="table" aria-label={t('Usage by model', 'Mức sử dụng theo model')}><thead><tr><th>Model</th><th>{t('Source', 'Nguồn')}</th><th>Input</th><th>Output</th><th>{t('Billable credits', 'Credit thanh toán')}</th><th>{t('Nominal credits', 'Credit danh nghĩa')}</th></tr></thead><tbody>{snapshot.usageByModel.map((row, index) => <tr key={index}><td>{row.model ?? t('Unattributed model', 'Chưa gán được model')}</td><td>{row.attribution}</td><td>{compact(row.inputTokens)}</td><td>{compact(row.outputTokens)}</td><td>{row.credits ?? '—'}</td><td>{row.reportedCredits ?? '—'}</td></tr>)}</tbody></table></div><p className="tablenote">{t('Model breakdown is all recorded history; the time range above applies to the main report.', 'Chi tiết model là toàn bộ lịch sử; khoảng ngày phía trên áp dụng cho báo cáo chính.')}</p></>}</details>
  </div>;
}
