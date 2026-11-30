import { useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import type { DashboardAgent, DashboardTool, KeyPool } from '../../../shared/dashboard.js';
import type { ObservabilitySnapshot } from '../../../shared/observability.js';
import type { Plan, Run, Task } from '../../../shared/types.js';
import type { CliWorkspace } from '../cli-workspace.js';
import { statusTone, useTaskFileCounts, type RunsLoadState } from '../store.js';
import { agentNames, formatGroupName, sortOffers, formatContext, buildDailyTokenSeries, compact, creditWindow, duration, elapsed, fileCountLabel, known, quotaRows, rate, toolHealth, useStats } from './model.js';
import { activeTasks, failedLastDay, hourMinute, lastFinishedAt, latestRun, recentFinished, reviewTasks, stalledRunning, summarizeToday } from './dashboard-data.js';
import { DailyTokenChart } from './DailyTokenChart.js';
import { QuotaOverview } from './QuotaOverview.js';
import { Status } from './JobStatus.js';
import { Gauge, Logo, Meter, Notice, PageHead, Ring } from './Common.js';
import { useLanguage } from './language.js';

export function ToolQuota({ tool, expanded = false }: { tool: DashboardTool; expanded?: boolean }) {
  const { t, language } = useLanguage(); const check = tool.lastCheck; const rows = quotaRows(check);
  if (!check) return <div className="tool-empty">{t('Not checked yet. Check reads the CLI on this machine.', 'Chưa kiểm tra. Nhấn Kiểm tra để đọc CLI trên máy.')}</div>;
  if (check.status === 'error') return <Notice message={check.probes.find(probe => !probe.ok)?.summary ?? t('The last check failed.', 'Lần kiểm tra trước bị lỗi.')} error />;
  if (tool.agent === 'agy' && rows.length) {
    const groups = [...new Set(rows.map(row => row.group))];
    return <table className="mtx" aria-label={t('Quota by model', 'Hạn mức theo model')}><thead><tr><th /><th>{t('5 hours', '5 giờ')}</th><th>{t('Week', 'Tuần')}</th></tr></thead><tbody>{groups.map(group => <tr key={group}><td>{formatGroupName(group).replace(' and ', ' & ').replace(/ models$/i, '')}</td>{(['5h', 'week'] as const).map(window => { const row = rows.find(row => row.group === group && row.window === window); return <td key={window} title={row?.resetAt ?? undefined}><Ring pct={row?.remainingPct} small label={`${group} · ${window}${row?.resetAt ? ` · ↻ ${row.resetAt}` : ''}`} /></td>; })}</tr>)}</tbody></table>;
  }
  if (tool.agent === 'qodercli') {
    const window = creditWindow(check); const credit = check.credits.remaining;
    return <div><div className="g-cap credit-caption">{t('Credits remaining', 'Credit còn lại')}</div><div className="credit"><b>{known(credit) ? credit.toLocaleString(language) : '—'}</b>{known(window?.limit) && <small>/ {window.limit.toLocaleString(language)}</small>}</div><Meter pct={window?.remainingPct ?? (rows.length === 1 ? rows[0]?.remainingPct : null)} /><div className="creditline"><span>{known(window?.used) ? `${window.used.toLocaleString(language)} ${t('used', 'đã dùng')}` : t('Provider-reported credits', 'Credit do CLI báo cáo')}</span>{window?.resetAt && <span title={window.resetAt}>↻ {window.resetAt}</span>}</div>{expanded && rows.length > 1 && rows.map(row => <div className="credit-sub" key={row.group}><span>{row.group} · {row.remainingPct ?? '—'}%</span><Meter pct={row.remainingPct} /></div>)}</div>;
  }
  if (tool.agent === 'opencode' && !rows.length) {
    const pools = check.keyPools ?? [];
    return <div className="pool-overview">{pools.length ? pools.map(pool => <div key={pool.name}><div className="creditline"><strong>{pool.name}</strong><span>{known(pool.remainingPct) ? `${+pool.remainingPct.toFixed(1)}%` : '—'}</span></div><Meter pct={pool.remainingPct} /><div className="creditline"><span>{known(pool.remainingPct) ? `${pool.ok}/${pool.total} ${t('keys', 'key')}` : t('No pool data', 'Chưa có dữ liệu pool')}</span>{pool.resetAt && <span>↻ {pool.resetAt}</span>}</div></div>) : <p className="tool-empty">{check.quota.reason ?? t('No pool data. Run a check to read the local pool.', 'Chưa có dữ liệu pool. Nhấn Kiểm tra để đọc pool cục bộ.')}</p>}</div>;
  }
  return <div className="gauges">{rows.length ? rows.map(row => { const tokens = row.unit === 'tokens' && known(row.used) && known(row.limit) && row.limit > 0; return <Gauge key={`${row.group}/${row.window}`} row={row} used={tokens} pct={tokens ? row.used! / row.limit! * 100 : row.remainingPct} number={tokens ? `${compact(row.used)} / ${compact(row.limit)}` : null} />; }) : <div className="tool-empty">{check.quota.reason ?? t('Quota not reported by this CLI.', 'CLI chưa cung cấp hạn mức.')}</div>}</div>;
}

type Translate = (en: string, vi: string) => string;
const windowLabels: Record<string, [string, string]> = { '5h': ['5-hour', '5 giờ'], day: ['daily', 'ngày'], week: ['weekly', 'tuần'], month: ['monthly', 'tháng'], plan: ['plan', 'gói'] };
const poolScore = (pool: KeyPool) => known(pool.remainingPct) ? pool.remainingPct : pool.exhausted > 0 ? 0 : 101;
/** Compact names for dense rows, where the long title would wrap. */
const shortNames: Record<string, string> = { codex: 'Codex', qodercli: 'Qoder', agy: 'AGY', opencode: 'OpenCode', dsh: 'DSH', fake: 'Test' };
/** One short, data-backed sentence for the "Needs attention" row. */
function attention(tool: DashboardTool, t: Translate): string {
  const generic = t('Low quota or exhausted pool key', 'Hạn mức thấp hoặc key trong pool cạn'); const check = tool.lastCheck;
  if (!check) return generic;
  if (check.status === 'needs-login') return t('Sign-in needed', 'Cần đăng nhập');
  if (check.status === 'error') return check.probes.find(probe => !probe.ok)?.summary ?? t('The last check failed', 'Lần kiểm tra trước bị lỗi');
  const rows = quotaRows(check).filter(row => known(row.remainingPct));
  const row = rows.length ? rows.reduce((worst, item) => item.remainingPct! < worst.remainingPct! ? item : worst) : null;
  if (row) {
    const pct = Math.round(row.remainingPct!); const [en, vi] = windowLabels[row.window] ?? [row.window, row.window];
    if (pct <= 0) {
      if (row.unit === 'credits') return t('Credit exhausted', 'Credit đã cạn');
      if (row.unit === 'tokens') return t('Token quota exhausted', 'Hết hạn mức token');
      return t(`${en} exhausted`, `Hết hạn mức ${vi}`);
    }
    if (pct < 20) {
      if (row.unit === 'credits') return t(`Credit ${pct}% left`, `Credit còn ${pct}%`);
      if (row.unit === 'tokens') return t(`Token ${100 - pct}% used`, `Đã dùng ${100 - pct}% token`);
      return t(`${en} ${pct}% left`, `${vi} còn ${pct}%`);
    }
  }
  const pools = check.keyPools ?? [];
  if (pools.length) {
    const worst = pools.reduce((best, pool) => poolScore(pool) < poolScore(best) ? pool : best);
    if ((known(worst.remainingPct) && worst.remainingPct <= 0) || (worst.ok === 0 && worst.total > 0)) return t('Pool exhausted', 'Hết key pool');
    if (worst.exhausted > 0 || (known(worst.remainingPct) && worst.remainingPct < 20)) return t(`Pool ${worst.ok}/${worst.total} keys`, `Pool còn ${worst.ok}/${worst.total} key`);
  }
  return generic;
}

export function ModelRows({ tool, limit = 2 }: { tool: DashboardTool; limit?: number }) {
  const { t } = useLanguage(); const offers = sortOffers(tool.lastCheck?.models ?? []).slice(0, limit);
  return offers.length ? <div className="models">{offers.map(offer => <div className="m" key={offer.id}><span className="mn" title={offer.id}>{offer.label}</span>{limit > 3 && <span className="tk model-meta">{formatContext(offer.contextTokens)}{offer.source === 'catalog' && <small>{t('Catalog price', 'Giá catalog')}</small>}{offer.promo && <small>{offer.promo}</small>}{known(offer.originalMultiplier) && offer.originalMultiplier !== offer.multiplier && <small><s>x{offer.originalMultiplier}</s></small>}</span>}<span className={`mult${offer.multiplier === 0 ? ' free' : ''}`}>{!known(offer.multiplier) ? '—' : offer.multiplier === 0 ? t('FREE', 'MIỄN PHÍ') : `x${offer.multiplier}`}</span></div>)}</div> : null;
}

export type DashboardCardId =
  | 'today'
  | 'running'
  | 'tokens'
  | 'perf'
  | 'recent'
  | 'attention';

export interface DashboardProps {
  visible?: boolean;
  cli: CliWorkspace;
  tasks: Task[];
  plans: Plan[];
  runsByTask: Record<string, Run[]>;
  runsLoadState?: RunsLoadState;
  onRetryRuns?: () => void;
  onDetails: (agent: DashboardAgent) => void;
  onTask: (id: string) => void;
  onOpenJobs: () => void;
  snapshot?: ObservabilitySnapshot | null;
}

export function Dashboard({
  visible = true,
  cli,
  tasks,
  plans,
  runsByTask,
  runsLoadState,
  onRetryRuns,
  onDetails,
  onTask,
  onOpenJobs,
  snapshot,
}: DashboardProps) {
  const { t } = useLanguage(); const tools = cli.snapshot?.tools ?? [];
  const allRuns = useMemo(() => Object.values(runsByTask).flat(), [runsByTask]);
  const dailyBins = useMemo(() => buildDailyTokenSeries(allRuns, 7), [allRuns]);
  const todayTokens = dailyBins[dailyBins.length - 1]?.totalTokens ?? null;
  const tokensByAgent = useMemo(() => {
    const sums: Partial<Record<DashboardAgent, number>> = {};
    for (const bin of dailyBins) for (const [agent, value] of Object.entries(bin.byAgent)) sums[agent as DashboardAgent] = (sums[agent as DashboardAgent] ?? 0) + value;
    return sums;
  }, [dailyBins]);

  // Same batching contract as the Jobs list: one poll for every task, re-read on status moves.
  const statusRevision = useMemo(() => tasks.map(entry => `${entry.id}:${entry.status}:${entry.finishedAt ?? ''}`).join('|'), [tasks]);
  const hasLive = tasks.some(task => task.status === 'running' || task.status === 'queued');
  const fileCounts = useTaskFileCounts(visible, hasLive, statusRevision);
  const stats = useStats(7, '', visible);

  const today = useMemo(() => summarizeToday(tasks, fileCounts.counts), [tasks, fileCounts.counts]);
  const active = useMemo(() => activeTasks(tasks), [tasks]);
  const recent = useMemo(() => recentFinished(tasks), [tasks]);
  const failedRecent = useMemo(() => failedLastDay(tasks), [tasks]);
  const review = useMemo(() => reviewTasks(tasks), [tasks]);
  const lastEnd = useMemo(() => lastFinishedAt(tasks), [tasks]);
  const stalled = useMemo(() => {
    const byRun = new Map((snapshot?.runs ?? []).map(row => [row.runId, row.silentForMs]));
    return stalledRunning(tasks, runsByTask, runId => byRun.get(runId));
  }, [snapshot, tasks, runsByTask]);
  const warnings = tools.filter(tool => ['warn', 'bad'].includes(toolHealth(tool)));

  // One shared 1s tick, alive only while a task is actually running on a visible page.
  const hasRunning = active.some(task => task.status === 'running');
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!visible || !hasRunning) return;
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, [visible, hasRunning]);

  const queuedCount = today.segs.find(s => s.status === 'queued')?.count ?? 0;
  const todayLegend = [
    { count: today.running, label: t('running', 'đang chạy') },
    { count: today.review, label: t('to review', 'chờ duyệt') },
    { count: today.done, label: t('done', 'xong') },
    { count: today.failed, label: t('failed', 'lỗi') },
    { count: queuedCount, label: t('queued', 'đang chờ') },
  ].filter(item => item.count > 0);
  const todayBuckets = [
    { key: 'running', count: today.running, tone: 'ok' },
    { key: 'review', count: today.review, tone: 'warn' },
    { key: 'done', count: today.done, tone: 'ok' },
    { key: 'failed', count: today.failed, tone: 'bad' },
    { key: 'queued', count: queuedCount, tone: 'plain' },
  ].filter(item => item.count > 0);
  const todayCaption = !today.total ? t('No jobs today yet', 'Chưa có việc nào hôm nay') : todayLegend.length ? todayLegend.map(item => `${item.count} ${item.label}`).join(' · ') : `${today.total} ${t('jobs', 'việc')}`;
  const attentionCount = warnings.length + failedRecent.length + stalled.length + (review.length ? 1 : 0);

  const [focusedCardId, setFocusedCardId] = useState<DashboardCardId | null>(null);
  const focusBtnRefs = useRef<Partial<Record<DashboardCardId, HTMLButtonElement | null>>>({});
  const pointerDownOnFocusBtnRef = useRef(false);

  useEffect(() => {
    if (!visible) setFocusedCardId(null);
  }, [visible]);

  useEffect(() => {
    if (!focusedCardId || !visible) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key !== 'Escape' || e.defaultPrevented) return;
      if (document.querySelector('[role="dialog"], .modal, .palette, .drawer-scrim, .token-day-detail')) return;
      const prevId = focusedCardId;
      setFocusedCardId(null);
      focusBtnRefs.current[prevId]?.focus();
    };
    document.addEventListener('keydown', onKeyDown);
    return () => document.removeEventListener('keydown', onKeyDown);
  }, [focusedCardId, visible]);

  const handleCardClick = (cardId: DashboardCardId, e: React.MouseEvent) => {
    const target = e.target as HTMLElement | null;
    const isInteractive = Boolean(
      target?.closest('button, a, input, select, textarea, summary, [role="button"], [role="tab"], [data-no-card-focus]'),
    );
    if (!isInteractive) {
      setFocusedCardId((curr) => (curr === cardId ? null : cardId));
    } else if (focusedCardId !== null && focusedCardId !== cardId) {
      setFocusedCardId(cardId);
    }
  };

  const handlePageClick = (e: React.MouseEvent) => {
    if (focusedCardId === null) return;
    const target = e.target as HTMLElement | null;
    if (!target) return;
    if (target.closest('[data-card-id]') || target.closest('.head')) return;
    setFocusedCardId(null);
  };

  const renderPanel = (id: DashboardCardId, title: string, meta: ReactNode, body: ReactNode, extraClass?: string) => (
    <section
      className={`panel${extraClass ? ` ${extraClass}` : ''}${focusedCardId === id ? ' is-focused' : ''}${focusedCardId !== null && focusedCardId !== id ? ' is-dimmed' : ''}`}
      data-card-id={id}
      onFocusCapture={() => {
        if (pointerDownOnFocusBtnRef.current) return;
        if (focusedCardId !== null && focusedCardId !== id) setFocusedCardId(id);
      }}
      onClick={(e) => handleCardClick(id, e)}
    >
      <div className="panel-head-row">
        <h4>
          {title}
          <span className="spacer">{meta}</span>
        </h4>
        <button
          ref={(el) => {
            focusBtnRefs.current[id] = el;
          }}
          type="button"
          className={`card-focus-btn${focusedCardId === id ? ' active' : ''}`}
          aria-pressed={focusedCardId === id}
          aria-label={`${focusedCardId === id ? t('Unfocus', 'Bỏ tập trung') : t('Focus', 'Tập trung')} ${title}`}
          onPointerDown={() => {
            pointerDownOnFocusBtnRef.current = true;
          }}
          onClick={(e) => {
            pointerDownOnFocusBtnRef.current = false;
            e.stopPropagation();
            setFocusedCardId((curr) => (curr === id ? null : id));
          }}
        >
          {focusedCardId === id ? t('Unfocus', 'Bỏ tập trung') : t('Focus', 'Tập trung')}
        </button>
      </div>
      {body}
    </section>
  );

  return <section className="wrap dashboard-page" data-page="dashboard" onClick={handlePageClick}>
    <PageHead title="DASH" accent="BOARD" large label={t('Dashboard', 'Bảng điều khiển')} eyebrow={t('AI workspace', 'Không gian làm việc AI')} />
    {cli.snapshot?.startupCheck?.state === 'running' && (
      <div className="startup-check-bar" role="status">
        <span className="startup-check-pill">
          <span className="dot warn" aria-hidden="true" />
          {t('Checking CLIs on startup…', 'Đang kiểm tra CLI khi khởi động…')}
        </span>
      </div>
    )}
    <QuotaOverview tools={tools} status={cli.status} onOpen={onDetails} />
    <div className="row3 dash-row-a">
      {renderPanel('today', t('Today', 'Hôm nay'), <>{plans.length} {t('projects', 'dự án')}</>, <>
        <div className="dkpi-hero">
          <b>{today.total}</b>
          <small>{t('jobs assigned today', 'việc đã giao hôm nay')}</small>
        </div>
        <div className="dkpi-grid">
          <div className="dkpi ok"><b>{today.running}</b><small>{t('running', 'đang chạy')}</small></div>
          <div className="dkpi warn"><b>{today.review}</b><small>{t('to review', 'chờ duyệt')}</small></div>
          <div className="dkpi ok"><b>{today.done}</b><small>{t('done / merged', 'xong / đã merge')}</small></div>
          <div className="dkpi bad"><b>{today.failed}</b><small>{t('failed / timeout', 'lỗi / timeout')}</small></div>
          <div className="dkpi"><b>{compact(todayTokens)}</b><small>{t('tokens today', 'token hôm nay')}</small></div>
          <div className="dkpi"><b>{today.files === null ? '—' : today.files}</b><small>{t('files changed', 'file đã sửa')}</small></div>
        </div>
        <div className="stackbar">
          {today.total === 0 || todayBuckets.length === 0 ? (
            <span className="sg plain" style={{ flex: 1 }} />
          ) : (
            todayBuckets.map((item) => (
              <span
                className={`sg ${item.tone}`}
                key={item.key}
                style={{ flex: item.count }}
                title={`${item.count} ${item.key}`}
              />
            ))
          )}
        </div>
        <p className="minilegend">{todayCaption}</p>
        <div className="session-strip" data-testid="session-strip">
          <span className="session-strip-label">{t('Current session', 'Phiên mở hiện tại')}</span>
          <span className="session-strip-stat"><b>{snapshot?.session?.totalTokens !== null && snapshot?.session?.totalTokens !== undefined ? `${compact(snapshot.session.totalTokens)} tok` : '—'}</b></span>
          <span className="session-strip-sep" aria-hidden="true">·</span>
          <span className="session-strip-stat">{snapshot?.session?.runCount ?? 0} {t('runs', 'lượt')}</span>
          <span className="session-strip-sep" aria-hidden="true">·</span>
          <span className="session-strip-stat">{snapshot?.session?.activeRunCount ?? 0} {t('running', 'đang chạy')}</span>
          <span className="session-strip-sep" aria-hidden="true">·</span>
          <span className="session-strip-stat">{snapshot?.session?.tokensPerRun !== null && snapshot?.session?.tokensPerRun !== undefined ? compact(snapshot.session.tokensPerRun) : '—'} {t('tok/run', 'tok/lượt')}</span>
        </div>
      </>)}
      {renderPanel('running', t('Running', 'Đang chạy'), active.length, active.length ? (
        <div className="dash-list dash-scroll" role="list" aria-label={t('Running and queued jobs', 'Việc đang chạy và đang chờ')}>
          {active.map(task => {
            const run = latestRun(runsByTask[task.id]);
            const count = fileCounts.counts[task.id];
            return (
              <button key={task.id} type="button" className="dash-task" role="listitem" onClick={() => onTask(task.id)} title={task.title}>
                <Logo agent={task.agent} small />
                <span className="dash-task-main">
                  <span className="dash-task-title">{task.title}</span>
                  <span className="dash-task-meta">
                    {task.status === 'running' ? elapsed(run?.startedAt, now) : t('queued', 'đang chờ')}
                    {count ? ` · ${fileCountLabel(count)} ${t('files', 'file')}` : ''}
                    {run?.model ? ` · ${run.model}` : ''}
                  </span>
                </span>
                <span className={`badge ${statusTone(task.status)}`}>{task.status === 'running' ? t('Running', 'Đang chạy') : t('Queued', 'Đang chờ')}</span>
              </button>
            );
          })}
        </div>
      ) : (
        <div className="dash-empty">
          <p>{t('Nothing running right now', 'Không có việc nào đang chạy')}</p>
          {lastEnd !== null && <p className="minilegend">{t('Last run finished at', 'Lần chạy gần nhất kết thúc lúc')} {hourMinute(lastEnd)}</p>}
        </div>
      ), active.length === 0 ? 'is-idle' : undefined)}
      {renderPanel('tokens', t('Tokens per day', 'Token theo ngày'), t('Last 7 days', '7 ngày gần nhất'),
        <DailyTokenChart bins={dailyBins} runsLoadState={runsLoadState} onRetry={onRetryRuns} />)}
    </div>
    <div className="row3 dash-row-b">
      {renderPanel('perf', t('Performance · 7 days', 'Hiệu suất 7 ngày'), t('by agent', 'theo agent'), stats.error ? (
        <Notice message={t('Could not read the stats', 'Không đọc được thống kê')} error onRetry={stats.retry} />
      ) : !stats.loaded ? (
        <p className="minilegend">{t('Loading…', 'Đang tải…')}</p>
      ) : stats.rows.length ? (
        <div className="dash-scroll">
          <table className="perf-table" aria-label={t('Agent performance over the last 7 days', 'Hiệu suất agent trong 7 ngày')}>
            <thead>
              <tr>
                <th>{t('Agent', 'Agent')}</th>
                <th>{t('Jobs', 'Việc')}</th>
                <th>{t('Success', 'Thành công')}</th>
                <th>{t('Avg time', 'Thời gian TB')}</th>
                <th>{t('Tokens', 'Token')}</th>
              </tr>
            </thead>
            <tbody>
              {stats.rows.map(row => (
                <tr key={row.agent}>
                  <td><span className="perf-agent" title={agentNames[row.agent]}><Logo agent={row.agent} small />{shortNames[row.agent] ?? row.agent}</span></td>
                  <td>{row.runs}</td>
                  <td>{rate(row.successRate)}</td>
                  <td>{duration(row.avgDurationMs)}</td>
                  <td>{compact(tokensByAgent[row.agent as DashboardAgent] ?? null)}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      ) : (
        <div className="dash-empty"><p>{t('No runs in the last 7 days', 'Chưa có lượt chạy trong 7 ngày qua')}</p></div>
      ))}
      {renderPanel('recent', t('Recent jobs', 'Việc gần đây'), recent.length, recent.length ? (
        <div className="dash-list dash-scroll" role="list" aria-label={t('Recently finished jobs', 'Việc vừa kết thúc')}>
          {recent.map(task => {
            const run = latestRun(runsByTask[task.id]);
            const count = fileCounts.counts[task.id];
            return (
              <button key={task.id} type="button" className="dash-task" role="listitem" onClick={() => onTask(task.id)} title={task.title}>
                <Logo agent={task.agent} small />
                <span className="dash-task-main">
                  <span className="dash-task-title">{task.title}</span>
                  <span className="dash-task-meta">
                    {duration(run?.durationMs)}
                    {count ? (
                      <>
                        {` · ${count.files} ${t('files', 'file')} · `}
                        <span className="diff-add">+{count.added}</span> <span className="diff-del">−{count.removed}</span>
                      </>
                    ) : ''}
                  </span>
                </span>
                <span className="dash-task-status"><Status task={task} /></span>
              </button>
            );
          })}
        </div>
      ) : (
        <div className="dash-empty"><p>{t('No finished jobs yet', 'Chưa có việc nào kết thúc')}</p></div>
      ))}
      {renderPanel('attention', t('Needs attention', 'Cần chú ý'), attentionCount, <>
        {attentionCount > 0 && (
          <ul className="attn dash-scroll">
            {warnings.map((tool) => (
              <li key={tool.agent}>
                <i className={`dot ${toolHealth(tool)}`} />
                <span className="at-t">
                  <b>{shortNames[tool.agent] ?? tool.title}</b> · {attention(tool, t)}
                </span>
                <button className="attn-open" onClick={() => onDetails(tool.agent)}>
                  {t('Open', 'Mở')}
                </button>
              </li>
            ))}
            {failedRecent.map(task => (
              <li key={task.id}>
                <i className="dot bad" />
                <span className="at-t" title={task.title}>
                  <b>{task.title}</b> · {task.status === 'timeout' ? t('timed out', 'timeout') : t('failed', 'lỗi')} {task.finishedAt !== null ? hourMinute(task.finishedAt) : ''}
                </span>
                <button className="attn-open" onClick={() => onTask(task.id)}>
                  {t('Open', 'Mở')}
                </button>
              </li>
            ))}
            {stalled.map(task => (
              <li key={`stalled-${task.id}`}>
                <i className="dot warn" />
                <span className="at-t" title={task.title}>
                  <b>{task.title}</b> · {t('no recent progress', 'không có tiến triển')}
                </span>
                <button className="attn-open" onClick={() => onTask(task.id)}>
                  {t('Open', 'Mở')}
                </button>
              </li>
            ))}
            {review.length > 0 && (
              <li key="review">
                <i className="dot warn" />
                <span className="at-t"><b>{review.length}</b> {t('jobs to review', 'việc chờ duyệt')}</span>
                <button className="attn-open" onClick={onOpenJobs}>{t('Open Jobs', 'Mở Jobs')}</button>
              </li>
            )}
          </ul>
        )}
        {attentionCount === 0 && (
          <p className="dash-all-ok"><span className="ok-check" aria-hidden="true">✓</span>{t('All clear', 'Mọi thứ ổn')}</p>
        )}
      </>, attentionCount <= 1 ? 'is-compact' : undefined)}
    </div>
  </section>;
}