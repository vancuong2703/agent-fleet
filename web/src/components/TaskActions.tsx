import { lazy, Suspense, useEffect, useId, useLayoutEffect, useRef, useState } from 'react';
import { MoreHorizontal } from 'lucide-react';

import type { AgyAccountInfo } from '../../../shared/agy-accounts.js';
import type { CommandPolicy, MergeResult, Run, Task } from '../../../shared/types.js';
import type { AgentModelList } from '../../../shared/model-data.js';
import { parseDurationMinutes } from '../../../shared/run-diagnostics.js';
import { api } from '../api.js';
import { mergeErrorMessage, needsForceMerge, taskActions } from '../store.js';
import { ConfirmDialog } from './ConfirmDialog.js';
import { ThinkingPicker } from './ThinkingPicker.js';
import { ModelPicker } from './ModelPicker.js';
import { useLanguage } from '../ui/language.js';
const TerminalPanel = lazy(() => import('./TerminalPanel.js').then((module) => ({ default: module.TerminalPanel })));

export interface TaskActionsProps {
  task: Task;
  baseBranch: string;
  run?: Run | null;
  terminalHeight?: number;
  onTerminalHeight?: (height: number) => void;
}

type Pending = 'merge' | 'discard' | 'terminal' | null;

/**
 * Action bar for the selected task. Dừng and Đánh dấu xong fire immediately;
 * Merge, Huỷ and terminal takeover go through an in-page `ConfirmDialog`.
 * Merge failures are translated to Vietnamese and shown above the buttons.
 */
export function TaskActions({ task, baseBranch, run, terminalHeight, onTerminalHeight }: TaskActionsProps) {
  const { t } = useLanguage();
  const actions = taskActions(task.status);
  const [pending, setPending] = useState<Pending>(null);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<string | null>(null);
  const [terminalOpen, setTerminalOpen] = useState(false);
  const [retryOpen, setRetryOpen] = useState(false);
  const [retryNote, setRetryNote] = useState('Hoàn tất công việc và chạy lại kiểm tra.');
  const [retryPolicy, setRetryPolicy] = useState<CommandPolicy>(
    task.agent === 'dsh' ? (run?.commandPolicy === 'auto' ? 'auto' : 'ask') : (run?.commandPolicy ?? 'ask')
  );
  const [retryAllowed, setRetryAllowed] = useState((run?.allowedCommands ?? []).join('\n'));
  const [resumeSession, setResumeSession] = useState(true);
  const [retryModel, setRetryModel] = useState<string | null>(run?.model ?? null);
  const [retryEffort, setRetryEffort] = useState<string | null>(run?.reasoningEffort ?? null);
  const [retryModels, setRetryModels] = useState<AgentModelList | null>(null);
  const [retryModelsLoading, setRetryModelsLoading] = useState(false);
  const [retryModelsError, setRetryModelsError] = useState<string | null>(null);
  const [menuOpen, setMenuOpen] = useState(false);
  const [dirtyResult, setDirtyResult] = useState<{ ok: false; reason: 'dirty'; files?: string[]; message?: string; overlapping?: string[] } | null>(null);
  const [triedAllowDirty, setTriedAllowDirty] = useState(false);
  const [retryTimeout, setRetryTimeout] = useState('');
  const [retryAllowedReadDirs, setRetryAllowedReadDirs] = useState('');
  const [retryAccount, setRetryAccount] = useState<string>(run?.account ?? task.account ?? 'agy');
  const [agyAccounts, setAgyAccounts] = useState<AgyAccountInfo[]>([]);
  const menuButton = useRef<HTMLButtonElement>(null);
  const menu = useRef<HTMLDivElement>(null);
  const menuId = useId();
  const mergeReasonId = useId();
  const [diffRevision, setDiffRevision] = useState(0);
  const [mergeDiff, setMergeDiff] = useState<{ taskId: string; runId?: string; count: number | null; failed: boolean } | null>(null);

  // Switching tasks never leaves the previous task's terminal mounted.
  useEffect(() => {
    setTerminalOpen(false);
    setRetryOpen(false);
    setPending(null);
    setMenuOpen(false);
    setMessage(null);
    setDirtyResult(null);
    setTriedAllowDirty(false);
    setRetryTimeout(run?.timeoutMin ? `${run.timeoutMin}m` : '');
    setRetryAllowedReadDirs((run?.allowedReadDirs ?? []).join('\n'));
    setRetryPolicy(task.agent === 'dsh' ? (run?.commandPolicy === 'auto' ? 'auto' : 'ask') : (run?.commandPolicy ?? 'ask'));
    setRetryAllowed((run?.allowedCommands ?? []).join('\n'));
    setResumeSession(true);
    setRetryModel(run?.model ?? null);
    setRetryEffort(run?.reasoningEffort ?? null);
    setRetryAccount(run?.account ?? task.account ?? 'agy');
  }, [task.id, run?.id]);

  // The retry box reuses the same model picker as the composer; it preselected
  // the previous run's model so retry/continue keeps the same CLI model.
  useEffect(() => {
    if (!retryOpen) return;
    let active = true;
    setRetryModelsLoading(true);
    void api.agentModels(task.agent).then(
      (list) => { if (active) { setRetryModels(list); setRetryModelsError(null); } },
      (cause) => { if (active) setRetryModelsError(cause instanceof Error ? cause.message : String(cause)); },
    ).finally(() => { if (active) setRetryModelsLoading(false); });
    return () => { active = false; };
  }, [retryOpen, task.agent]);

  useEffect(() => {
    if (!retryOpen || task.agent !== 'agy') {
      setAgyAccounts([]);
      return;
    }
    let active = true;
    void api.agyAccounts().then(
      (list) => { if (active && Array.isArray(list)) setAgyAccounts(list); },
      () => { if (active) setAgyAccounts([]); },
    );
    return () => { active = false; };
  }, [retryOpen, task.agent]);

  useEffect(() => {
    let active = true;
    setMergeDiff(null);
    if (['review', 'done', 'failed', 'timeout', 'quota'].includes(task.status)) void api.diff(task.id).then(
      diff => { if (active) setMergeDiff({ taskId: task.id, runId: run?.id, count: diff.files.length, failed: false }); },
      () => { if (active) setMergeDiff({ taskId: task.id, runId: run?.id, count: null, failed: true }); },
    );
    return () => { active = false; };
  }, [task.id, task.status, run?.id, terminalOpen, diffRevision]);

  useLayoutEffect(() => {
    if (!menuOpen) return;
    menu.current?.querySelector<HTMLElement>('[role="menuitem"]')?.focus();
    const dismiss = (event: PointerEvent) => {
      if (!menu.current?.contains(event.target as Node) && !menuButton.current?.contains(event.target as Node)) setMenuOpen(false);
    };
    const escape = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.preventDefault();
        setMenuOpen(false);
        menuButton.current?.focus();
      }
    };
    document.addEventListener('pointerdown', dismiss);
    document.addEventListener('keydown', escape);
    return () => {
      document.removeEventListener('pointerdown', dismiss);
      document.removeEventListener('keydown', escape);
    };
  }, [menuOpen]);

  const fail = (cause: unknown): void => {
    setMessage(cause instanceof Error ? cause.message : String(cause));
  };

  const invoke = async (fn: () => Promise<void>): Promise<void> => {
    setBusy(true);
    setMessage(null);
    try {
      await fn();
    } catch (cause) {
      fail(cause);
    } finally {
      setBusy(false);
      setPending(null);
    }
  };

  const merge = (force = false, allowDirtyUnrelated = false): Promise<void> =>
    invoke(async () => {
      setDirtyResult(null);
      const result = await api.merge(task.id, {
        ...(force ? { force: true } : {}),
        ...(allowDirtyUnrelated ? { allowDirtyUnrelated: true } : {}),
      });
      if (!result.ok) {
        if (result.reason === 'dirty') {
          setDirtyResult({ ...result, reason: 'dirty' });
          setTriedAllowDirty(allowDirtyUnrelated);
        }
        setMessage(mergeErrorMessage(result, baseBranch));
      } else {
        setDirtyResult(null);
        setTriedAllowDirty(false);
      }
    });

  // A live agent must stop before the user takes the worktree over; a finished
  // task opens the shell without touching its status.
  const openTerminal = (): void => {
    if (task.status === 'running') setPending('terminal');
    else setTerminalOpen(true);
  };

  const confirm = (() => {
    if (pending === 'merge') {
      const force = needsForceMerge(run) || ['failed', 'timeout', 'quota'].includes(task.status);
      return {
        title: force ? t('Merge anyway?', 'Vẫn merge?') : t('Merge this branch?', 'Merge nhánh này?'),
        message: force
          ? t('This run has a failed check or agent error. Merge anyway?', 'Run này có check lỗi / lỗi agent. Vẫn merge?')
          : t(`Merge ${task.branch} into ${baseBranch}?`, `Merge ${task.branch} vào ${baseBranch}?`),
        confirmLabel: 'Merge',
        danger: force,
        onConfirm: () => merge(force),
      };
    }
    if (pending === 'discard') {
      return {
        title: t('Discard this job?', 'Xoá công việc này?'),
        message: t('This deletes the worktree, branch and unmerged changes. Run history is kept.', 'Worktree, nhánh và mọi thay đổi chưa Merge của công việc sẽ bị xoá. Lịch sử vẫn được giữ lại.'),
        confirmLabel: t('Delete worktree and changes', 'Xoá worktree và thay đổi'),
        danger: true,
        onConfirm: () => invoke(() => api.discard(task.id)),
      };
    }
    if (pending === 'terminal') {
      return {
        title: t('Take over this terminal?', 'Tiếp quản terminal?'),
        message: t('The running agent will stop before opening the terminal. You can then work in its worktree.', 'Agent đang chạy sẽ bị dừng trước khi mở terminal. Công việc chuyển sang trạng thái tiếp quản để bạn thao tác trong worktree.'),
        confirmLabel: t('Stop agent and take over', 'Dừng agent và tiếp quản'),
        danger: false,
        onConfirm: () =>
          invoke(async () => {
            await api.takeover(task.id);
            setTerminalOpen(true);
          }),
      };
    }
    return null;
  })();

  const terminalAvailable = task.status !== 'queued' && task.status !== 'waiting_capacity' && task.status !== 'merged' && task.status !== 'discarded';
  const currentDiff = mergeDiff?.taskId === task.id && mergeDiff.runId === run?.id ? mergeDiff : null;
  const mergeDisabledReason = busy ? 'Đang xử lý thao tác.'
    : currentDiff?.failed ? 'Không đọc được thay đổi, chưa thể Merge.'
    : !currentDiff ? 'Đang tải thay đổi để kiểm tra Merge.'
    : currentDiff.count === 0 ? 'Không có thay đổi để Merge.' : null;

  return (
    <div className="task-actions-wrap">
      <div className="task-actions">
        <div className="task-actions-secondary">
          {terminalAvailable && (
            <button type="button" className={`action-btn${terminalOpen ? ' action-primary' : ''}`} disabled={busy} onClick={openTerminal}>
              {task.status === 'running' ? t('Take over terminal', 'Tiếp quản terminal') : t('Open CLI', 'Mở terminal')}
            </button>
          )}
          {['review', 'done', 'merged', 'failed', 'timeout', 'quota', 'interrupted', 'waiting_capacity'].includes(task.status) && <button type="button" className="action-btn" disabled={busy} onClick={() => setRetryOpen((open) => !open)}>{task.status === 'merged' ? t('Continue', 'Tiếp tục') : t('Retry', 'Thử lại')}</button>}
          {actions.includes('discard') && <div className="task-overflow">
            <button ref={menuButton} type="button" className="action-btn task-overflow-trigger" aria-label="Thao tác khác" title="Thao tác khác" aria-haspopup="menu" aria-expanded={menuOpen} aria-controls={menuOpen ? menuId : undefined} disabled={busy}
              onClick={() => setMenuOpen(open => !open)} onKeyDown={event => { if (event.key === 'ArrowDown' || event.key === 'ArrowUp') { event.preventDefault(); setMenuOpen(true); } }}>
              <MoreHorizontal size={18} strokeWidth={1.75} aria-hidden="true" />
            </button>
            {menuOpen && <div ref={menu} id={menuId} role="menu" aria-label="Thao tác khác của công việc" className="task-overflow-menu" onKeyDown={event => {
              if (['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(event.key)) { event.preventDefault(); menu.current?.querySelector<HTMLElement>('[role="menuitem"]')?.focus(); }
              if (event.key === 'Tab') { setMenuOpen(false); menuButton.current?.focus(); }
            }}>
              <button type="button" role="menuitem" tabIndex={-1} className="action-btn action-danger" onClick={() => { menuButton.current?.focus(); setMenuOpen(false); setPending('discard'); }}>{t('Discard job…', 'Huỷ công việc…')}</button>
            </div>}
          </div>}
        </div>
        <div className="task-actions-primary">
        {actions.includes('stop') && (
          <button
            type="button"
            className="action-btn action-primary"
            disabled={busy}
            onClick={() => invoke(() => api.stop(task.id))}
          >
            {t('Stop', 'Dừng')}
          </button>
        )}
        {actions.includes('markDone') && (
          <button
            type="button"
            className="action-btn action-primary"
            disabled={busy}
            onClick={() => invoke(() => api.markDone(task.id))}
          >
            {t('Mark done', 'Đánh dấu xong')}
          </button>
        )}
        {actions.includes('merge') && (
          <span className="merge-control" tabIndex={mergeDisabledReason ? 0 : undefined} title={mergeDisabledReason ?? undefined} aria-describedby={mergeDisabledReason ? mergeReasonId : undefined}><button
            type="button"
            className="action-btn action-primary"
            disabled={mergeDisabledReason !== null}
            title={mergeDisabledReason ?? 'Merge thay đổi vào nhánh gốc'}
            aria-describedby={mergeDisabledReason ? mergeReasonId : undefined}
            onClick={() => setPending('merge')}
          >
            Merge
          </button></span>
        )}
        </div>
      </div>
      {actions.includes('merge') && mergeDisabledReason && <div className="task-merge-help"><span id={mergeReasonId} role="tooltip">{mergeDisabledReason}</span>{currentDiff?.failed && !busy && <button type="button" className="text-button" onClick={() => setDiffRevision(value => value + 1)}>Tải lại thay đổi</button>}</div>}
      {message !== null && (
        <div className="action-message-box" role="alert">
          <p className="action-message">{message}</p>
          {dirtyResult && !triedAllowDirty && (
            <div className="dirty-merge-actions" style={{ marginTop: 6 }}>
              <button
                type="button"
                className="action-btn action-sm"
                disabled={busy}
                onClick={() => {
                  const force = needsForceMerge(run) || ['failed', 'timeout', 'quota'].includes(task.status);
                  void merge(force, true);
                }}
              >
                {t('Merge ignoring unrelated files', 'Merge bỏ qua file không liên quan')}
              </button>
            </div>
          )}
        </div>
      )}
      {retryOpen && (
        <form
          className="retry-form"
          onSubmit={(event) => {
            event.preventDefault();
            let parsedTimeout: number | undefined;
            if (retryTimeout.trim()) {
              const val = parseDurationMinutes(retryTimeout.trim());
              if (val === null) {
                setMessage(t('Invalid timeout duration (e.g. 45m, 1h)', 'Thời gian giới hạn không hợp lệ (vd: 45m, 1h)'));
                return;
              }
              parsedTimeout = val;
            }
            const allowed = retryAllowed.split(/\r?\n/).map((line) => line.trim()).filter(Boolean);
            const allowedReadDirs = retryAllowedReadDirs.split(/\r?\n/).map((line) => line.trim()).filter(Boolean);
            const previousAccount = run?.account ?? task.account ?? 'agy';
            const includeRetryAccount = task.agent === 'agy' && ((retryAccount ?? 'agy') !== previousAccount || retryAccount !== 'agy');
            void invoke(async () => {
              await api.retry(task.id, {
                note: retryNote,
                resumeSession: run?.sessionId ? resumeSession : false,
                ...(retryModel ? { model: retryModel } : {}),
                reasoningEffort: retryEffort,
                ...(parsedTimeout !== undefined ? { timeoutMin: parsedTimeout } : {}),
                ...(task.agent === 'agy' ? {
                  ...(includeRetryAccount ? { account: retryAccount === 'agy' ? null : retryAccount } : {}),
                  commandPolicy: retryPolicy,
                  ...(retryPolicy === 'check-only' && allowed.length > 0 ? { allowedCommands: allowed } : {}),
                  ...(allowedReadDirs.length > 0 ? { allowedReadDirs } : {}),
                } : task.agent === 'dsh' ? {
                  commandPolicy: retryPolicy === 'auto' ? 'auto' : 'ask',
                } : {})
              });
              setRetryOpen(false);
            });
          }}
        >
          <div className="field-card">
            <div className="field-card-head">
              <label htmlFor="retry-note-input" className="field-card-label">Ghi chú lần thử lại</label>
              <span className="field-card-meta">{task.agent}</span>
            </div>
            <textarea
              id="retry-note-input"
              aria-label="Ghi chú lần thử lại"
              value={retryNote}
              required
              rows={2}
              onChange={(event) => setRetryNote(event.target.value)}
            />
          </div>
          <div className="field-card">
            <div className="field-card-head">
              <label htmlFor="retry-timeout-input" className="field-card-label">{t('Timeout (optional)', 'Thời gian giới hạn (tuỳ chọn)')}</label>
            </div>
            <input
              id="retry-timeout-input"
              aria-label={t('Timeout (optional)', 'Thời gian giới hạn (tuỳ chọn)')}
              value={retryTimeout}
              onChange={(event) => setRetryTimeout(event.target.value)}
              placeholder={t('Default (e.g. 45m)', 'Mặc định (vd: 45m)')}
              spellCheck={false}
            />
          </div>
          {run?.sessionId && (
            <label className="field-inline">
              <input type="checkbox" checked={resumeSession} onChange={(event) => setResumeSession(event.target.checked)} />
              <span>{t(`Keep previous session context (${run.sessionId.slice(0, 8)}…)`, `Giữ ngữ cảnh phiên trước (${run.sessionId.slice(0, 8)}…)`)}</span>
            </label>
          )}
          {(task.agent === 'agy' || task.agent === 'dsh') && (
            <div className="command-policy">
              {task.agent === 'agy' && (agyAccounts.length > 1 || retryAccount !== 'agy') && (() => {
                const installed = agyAccounts.filter((entry) => entry.installed);
                const options: Array<{ id: string; label: string }> = installed.length
                  ? installed.map((entry) => ({ id: entry.id, label: `${entry.id} · ${entry.label}` }))
                  : [{ id: 'agy', label: 'agy' }];
                if (!options.some((opt) => opt.id === retryAccount)) {
                  options.push({ id: retryAccount, label: retryAccount });
                }
                return (
                  <div className="field-card">
                    <div className="field-card-head">
                      <label htmlFor="retry-agy-account" className="field-card-label">{t('AGY account', 'Tài khoản AGY')}</label>
                    </div>
                    <select
                      id="retry-agy-account"
                      aria-label={t('AGY account', 'Tài khoản AGY')}
                      value={retryAccount}
                      onChange={(event) => setRetryAccount(event.target.value)}
                    >
                      {options.map((opt) => (
                        <option key={opt.id} value={opt.id}>{opt.label}</option>
                      ))}
                    </select>
                  </div>
                );
              })()}
              <div className="field-card">
                <div className="field-card-head">
                  <label htmlFor="retry-policy-select" className="field-card-label">
                    {task.agent === 'dsh' ? 'Sandbox DSH cho lần thử này' : 'Quyền lệnh cho lần thử này'}
                  </label>
                </div>
                {task.agent === 'dsh' ? (
                  <select
                    id="retry-policy-select"
                    aria-label="Quyền sandbox DSH khi thử lại"
                    value={retryPolicy === 'auto' ? 'auto' : 'ask'}
                    onChange={(event) => setRetryPolicy(event.target.value as CommandPolicy)}
                  >
                    <option value="ask">Sandbox workspace-write an toàn (mặc định)</option>
                    <option value="auto">Tắt sandbox DSH (danger-full-access — chỉ phiên này)</option>
                  </select>
                ) : (
                  <select
                    id="retry-policy-select"
                    aria-label="Quyền lệnh AGY khi thử lại"
                    value={retryPolicy}
                    onChange={(event) => setRetryPolicy(event.target.value as CommandPolicy)}
                  >
                    <option value="ask">Hỏi quyền theo mặc định của AGY</option>
                    <option value="check-only">Chỉ lệnh kiểm tra và danh sách cho phép</option>
                    <option value="auto">Tự duyệt lệnh terminal (chỉ phiên này)</option>
                  </select>
                )}
              </div>
              {task.agent === 'agy' && retryPolicy === 'check-only' && (
                <div className="field-card">
                  <div className="field-card-head">
                    <label htmlFor="retry-allowed-cmds" className="field-card-label">Lệnh được cho phép thêm</label>
                  </div>
                  <textarea
                    id="retry-allowed-cmds"
                    rows={3}
                    value={retryAllowed}
                    onChange={(event) => setRetryAllowed(event.target.value)}
                    placeholder={'npm test\nnode check.cjs'}
                  />
                </div>
              )}
              {task.agent === 'agy' && (
                <div className="field-card" style={{ marginTop: 8 }}>
                  <div className="field-card-head">
                    <label htmlFor="retry-allowed-read-dirs" className="field-card-label">{t('Extra read directories (one per line)', 'Thư mục đọc thêm (mỗi dòng 1 đường dẫn)')}</label>
                  </div>
                  <textarea
                    id="retry-allowed-read-dirs"
                    rows={2}
                    value={retryAllowedReadDirs}
                    onChange={(event) => setRetryAllowedReadDirs(event.target.value)}
                    placeholder={'C:\\docs\nC:\\shared-data'}
                  />
                </div>
              )}
              {task.agent === 'dsh' ? (
                <p className="small-note">
                  Mặc định dùng sandbox workspace-write an toàn (tự từ chối leo thang quyền). Chỉ tắt sandbox (danger-full-access) khi DSH cần tự chạy Vitest/Vite hoặc git commit trực tiếp trong phiên.
                </p>
              ) : (
                <p className="small-note">Dùng “Tự duyệt” khi lần trước thất bại vì AGY bị chặn quyền chạy lệnh. Quyền chỉ áp dụng phiên này và được ghi nhật ký.</p>
              )}
            </div>
          )}
          <ModelPicker agent={task.agent} list={retryModels} value={retryModel} onChange={value => { setRetryModel(value); setRetryEffort(null); }} loading={retryModelsLoading} error={retryModelsError} />
          <ThinkingPicker agent={task.agent} model={retryModel ?? retryModels?.defaultModel ?? null} value={retryEffort} onChange={setRetryEffort} />
          <div className="retry-actions">
            <button type="button" className="action-btn" onClick={() => setRetryOpen(false)} disabled={busy}>{t('Cancel', 'Huỷ')}</button>
            <button className="action-btn action-primary" disabled={busy} type="submit">Chạy lại agent</button>
          </div>
        </form>
      )}

      {terminalOpen && (
        <Suspense fallback={<p className="small-note">Đang tải terminal…</p>}><TerminalPanel taskId={task.id} height={terminalHeight} onHeightChange={onTerminalHeight} onClose={() => setTerminalOpen(false)} /></Suspense>
      )}

      {confirm !== null && (
        <ConfirmDialog
          title={confirm.title}
          message={confirm.message}
          confirmLabel={confirm.confirmLabel}
          cancelLabel={t('Cancel', 'Huỷ bỏ')}
          danger={confirm.danger}
          busy={busy}
          onConfirm={confirm.onConfirm}
          onCancel={() => setPending(null)}
        />
      )}
    </div>
  );
}
