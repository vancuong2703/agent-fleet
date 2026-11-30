import { JobCheck } from './JobCheck.js';
import { Fragment, memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type CSSProperties, type KeyboardEvent } from 'react';
import type { Run, Task, TaskStatus } from '../../../shared/types.js';
import type { ObservabilitySnapshot, RunObservation } from '../../../shared/observability.js';
import { BriefView } from '../components/BriefView.js';
import { DiffView } from '../components/DiffView.js';
import { LogView } from '../components/LogView.js';
import { TaskActions } from '../components/TaskActions.js';
import { Icon } from '../components/Icon.js';
import { ResizeHandle } from '../components/ResizeHandle.js';
import { usePaneSize } from '../components/usePaneSize.js';
import { copyText, errorMessage, openLocation, isDesktop } from '../desktop.js';
import { progressOf, progressText } from '../stuck.js';
import { mergeUsageRows, useTaskDiff, useTaskFileCounts, useTaskModelUsage, useTaskUsageSummaries, type FleetState } from '../store.js';
import { Logo, Notice } from './Common.js';
import { useLanguage } from './language.js';
import { agentNames, assignedAt, clock, compact, duration, fileCountLabel, fileCountTitle, runClock } from './model.js';
import { UNKNOWN_GROUP_ID, groupJobs, type JobGroup } from './job-groups.js';
import { TokenTab } from './TokenTab.js';
import { summarizeTaskUsage, type RunModelUsage, type TaskUsageSummary } from '../../../shared/model-data.js';
import { summarizeFiles, type TaskFileCount } from '../../../shared/file-counts.js';
import { modelDisplaySummary, runDiagnostic } from '../../../shared/run-diagnostics.js';
import { runOutcomeChip, statusTone } from '../store.js';

const EMPTY_RUNS: Run[] = [];
const EMPTY_USAGE: RunModelUsage[] = [];
/** Short tool names for the narrow first column. */
const shortAgentNames: Record<Task['agent'], string> = { codex: 'Codex', qodercli: 'Qoder', agy: 'AGY', opencode: 'OpenCode', dsh: 'DSH', fake: 'Test' };
export const jobStatusFilters: Array<{ id: string; en: string; vi: string; match: (status: TaskStatus) => boolean }> = [
  { id: 'all', en: 'All', vi: 'Tất cả', match: () => true },
  { id: 'review', en: 'Review', vi: 'Chờ duyệt', match: status => status === 'review' },
  { id: 'running', en: 'Running', vi: 'Đang chạy', match: status => status === 'running' },
  { id: 'waiting', en: 'Waiting', vi: 'Chờ thao tác', match: status => status === 'taken_over' },
  { id: 'queued', en: 'Queued', vi: 'Đang chờ', match: status => status === 'queued' || status === 'waiting_capacity' },
  // `done` also covers tasks stored by older servers before the review state existed.
  { id: 'done', en: 'Done', vi: 'Hoàn tất', match: status => status === 'merged' || status === 'done' },
  { id: 'failed', en: 'Failed', vi: 'Lỗi', match: status => ['failed', 'timeout', 'quota', 'interrupted'].includes(status) },
];

const GROUPING_KEY = 'fleet.jobs.groupByPlan';
const COLLAPSED_GROUPS_KEY = 'fleet.jobs.collapsedGroups';
const GROUP_STATUS_ORDER: TaskStatus[] = ['running', 'queued', 'waiting_capacity', 'review', 'taken_over', 'merged', 'done', 'failed', 'timeout', 'quota', 'interrupted', 'discarded'];
const GROUP_STATUS_LABELS: Record<TaskStatus, [en: string, vi: string]> = {
  running: ['running', 'đang chạy'], queued: ['queued', 'đang chờ'], waiting_capacity: ['waiting capacity', 'chờ chỗ'], review: ['review', 'chờ duyệt'], taken_over: ['waiting', 'tiếp quản'],
  merged: ['merged', 'đã merge'], done: ['done', 'hoàn tất'], failed: ['failed', 'lỗi'], timeout: ['timeout', 'hết giờ'], quota: ['quota', 'hết quota'], interrupted: ['interrupted', 'bị ngắt'], discarded: ['discarded', 'đã bỏ'],
};

function readGrouping(): boolean {
  try { return localStorage.getItem(GROUPING_KEY) !== '0'; } catch { return true; }
}
function readCollapsedGroups(): Set<string> {
  try {
    const raw: unknown = JSON.parse(localStorage.getItem(COLLAPSED_GROUPS_KEY) ?? '[]');
    return new Set(Array.isArray(raw) ? raw.filter((id): id is string => typeof id === 'string') : []);
  } catch { return new Set(); }
}
function writePreference(key: string, value: string) {
  try { localStorage.setItem(key, value); } catch { /* Optional preference. */ }
}
function groupSummary(counts: JobGroup['counts'], t: (en: string, vi: string) => string): string {
  return GROUP_STATUS_ORDER.flatMap(status => {
    const count = counts[status] ?? 0;
    return count > 0 ? [`${count} ${t(...GROUP_STATUS_LABELS[status])}`] : [];
  }).join(' · ');
}

export { Status } from './JobStatus.js';
import { Status } from './JobStatus.js';

/** Outcome of the latest run, shown beside the Review badge. */
export function RunResultChip({ task, run }: { task: Task; run: Run | null | undefined }) {
  const { t } = useLanguage();
  if (task.status !== 'review') return null;
  const outcome = runOutcomeChip(run, t);
  return <span className={`run-result ${outcome.tone}`}>{outcome.text}</span>;
}

interface JobRowProps {
  entry: Task;
  planName: string | undefined;
  /** Batch colour, painted on the row's left edge. */
  groupColor?: string;
  /** False when a batch header above already names the plan. */
  showPlan?: boolean;
  latest: Run | undefined;
  usage: TaskUsageSummary | undefined;
  selected: boolean;
  /** Changed-file summary: the selected task's patch once loaded, else the batched poll. */
  files: TaskFileCount | null;
  /** Current time, passed only to a running row so idle rows skip redraws. */
  now: number | undefined;
  stalled: boolean;
  runError: string | undefined;
  onSelect: (id: string) => void;
}

/**
 * One row of the job list. Memoized: polling and streamed events re-render the
 * page often, and a row only needs to redraw when one of its own props changed.
 */
const JobRow = memo(function JobRow({ entry, planName, groupColor, showPlan = true, latest, usage, selected, files, now, stalled, runError, onSelect }: JobRowProps) {
  const { t } = useLanguage();
  const select = () => onSelect(entry.id);
  const totalTokens = usage?.totalTokens ?? null;
  const measured = usage?.measured === true;
  const tokenText = totalTokens === null ? '—' : `${measured ? '≈' : ''}${compact(totalTokens)} token`;
  const modelsFromUsage = usage?.model ? [usage.model] : undefined;
  const summary = latest ? modelDisplaySummary(latest, modelsFromUsage) : null;
  const model = summary?.label || latest?.model || usage?.model || '—';
  const effort = latest?.reasoningEffort ?? (latest?.model?.split('#')[1] || null);
  const modelDisplay = summary?.mismatch && summary.requested && summary.actual
    ? `${summary.requested} → ${t('actual: ', 'thật: ')}${summary.actual}`
    : model;
  const running = entry.status === 'running';
  // The shared 1s tick only reaches running rows, so a session clock advances without redrawing the list.
  const assigned = assignedAt(entry.createdAt, now ?? Date.now());
  const runText = runClock(entry.status, latest?.startedAt, latest?.durationMs, now, entry.capacityRetryAt) ?? (entry.status === 'waiting_capacity' ? t('waiting capacity', 'chờ chỗ') : t('waiting', 'chờ'));
  return <tr className={`job-row${selected ? ' sel' : ''}${groupColor ? ' grouped' : ''}`} data-task-id={entry.id} style={groupColor ? { '--job-group-color': groupColor } as CSSProperties : undefined} onClick={select}>
    <td className="job-tool">
      <span className="agentchip"><Logo agent={entry.agent} small />{shortAgentNames[entry.agent]}{entry.agent === 'agy' && entry.account ? ` · ${entry.account}` : ''}</span>
    </td>
    <td className="job-name">
      <button className="rowbtn task-row" aria-pressed={selected} onClick={select} title={entry.title}><span className="task-row-title">{entry.title}</span></button>
      <span className="cellsub job-meta" title={`${entry.id} · ${planName ?? '—'} · ${assigned} · ${runText} · ${modelDisplay} · thinking ${effort ?? t('CLI default', 'mặc định CLI')} · ${tokenText}`}>
        {/* Model first so a narrow list never clips it; the batch header already names the plan when grouped. */}
        <span className="job-id">{entry.id}</span><span className="job-sep">·</span><span className={`job-model${summary?.mismatch ? ' is-mismatch' : ''}`} title={summary?.mismatch && summary.requested && summary.actual ? t(`Model mismatch: requested ${summary.requested}, actual ${summary.actual}`, `Lệch model: yêu cầu ${summary.requested}, thực tế ${summary.actual}`) : model}>{modelDisplay}</span><span className="job-thinking" title={t("Thinking level", "Mức thinking")}> · thinking {effort ?? t("CLI default", "mặc định CLI")}</span><span className="job-sep">·</span><span className="job-tokens">{tokenText}</span>{showPlan && <><span className="job-sep">·</span><span className="job-plan">{planName ?? '—'}</span></>}<span className="job-sep job-time-inline">·</span><span className="job-when job-time-inline">{assigned} · {runText}</span>
      </span>
    </td>
    <td className="status-cell">
      <Status task={entry} />
      <RunResultChip task={entry} run={latest} />
      {stalled && <span className="row-flag warn" role="img" aria-label={t('No progress for over 2 minutes', 'Không có tiến triển hơn 2 phút')} title={t('No progress for over 2 minutes', 'Không có tiến triển hơn 2 phút')}><Icon name="warning" size={13} /></span>}
      {runError !== undefined && <span className="row-flag bad" role="img" aria-label={t('Run history could not be loaded', 'Không tải được lịch sử chạy')} title={`${t('Run history could not be loaded', 'Không tải được lịch sử chạy')}: ${runError}`}><Icon name="warning" size={13} /></span>}
    </td>
    <td className="job-time">
      <span className="job-time-line job-assigned">{assigned}</span>
      <span className={`job-time-line job-run${running ? ' is-live' : ''}`}>{runText}</span>
    </td>
    <td className="num job-files" title={fileCountTitle(files, t)}>
      {files === null
        ? '—'
        : <span className={`job-files-count${running ? ' bump' : ''}`} key={running ? `${files.files}/${files.binary}` : 'still'} title={fileCountLabel(files)}><span className="job-files-total">{files.files}</span>{' '}{files.binary > 0 && <span className="job-files-bin">{files.binary} bin</span>}</span>}
    </td>
  </tr>;
});

/** One line for a running job: the current step and how long ago it last made progress. */
function ProgressLine({ row }: { row: RunObservation | undefined }) {
  const { t } = useLanguage();
  const progress = progressOf(row?.silentForMs);
  const stalled = progress.kind === 'stalled';
  const step = row?.currentActivity?.trim();
  return <p className={`progress-line${stalled ? ' stalled' : ''}`}>
    {stalled && <Icon name="warning" size={13} />}
    {step ? <><span className="progress-step" title={step}>{step}</span><span className="progress-sep" aria-hidden="true">·</span></> : null}
    <span className="progress-when">{progressText(progress, t)}</span>
  </p>;
}

export interface JobsProps {
  state: FleetState; selectedId: string | null; onSelect: (id: string) => void; onCreate: () => void;
  loaded: boolean; error: string | null; reload: () => void;
  loadEvents: (id: string, force?: boolean) => void;
  logState: (id: string | null) => { loaded: boolean; error: string | null };
  snapshot: ObservabilitySnapshot | null;
  /** Server fault code behind `error`, for example `db_corrupt`. */
  errorCode?: string | null;
  /** Tasks whose run history failed to load, with the reason. */
  runErrors?: Record<string, string>;
  retryRuns?: (taskId: string) => void;
}
const NO_ERRORS: Record<string, string> = {};

const JOBS_LIST_MIN = 280;
const JOBS_DETAIL_MIN = 360;
const JOBS_DIVIDER = 14;

export function Jobs({ state, selectedId, onSelect, onCreate, loaded, error, reload, loadEvents, logState, snapshot, errorCode = null, runErrors = NO_ERRORS, retryRuns }: JobsProps) {
  const { t } = useLanguage(); const [filter, setFilter] = useState('all'); const [query, setQuery] = useState('');
  const [grouped, setGrouped] = useState(readGrouping);
  const [collapsedGroups, setCollapsedGroups] = useState<Set<string>>(readCollapsedGroups);
  const [tab, setTab] = useState<'log' | 'diff' | 'brief' | 'token'>('log'); const [selectedRuns, setSelectedRuns] = useState<Record<string, string>>({});
  // Expanded ("zoom"): the list narrows to a title + status strip, and the page
  // head, filters and job meta/actions hide so the log pane gets the full height.
  const [zoom, setZoom] = useState(false);
  const [locationError, setLocationError] = useState<string | null>(null);
  const listRef = useRef<HTMLDivElement>(null);
  // Draggable list | detail divider; the default stays the stylesheet's 1.18fr / 1fr until the user drags.
  const listPane = usePaneSize({ storageKey: 'fleet.jobs.listWidth', min: JOBS_LIST_MIN, max: total => total - JOBS_DIVIDER - JOBS_DETAIL_MIN, fallback: total => Math.round((total - JOBS_DIVIDER) * 1.18 / 2.18) });
  const panesRef = useRef<HTMLDivElement>(null);
  const savedScroll = useRef<{ list: number; pane: number; tab: string } | null>(null);

  const tasks = useMemo(() => [...state.tasks].sort((a, b) => b.createdAt - a.createdAt), [state.tasks]);
  const planById = useMemo(() => new Map(state.plans.map(plan => [plan.id, plan])), [state.plans]);
  const summaries = useTaskUsageSummaries(tasks.map(task => task.id));
  const liveSummaries = useMemo(() => summarizeTaskUsage(Object.values(state.modelUsageByTask).flat()), [state.modelUsageByTask]);
  const usageFor = useCallback((id: string) => liveSummaries.get(id) ?? summaries[id], [liveSummaries, summaries]);
  const visible = useMemo(() => {
    const match = jobStatusFilters.find(item => item.id === filter)?.match ?? jobStatusFilters[0]!.match;
    const needle = query.trim().toLowerCase();
    return tasks.filter(task => match(task.status) && (needle === '' || `${task.title} ${task.id} ${planById.get(task.planId)?.name ?? ''}`.toLowerCase().includes(needle)));
  }, [tasks, planById, filter, query]);
  // Filter/search first, then group: a batch with no matching job is not rendered.
  const groups = useMemo(() => groupJobs(visible, planById), [visible, planById]);
  const openTasks = useMemo(() => grouped ? groups.filter(group => !collapsedGroups.has(group.planId)).flatMap(group => group.tasks) : visible, [grouped, groups, collapsedGroups, visible]);
  const toggleGroup = useCallback((planId: string) => setCollapsedGroups(current => {
    const next = new Set(current);
    if (next.has(planId)) next.delete(planId); else next.add(planId);
    return next;
  }), []);
  useEffect(() => { writePreference(GROUPING_KEY, grouped ? '1' : '0'); }, [grouped]);
  useEffect(() => { writePreference(COLLAPSED_GROUPS_KEY, JSON.stringify([...collapsedGroups])); }, [collapsedGroups]);
  const observationByRun = useMemo(() => new Map((snapshot?.runs ?? []).map(row => [row.runId, row])), [snapshot]);

  const task = tasks.find(task => task.id === selectedId) ?? tasks[0] ?? null;
  const plan = task ? planById.get(task.planId) : undefined;
  const runs = task ? state.runsByTask[task.id] ?? EMPTY_RUNS : EMPTY_RUNS; const latest = runs.at(-1) ?? null;
  const selectedRun = task ? runs.find(run => run.id === selectedRuns[task.id]) ?? latest : null;
  const log = logState(selectedRun?.id ?? null); const events = selectedRun ? state.eventsByRun[selectedRun.id] ?? [] : [];
  // The patch is read once per selected task (the tab count needs it) and only
  // polled while the Changes tab is open.
  const diff = useTaskDiff(task?.id ?? null, task?.status ?? null, tab === 'diff');
  const taskUsage = useTaskModelUsage(task?.id ?? null, tab === 'token');
  const liveUsage = task ? state.modelUsageByTask[task.id] ?? EMPTY_USAGE : EMPTY_USAGE;
  const usageRows = useMemo(() => mergeUsageRows(taskUsage.rows, liveUsage), [taskUsage.rows, liveUsage]);
  const selectedTaskId = task?.id ?? null;
  // ↑/↓ walk the flat order of the batches that are currently open.
  useEffect(() => {
    const handler = (event: globalThis.KeyboardEvent) => {
      if (event.key !== 'ArrowDown' && event.key !== 'ArrowUp') return;
      if (event.ctrlKey || event.altKey || event.metaKey) return;
      const target = event.target as HTMLElement | null;
      // Only steer the list from the list itself or an unfocused page; the log and diff panes keep arrow-key scrolling.
      const fromList = !target || target === document.body || target.closest?.('.jobs-page .panel.list') !== null;
      if (!fromList) return;
      if (document.querySelector('[role="dialog"],[role="menu"]')) return;
      if (!openTasks.length) return;
      event.preventDefault();
      const current = openTasks.findIndex(entry => entry.id === selectedTaskId);
      const step = event.key === 'ArrowDown' ? 1 : -1;
      const next = current < 0 ? (step > 0 ? 0 : openTasks.length - 1) : Math.min(openTasks.length - 1, Math.max(0, current + step));
      onSelect(openTasks[next].id);
    };
    document.addEventListener('keydown', handler);
    return () => document.removeEventListener('keydown', handler);
  }, [openTasks, selectedTaskId, onSelect]);
  useEffect(() => {
    if (!selectedId || !listRef.current) return;
    const rows = [...listRef.current.querySelectorAll<HTMLElement>('tr[data-task-id]')];
    rows.find(row => row.dataset.taskId === selectedId)?.scrollIntoView({ block: 'nearest' });
  }, [selectedId]);
  // The selected task's patch is newer than the batched poll, so it wins there.
  const selectedFiles = useMemo<TaskFileCount | null>(() => diff.loaded && diff.diff ? summarizeFiles(diff.diff.files.map(file => ({ added: file.added, removed: file.removed, binary: file.binary === true })), 'live', Date.now()) : null, [diff.loaded, diff.diff]);
  // A status or finishedAt change re-reads the counts at once instead of waiting for the poll.
  const statusRevision = useMemo(() => tasks.map(entry => `${entry.id}:${entry.status}:${entry.finishedAt ?? ''}`).join('|'), [tasks]);
  const hasRunning = tasks.some(entry => entry.status === 'running');
  const hasLive = tasks.some(entry => entry.status === 'running' || entry.status === 'queued' || entry.status === 'waiting_capacity');
  const fileCounts = useTaskFileCounts(true, hasLive, statusRevision);
  // One 1s tick for the whole list: only running rows receive `now`, so the rest skip redraws.
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!hasRunning) return;
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, [hasRunning]);
  const filesFor = (id: string) => id === selectedTaskId && selectedFiles !== null ? selectedFiles : fileCounts.counts[id] ?? null;
  const select = useCallback((id: string) => onSelect(id), [onSelect]);

  useEffect(() => { if (selectedRun) loadEvents(selectedRun.id); }, [selectedRun?.id, loadEvents]);
  useEffect(() => {
    const handler = (event: globalThis.KeyboardEvent) => { if (['INPUT', 'TEXTAREA', 'SELECT'].includes((event.target as HTMLElement)?.tagName) || event.ctrlKey || event.altKey || event.metaKey || document.querySelector('[role="dialog"]')) return; const index = ['1', '2', '3', '4'].indexOf(event.key); if (index >= 0) { event.preventDefault(); setTab((['log', 'diff', 'brief', 'token'] as const)[index]); } };
    document.addEventListener('keydown', handler); return () => document.removeEventListener('keydown', handler);
  }, []);

  // The scrollers the zoom must not disturb: the job list and the open tab's pane.
  const paneScroller = () => panesRef.current?.querySelector<HTMLElement>('.log-scroll, .diff-pane, .pane.scroll') ?? null;
  const toggleZoom = () => {
    if (!zoom) savedScroll.current = { list: listRef.current?.scrollTop ?? 0, pane: paneScroller()?.scrollTop ?? 0, tab };
    setZoom(value => !value);
  };
  // Shrinking restores the exact positions the list and the pane had before expanding.
  useLayoutEffect(() => {
    if (zoom || savedScroll.current === null) return;
    const saved = savedScroll.current; savedScroll.current = null;
    if (listRef.current) listRef.current.scrollTop = saved.list;
    const pane = paneScroller();
    if (pane && saved.tab === tab) pane.scrollTop = saved.pane;
  }, [zoom]);
  useEffect(() => {
    if (!zoom) return;
    const handler = (event: globalThis.KeyboardEvent) => {
      if (event.key !== 'Escape' || event.defaultPrevented) return;
      // Escape belongs to dialogs, menus and the terminal first.
      if (document.querySelector('[role="dialog"],[role="menu"]') || (event.target as HTMLElement | null)?.closest?.('.xterm,.terminal-panel')) return;
      toggleZoom();
    };
    document.addEventListener('keydown', handler); return () => document.removeEventListener('keydown', handler);
  });

  const tabs = [{ id: 'log', label: t('Log', 'Nhật ký') }, { id: 'diff', label: `${t('Changes', 'Thay đổi')}${diff.loaded ? ` (${diff.diff?.files.length ?? 0})` : ''}` }, { id: 'brief', label: t('Request', 'Yêu cầu') }, { id: 'token', label: t('Tokens', 'Token') }] as const;
  const moveTab = (event: KeyboardEvent<HTMLButtonElement>, index: number) => { const count = tabs.length; const next = event.key === 'ArrowRight' ? (index + 1) % count : event.key === 'ArrowLeft' ? (index - 1 + count) % count : event.key === 'Home' ? 0 : event.key === 'End' ? count - 1 : null; if (next !== null) { event.preventDefault(); setTab(tabs[next].id); document.getElementById(`task-tab-${tabs[next].id}`)?.focus(); } };
  const pathAction = async () => { if (!task) return; setLocationError(null); try { if (isDesktop()) await openLocation({ taskId: task.id, action: 'open' }); else await copyText(task.worktreePath); } catch (cause) { setLocationError(errorMessage(cause)); } };

  const taskRunError = task ? runErrors[task.id] : undefined;
  const taskObservation = latest ? observationByRun.get(latest.id) : undefined;
  const pageError = error && errorCode === 'db_corrupt' ? `${error} ${t('Run `fleet db check` to inspect the database.', 'Chạy `fleet db check` để kiểm tra cơ sở dữ liệu.')}` : error;
  const countText = loaded ? `${visible.length} / ${tasks.length}` : '— / —';
  const detailUsage = task ? usageFor(task.id) : undefined;
  const detailSummary = task && latest ? modelDisplaySummary(latest, detailUsage?.model ? [detailUsage.model] : undefined) : null;
  const detailModel = detailSummary?.label || latest?.model || detailUsage?.model || '—';
  const renderJob = (entry: Task, groupColor?: string) => {
    const entryLatest = state.runsByTask[entry.id]?.at(-1);
    const stalled = entry.status === 'running' && entryLatest !== undefined && progressOf(observationByRun.get(entryLatest.id)?.silentForMs).kind === 'stalled';
    return <JobRow key={entry.id} entry={entry} groupColor={groupColor} showPlan={groupColor === undefined} planName={planById.get(entry.planId)?.name} latest={entryLatest} usage={usageFor(entry.id)} selected={entry.id === task?.id} files={filesFor(entry.id)} now={entry.status === 'running' ? now : undefined} stalled={stalled} runError={runErrors[entry.id]} onSelect={select} />;
  };

  return <div className={`wrap jobs-page${zoom ? ' is-zoom' : ''}`} data-page="tasks">
    <header className="head jobs-head">
      <div className="head-title-block">
        <div className="eyebrow">{t('Task execution', 'Điều phối công việc')}</div>
        <h1 className="title sm">{t('Jobs', 'Công việc')}</h1>
      </div>
      <div className="filters jbar" role="group" aria-label={t('Job status', 'Trạng thái công việc')}>{jobStatusFilters.map(status => <button className="chip" key={status.id} aria-pressed={filter === status.id} onClick={() => setFilter(status.id)}>{t(status.en, status.vi)}</button>)}<span className="count">{countText} {t('jobs', 'công việc')}</span></div>
      <button type="button" className="chip group-toggle" aria-pressed={grouped} aria-label={t('Group by batch', 'Nhóm theo đợt')} title={t('Group jobs by batch', 'Nhóm công việc theo đợt')} onClick={() => setGrouped(value => !value)}><Icon name={grouped ? 'chevron-down' : 'chevron-right'} size={13} />{t('Group by batch', 'Nhóm theo đợt')}</button>
      <label className="job-search"><Icon name="search" size={14} /><input value={query} onChange={event => setQuery(event.target.value)} aria-label={t('Find a job', 'Tìm công việc hoặc dự án')} placeholder={t('Search jobs…', 'Tìm công việc…')} /></label>
      <button className="btn primary" aria-label={t('New job', 'Công việc mới')} onClick={onCreate}><Icon name="plus" size={14} />{t('New job', 'Công việc mới')}</button>
    </header>
    {pageError && <Notice message={pageError} error onRetry={reload} />}
    <div className={`split jobs-split${zoom ? ' zoom' : ''}`} ref={listPane.containerRef} style={listPane.custom !== null ? { '--jobs-list-width': `${listPane.custom}px` } as CSSProperties : undefined}><section className="panel list" aria-label={t('Job list', 'Danh sách công việc')}><div className="tablewrap" ref={listRef}><table className="table jobs"><thead><tr><th>{t('Title', 'Tiêu đề')}</th><th>Agent</th><th>{t('Status', 'Trạng thái')}</th><th className="job-time-th">{t('Time', 'Thời gian')}</th><th className="num">{t('Files', 'Tệp')}</th></tr></thead><tbody className="rows">
      {grouped ? groups.map(group => {
        const collapsed = collapsedGroups.has(group.planId);
        const totalMs = group.tasks.reduce((sum, entry) => sum + (state.runsByTask[entry.id]?.at(-1)?.durationMs ?? 0), 0);
        const name = group.planId === UNKNOWN_GROUP_ID ? t('Unknown batch', 'Không rõ đợt') : group.name;
        return <Fragment key={group.planId}>
          <tr className="job-group" data-plan={group.planId}>
            <td colSpan={5}>
              <button type="button" className="job-group-head job-group-toggle" aria-expanded={!collapsed} aria-label={collapsed ? t('Expand batch', 'Mở rộng đợt') : t('Collapse batch', 'Thu gọn đợt')} onClick={() => toggleGroup(group.planId)} style={{ '--job-group-color': group.color } as CSSProperties}>
                <span className="job-group-chevron" aria-hidden="true"><Icon name={collapsed ? 'chevron-right' : 'chevron-down'} size={13} /></span>
                <span className="job-group-dot" aria-hidden="true" />
                <span className="job-group-name">{name}</span>
                <span className="job-group-count">{group.tasks.length} {t('jobs', 'công việc')}</span>
                <span className="job-group-summary">{groupSummary(group.counts, t)}</span>
                {totalMs > 0 && <span className="job-group-time">{duration(totalMs)}</span>}
              </button>
            </td>
          </tr>
          {!collapsed && group.tasks.map(entry => renderJob(entry, group.color))}
        </Fragment>;
      }) : visible.map(entry => renderJob(entry))}
    </tbody></table>{!loaded && !error && <p className="empty" role="status">{t('Loading jobs…', 'Đang tải công việc…')}</p>}{loaded && !visible.length && <div className="empty"><h3>{tasks.length ? t('No matching jobs', 'Không có công việc phù hợp') : t('Start a new job', 'Bắt đầu công việc mới')}</h3><p>{t('Choose a repo → Write a request → Review the changes', 'Chọn repo → Viết yêu cầu → Duyệt thay đổi')}</p><button className="btn" onClick={tasks.length ? () => { setFilter('all'); setQuery(''); } : onCreate}>{tasks.length ? t('Clear filters', 'Xoá bộ lọc') : t('Create first job', 'Tạo công việc đầu tiên')}</button></div>}</div></section>
    {!zoom && <ResizeHandle className="jobs-divider" orientation="vertical" label={t('Resize the job list', 'Điều chỉnh độ rộng danh sách công việc')} value={listPane.size} min={listPane.min} max={listPane.max} onChange={listPane.setSize} onReset={listPane.reset} />}
    <section className="panel detail" aria-label={t('Selected job', 'Công việc đã chọn')}>{task ? <>
      <div className="detail-top">
        <h4>{t('Selected job', 'Công việc đã chọn')}<span className="spacer">{task.title}</span></h4>
        <p className="cellsub jobmeta">{task.id} · {task.status.toUpperCase()} · {agentNames[task.agent]}{task.agent === 'agy' && task.account ? ` · ${task.account}` : ''} · <span title={task.branch}>{plan?.name}/{plan?.baseBranch}</span>{task.actualBranch && task.actualBranch !== task.branch && <span className="branch-diff" title={t(`Agent worked on branch ${task.actualBranch} (expected ${task.branch})`, `Agent làm việc trên nhánh ${task.actualBranch} (dự kiến ${task.branch})`)}> · <span className="branch-warning-text">{task.actualBranch}</span></span>}</p>
        <p className="model-chip" title={`${agentNames[task.agent]}${task.agent === 'agy' && task.account ? ` · ${task.account}` : ''} · ${detailSummary?.mismatch ? `${detailSummary.requested} -> thật: ${detailSummary.actual}` : detailModel}`}><span className="agentchip"><Logo agent={task.agent} small />{agentNames[task.agent]}{task.agent === 'agy' && task.account ? ` · ${task.account}` : ''}</span><span className="chip-sep" aria-hidden="true">·</span>{detailSummary?.mismatch && detailSummary.requested && detailSummary.actual ? <code className="model-mismatch"><span>{detailSummary.requested}</span> → <span className="model-actual" title={t('Actual model used', 'Model thực tế được dùng')}>{t('actual: ', 'thật: ')}{detailSummary.actual}</span></code> : <code>{detailModel}</code>}<span className="job-thinking"> · thinking {latest?.reasoningEffort ?? (latest?.model?.split('#')[1] || t('CLI default', 'mặc định CLI'))}</span>{latest?.model != null && <span className="pin-flag" role="img" aria-label={t('Model selected by hand', 'Model được chọn tay')} title={t('Model selected by hand', 'Model được chọn tay')}>★</span>}</p>
        <div className="detail-title"><h2>{task.title}</h2><Status task={task} /><RunResultChip task={task} run={latest} /></div>
        {taskRunError !== undefined && <div className="banner banner-warn run-history-warning" role="alert"><Icon name="warning" size={14} /><span>{t('Run history could not be loaded', 'Không tải được lịch sử chạy')}: {taskRunError}</span>{retryRuns && <button type="button" className="banner-retry" onClick={() => retryRuns(task.id)}>{t('Retry', 'Thử lại')}</button>}</div>}
        {task.status === 'waiting_capacity' && <div className="banner banner-warn capacity-wait-banner" role="status"><Icon name="warning" size={14} /><span>{t(`Waiting capacity (${task.capacityRetryCount ?? 1}/${task.capacityMaxRetries ?? 3})${task.capacityRetryAt ? ` · Auto retry at ${clock(task.capacityRetryAt)}` : ''}${task.capacityReason ? ` — ${task.capacityReason}` : ''}`, `Chờ chỗ (${task.capacityRetryCount ?? 1}/${task.capacityMaxRetries ?? 3})${task.capacityRetryAt ? ` · Tự động thử lại lúc ${clock(task.capacityRetryAt)}` : ''}${task.capacityReason ? ` — ${task.capacityReason}` : ''}`)}</span></div>}
        {task.status === 'failed' && latest?.errorCategory === 'capacity' && <div className="banner banner-warn capacity-error-banner" role="alert"><Icon name="warning" size={14} /><span>{(() => { const diag = runDiagnostic(latest); if (diag && task.capacityReason && !diag.includes(task.capacityReason)) return `${diag} (${task.capacityReason})`; return diag ?? task.capacityReason ?? t('Server capacity unavailable (503).', 'Model tạm hết chỗ trên máy chủ (503).'); })()}</span></div>}
        {detailSummary?.mismatch && detailSummary.requested && detailSummary.actual && <div className="banner banner-warn model-mismatch-banner" role="alert"><Icon name="warning" size={14} /><span>{t(`Model mismatch: requested ${detailSummary.requested}, CLI ran ${detailSummary.actual}`, `Lệch model: yêu cầu ${detailSummary.requested}, nhưng CLI chạy thực tế bằng ${detailSummary.actual}`)}</span></div>}
        {latest?.quotaResetText && <div className="banner banner-warn quota-reset-banner" role="status"><Icon name="warning" size={14} /><span>{t(`Quota resets at: ${latest.quotaResetText}`, `Hạn mức mở lại: ${latest.quotaResetText}`)}</span></div>}
        {latest?.branchWarning && <div className="banner banner-warn branch-warning-banner" role="alert"><Icon name="warning" size={14} /><span>{latest.branchWarning}</span></div>}
        {task.actualBranch && task.actualBranch !== task.branch && !latest?.branchWarning && <div className="banner banner-warn branch-warning-banner" role="alert"><Icon name="warning" size={14} /><span>{t(`Branch mismatch: expected ${task.branch}, agent worked on ${task.actualBranch}`, `Lệch nhánh: dự kiến ${task.branch}, agent làm việc trên ${task.actualBranch}`)}</span></div>}
        {latest?.wipCommitted && <div className="banner banner-warn wip-committed-banner" role="status"><Icon name="info" size={14} /><span>{t('Saved WIP commit on timeout', 'Đã lưu WIP khi timeout')}</span></div>}
        {task.status === 'running' && <ProgressLine row={taskObservation} />}
        <JobCheck run={latest} /><TaskActions key={task.id} task={task} run={latest} baseBranch={plan?.baseBranch ?? ''} terminalHeight={320} onTerminalHeight={() => {}} />
      </div>
      <div className="task-tabs-row"><div className="jtabs" role="tablist" aria-label={t('Job details', 'Chi tiết công việc')}>{tabs.map((item, index) => <button className="stab" id={`task-tab-${item.id}`} key={item.id} role="tab" tabIndex={tab === item.id ? 0 : -1} aria-selected={tab === item.id} aria-controls="task-tab-panel" onClick={() => setTab(item.id)} onKeyDown={event => moveTab(event, index)}>{item.label}</button>)}</div><button type="button" className="btn ghost sm zoom-toggle" aria-pressed={zoom} aria-label={zoom ? t('Shrink the log', 'Thu nhỏ nhật ký') : t('Expand the log', 'Phóng to nhật ký')} title={zoom ? t('Back to the two-column split (Esc)', 'Trở lại chia hai cột (Esc)') : t('Hide the header and widen the log', 'Ẩn đầu trang và mở rộng nhật ký')} onClick={toggleZoom}><Icon name={zoom ? 'minimize' : 'maximize'} size={13} /><span>{zoom ? t('Shrink', 'Thu nhỏ') : t('Expand', 'Phóng to')}</span></button></div>
      <div className="panes" ref={panesRef}><div className={`pane ${tab === 'log' ? 'logbox' : tab === 'diff' ? 'diffbox' : 'scroll'}`} id="task-tab-panel" role="tabpanel" aria-labelledby={`task-tab-${tab}`}>{tab === 'log' ? <LogView runs={runs} events={events} runId={selectedRun?.id ?? null} loading={!log.loaded} error={log.error} onRetry={() => selectedRun && loadEvents(selectedRun.id, true)} onSelectRun={id => setSelectedRuns(current => ({ ...current, [task.id]: id }))} /> : tab === 'diff' ? <DiffView key={task.id} files={diff.diff?.files ?? []} patch={diff.diff?.patch ?? ''} loading={!diff.loaded} error={diff.error} onRetry={diff.reload} taskId={task.id} worktreePath={task.worktreePath} /> : tab === 'token' ? <TokenTab agent={task.agent} rows={usageRows} loading={!taskUsage.loaded} error={taskUsage.error} onRetry={taskUsage.reload} /> : <><BriefView runs={runs} /><div className="request-location"><code>{task.worktreePath}</code><button className="btn" aria-label={isDesktop() ? t('Open worktree', 'Mở worktree') : t('Copy worktree path', 'Sao chép đường dẫn worktree')} onClick={() => void pathAction()}><Icon name="folder" size={14} />{isDesktop() ? t('Open worktree', 'Mở worktree') : t('Copy worktree path', 'Sao chép đường dẫn worktree')}</button>{locationError && <p role="alert">{locationError}</p>}</div>{snapshot?.runs.find(row => row.taskId === task.id)?.models.map(model => <code className="model-note" key={model.name}>{model.name} · {model.source}</code>)}</>}</div></div>
    </> : <><h4>{t('Selected job', 'Công việc đã chọn')}<span className="spacer">—</span></h4><div className="empty">{t('Select a job to see its log, changes and request.', 'Chọn công việc để xem nhật ký, thay đổi và yêu cầu.')}</div></>}</section></div>
  </div>;
}
