import { useEffect, useRef, useState } from 'react';
import type { DashboardAgent } from '../../../shared/dashboard.js';
import type { Task } from '../../../shared/types.js';
import type { CliWorkspace } from '../cli-workspace.js';
import { Icon } from '../components/Icon.js';
import { ModelRows, ToolQuota } from './Dashboard.js';
import { AgentHeader, CheckTime, Legend, Notice, PageHead, Stats } from './Common.js';
import { useLanguage } from './language.js';
import { agentNames, clock, known, useStats } from './model.js';

type AgentCardId = `cli:${DashboardAgent}`;

export interface AgentsPageProps {
  visible?: boolean;
  cli: CliWorkspace;
  tasks: Task[];
  onDetails: (agent: DashboardAgent) => void;
  onTask: (id: string) => void;
}

export function AgentsPage({ visible = true, cli, tasks, onDetails, onTask }: AgentsPageProps) {
  const { t } = useLanguage(); const stats = useStats(7, '', visible); const tools = cli.snapshot?.tools ?? [];
  const checks = tools.map((tool) => tool.lastCheck?.checkedAt).filter(known);
  const [focusedCardId, setFocusedCardId] = useState<AgentCardId | null>(null);
  const focusBtnRefs = useRef<Partial<Record<AgentCardId, HTMLButtonElement | null>>>({});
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

  const handleCardClick = (cardId: AgentCardId, e: React.MouseEvent) => {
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

  return <section className="wrap agents-page" data-page="agents" onClick={handlePageClick}>
    <PageHead title="AGENT" accent="CLI" large label={t('Agent CLI', 'Agent CLI')} eyebrow={t('AI workspace', 'Không gian làm việc AI')} actions={<><span className="stamp">{checks.length ? clock(Math.max(...checks)) : '—'}</span><button className={`check-all${cli.checkingAll.active ? ' is-checking' : ''}`} aria-busy={cli.checkingAll.active || undefined} aria-label={cli.checkingAll.active ? `${t('Checking', 'Đang kiểm tra')} ${cli.checkingAll.done}/${cli.checkingAll.total}` : t('Check all', 'Kiểm tra tất cả')} disabled={!tools.length || Boolean(cli.checking) || cli.checkingAll.active} onClick={() => void cli.checkAll()}><svg className="check-pill-beam" aria-hidden="true"><rect pathLength={100} /></svg><span className={cli.checkingAll.active ? 'spin' : ''}><Icon name="refresh" size={16} /></span><span>{cli.checkingAll.active ? `${t('Checking', 'Đang kiểm tra')} ${cli.checkingAll.done}/${cli.checkingAll.total}` : t('Check all', 'Kiểm tra tất cả')}</span></button></>} />
    {cli.message && <Notice message={cli.message} error={cli.messageKind === 'error'} onRetry={cli.messageKind === 'error' ? () => void cli.checkAll() : undefined} />}
    {stats.error && <Notice message={stats.error} error onRetry={stats.retry} />}
    <div className="zones">
      {tools.map((tool) => {
        const cardId: AgentCardId = `cli:${tool.agent}`;
        const cardLabel = tool.title || agentNames[tool.agent] || tool.agent;
        const isFocused = focusedCardId === cardId;
        const isDimmed = focusedCardId !== null && !isFocused;
        const last = [...tasks].reverse().find((task) => task.agent === tool.agent);
        return (
          <article
            className={`card${isFocused ? ' is-focused' : ''}${isDimmed ? ' is-dimmed' : ''}`}
            data-card-id={cardId}
            data-tool={tool.agent}
            key={tool.agent}
            aria-busy={cli.checking === tool.agent || undefined}
            onFocusCapture={() => {
              if (pointerDownOnFocusBtnRef.current) return;
              if (focusedCardId !== null && focusedCardId !== cardId) setFocusedCardId(cardId);
            }}
            onClick={(e) => handleCardClick(cardId, e)}
          >
            <div className="card-head-row">
              <AgentHeader tool={tool} />
              <button
                ref={(el) => {
                  focusBtnRefs.current[cardId] = el;
                }}
                type="button"
                className={`card-focus-btn${isFocused ? ' active' : ''}`}
                aria-pressed={isFocused}
                aria-label={isFocused ? `${t('Unfocus', 'Bỏ tập trung')} ${cardLabel}` : `${t('Focus', 'Tập trung')} ${cardLabel}`}
                onPointerDown={() => {
                  pointerDownOnFocusBtnRef.current = true;
                }}
                onClick={(e) => {
                  pointerDownOnFocusBtnRef.current = false;
                  e.stopPropagation();
                  setFocusedCardId((curr) => (curr === cardId ? null : cardId));
                }}
              >
                {isFocused ? t('Unfocus', 'Bỏ tập trung') : t('Focus', 'Tập trung')}
              </button>
            </div>
            <div className="statusline" title={tool.lastCheck?.currentModel?.id ?? tool.lastCheck?.plan?.name}>
              {tool.lastCheck?.currentModel?.label
                ? `${tool.lastCheck.currentModel.label}${tool.lastCheck.currentModel.effort ? ` · effort ${tool.lastCheck.currentModel.effort}` : ''}`
                : tool.agent === 'qodercli'
                  ? (tool.lastCheck?.plan?.name ?? t('Credit-based CLI', 'CLI tính theo credit'))
                  : tool.agent === 'agy'
                    ? t('Multi-model quota matrix', 'Ma trận hạn mức đa model')
                    : tool.agent === 'opencode'
                      ? ((tool.lastCheck?.keyPools?.length ?? 0) > 0
                          ? `${tool.lastCheck!.keyPools!.length} ${t('key pool configured', 'key pool đã cấu hình')}`
                          : t('BYOK multi-provider CLI', 'CLI đa nguồn BYOK'))
                      : t('Model not reported', 'Chưa đọc được model')}
            </div>
            <ToolQuota tool={tool} />
            {(tool.agent === 'qodercli' || tool.agent === 'opencode') && <ModelRows tool={tool} />}
            <Stats stats={stats.loaded && !stats.error ? stats.rows.find((row) => row.agent === tool.agent) : undefined} dashboard />
            <button className="lastjob" disabled={!last} onClick={() => last && onTask(last.id)}>
              <span className="lj-head">
                <span className="lj-k">{t('Last job', 'Công việc gần nhất')}</span>
                <span className={`lj-s ${last?.status === 'failed' || last?.status === 'timeout' || last?.status === 'interrupted' ? 'bad' : last?.status === 'review' || last?.status === 'queued' ? 'plain' : 'ok'}`}>{last?.status === 'review' ? t('Review', 'Chờ duyệt') : last?.status ?? '—'}</span>
              </span>
              <span className="lj-t" title={last?.title}>
                {last ? <><b>{last.id}</b> {last.title}</> : t('No jobs yet', 'Chưa có công việc')}
              </span>
            </button>
            <footer className="foot">
              <CheckTime tool={tool} />
              <button
                className={`btn${cli.checking === tool.agent ? ' is-checking' : ''}`}
                aria-busy={cli.checking === tool.agent || undefined}
                disabled={Boolean(cli.checking)}
                onClick={() => void cli.check(tool.agent)}
                aria-label={`${t('Check', 'Kiểm tra')} ${tool.title}`}
              >
                <svg className="check-pill-beam" aria-hidden="true">
                  <rect pathLength={100} />
                </svg>
                <span className={cli.checking === tool.agent ? 'spin' : ''}>
                  <Icon name="refresh" size={14} />
                </span>
                {cli.checking === tool.agent ? t('Checking…', 'Đang kiểm tra…') : t('Check', 'Kiểm tra')}
              </button>
              <button className="btn ghost" onClick={() => onDetails(tool.agent)}>
                {t('Details', 'Chi tiết')} →
              </button>
            </footer>
          </article>
        );
      })}
      {!cli.snapshot && [0, 1, 2, 3].map(index => <article className="card skeleton-card" key={index}><div /><div /><div /></article>)}
    </div>
    <div className="noterow"><p className="tablenote">{t('Each card is one tool zone. The dot shows the latest quota and key health.', 'Mỗi thẻ là một công cụ. Chấm trạng thái theo lần kiểm tra hạn mức và key gần nhất.')}</p><Legend /></div>
  </section>;
}