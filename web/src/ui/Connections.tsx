import { useEffect, useMemo, useState } from 'react';
import type {
  ConnectedClient,
  ConnectedToolId,
  ConnectionDailyStat,
  ConnectionHistoryEntry,
} from '../api.js';
import type { LeaderGuide } from '../../../shared/leader-guide.js';
import { api } from '../api.js';
import { copyText } from '../desktop.js';
import { Icon } from '../components/Icon.js';
import { ClientLogo, Notice, PageHead } from './Common.js';
import { useLanguage } from './language.js';
import { clock } from './model.js';

const ACTIVE_WINDOW_MS = 5 * 60_000;
const INITIAL_CARDS_LIMIT = 4;
const INITIAL_HISTORY_LIMIT = 8;

const TOOL_FILTERS: ReadonlyArray<{ id: 'all' | ConnectedToolId; en: string; vi: string }> = [
  { id: 'all', en: 'All', vi: 'Tất cả' },
  { id: 'agy', en: 'AGY', vi: 'AGY' },
  { id: 'codex', en: 'Codex', vi: 'Codex' },
  { id: 'qodercli', en: 'Qoder', vi: 'Qoder' },
  { id: 'opencode', en: 'OpenCode', vi: 'OpenCode' },
  { id: 'dsh', en: 'DSH', vi: 'DSH' },
  { id: 'claude', en: 'Claude', vi: 'Claude' },
  { id: 'powershell', en: 'PowerShell', vi: 'PowerShell' },
];

const SHORT_TOOL_LABELS: Record<ConnectedToolId, string> = {
  agy: 'AGY',
  codex: 'Codex',
  qodercli: 'Qoder',
  opencode: 'OpenCode',
  dsh: 'DSH',
  claude: 'Claude',
  powershell: 'PowerShell',
  unknown: 'CLI',
};

function normalizeCwdKey(cwd: string | null | undefined): string {
  if (!cwd) return 'global';
  const clean = cwd.trim();
  if (!clean) return 'global';
  return clean.replace(/\\/g, '/').replace(/\/+$/, '').toLowerCase();
}

function localDayKey(ts: number): string {
  const date = new Date(ts);
  return `${date.getFullYear()}-${String(date.getMonth() + 1).padStart(2, '0')}-${String(date.getDate()).padStart(2, '0')}`;
}

function formatDayShort(day: string): string {
  const [, month, date] = day.split('-');
  return month && date ? `${date}/${month}` : day;
}

function formatDayFull(day: string): string {
  const [year, month, date] = day.split('-');
  return year && month && date ? `${date}/${month}/${year}` : day;
}

function formatTimeHm(ts: number): string {
  const date = new Date(ts);
  return `${String(date.getHours()).padStart(2, '0')}:${String(date.getMinutes()).padStart(2, '0')}`;
}

function formatHistorySpan(connectedAt: number, lastSeenAt: number): string {
  const date = new Date(lastSeenAt);
  const day = `${String(date.getDate()).padStart(2, '0')}/${String(date.getMonth() + 1).padStart(2, '0')}`;
  const endHm = formatTimeHm(lastSeenAt);
  if (lastSeenAt - connectedAt >= 60_000) {
    return `${day} ${formatTimeHm(connectedAt)} → ${endHm}`;
  }
  return `${day} ${endHm}`;
}

export function Connections() {
  const { t } = useLanguage();
  const [clients, setClients] = useState<ConnectedClient[]>([]);
  const [history, setHistory] = useState<ConnectionHistoryEntry[]>([]);
  const [dailyStats, setDailyStats] = useState<ConnectionDailyStat[]>([]);
  const [guide, setGuide] = useState<LeaderGuide | null>(null);
  const [loaded, setLoaded] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);
  const [attempt, setAttempt] = useState(0);
  const [showAllClients, setShowAllClients] = useState(false);
  const [dailyDays, setDailyDays] = useState<7 | 14 | 30>(14);
  const [onlyActiveDays, setOnlyActiveDays] = useState(false);
  const [selectedDay, setSelectedDay] = useState<string | null>(null);
  const [toolFilter, setToolFilter] = useState<'all' | ConnectedToolId>('all');
  const [showAllHistory, setShowAllHistory] = useState(false);
  const [confirmClear, setConfirmClear] = useState(false);
  const [clearing, setClearing] = useState(false);

  useEffect(() => {
    let cancelled = false;

    const fetchGuide = async () => {
      try {
        const data = await api.leaderGuide();
        if (!cancelled) setGuide(data);
      } catch (err) {
        if (!cancelled) setError(String(err));
      }
    };

    void fetchGuide();
    return () => {
      cancelled = true;
    };
  }, [attempt]);

  useEffect(() => {
    let cancelled = false;

    const fetchAll = async () => {
      const [clientsRes, historyRes, dailyRes] = await Promise.allSettled([
        api.connections(),
        api.connectionsHistory(200),
        api.connectionsDaily(dailyDays),
      ]);
      if (cancelled) return;

      if (clientsRes.status === 'fulfilled') {
        setClients(clientsRes.value);
        setLoaded(true);
      } else {
        setError(String(clientsRes.reason));
        setLoaded(true);
      }
      if (historyRes.status === 'fulfilled') {
        setHistory(historyRes.value);
      }
      if (dailyRes.status === 'fulfilled') {
        setDailyStats(dailyRes.value);
      }
    };

    void fetchAll();
    const interval = setInterval(() => {
      void fetchAll();
    }, 3000);

    return () => {
      cancelled = true;
      clearInterval(interval);
    };
  }, [attempt, dailyDays]);

  const copy = async (text: string) => {
    setError(null);
    setCopied(false);
    try {
      await copyText(text);
      setCopied(true);
    } catch {
      setError(t('Clipboard unavailable. Select the content manually.', 'Chưa sao chép được. Vui lòng chọn và sao chép thủ công.'));
    }
  };

  const handleClearHistory = async () => {
    setError(null);
    setClearing(true);
    try {
      await api.clearConnectionsHistory();
      setClients([]);
      setHistory([]);
      setDailyStats((prev) =>
        prev.map((row) => ({
          ...row,
          sessions: 0,
          requests: 0,
          firstSeenAt: null,
          lastSeenAt: null,
          tools: [],
          projects: [],
        })),
      );
      setSelectedDay(null);
      setConfirmClear(false);
      setShowAllHistory(false);
      setAttempt((value) => value + 1);
    } catch (err) {
      setError(String(err));
    } finally {
      setClearing(false);
    }
  };

  const now = Date.now();
  const todayKey = localDayKey(now);

  const visibleClients = showAllClients ? clients : clients.slice(0, INITIAL_CARDS_LIMIT);

  const dailySummary = useMemo(() => {
    let activeDays = 0;
    let totalSessions = 0;
    let totalRequests = 0;
    const byTool = new Map<ConnectedToolId, { toolId: ConnectedToolId; toolName: string; requests: number }>();

    for (const day of dailyStats) {
      if (day.sessions > 0 || day.requests > 0) activeDays += 1;
      totalSessions += day.sessions;
      totalRequests += day.requests;
      for (const tool of day.tools) {
        const existing = byTool.get(tool.toolId);
        if (existing) {
          existing.requests += tool.requests;
          existing.toolName = tool.toolName;
        } else {
          byTool.set(tool.toolId, {
            toolId: tool.toolId,
            toolName: tool.toolName,
            requests: tool.requests,
          });
        }
      }
    }

    const topLeader = [...byTool.values()].sort(
      (a, b) => b.requests - a.requests || a.toolId.localeCompare(b.toolId),
    )[0] ?? null;

    return {
      activeDays,
      totalDays: dailyStats.length || dailyDays,
      totalSessions,
      totalRequests,
      topLeader,
    };
  }, [dailyStats, dailyDays]);

  const maxDailyRequests = useMemo(
    () => Math.max(1, ...dailyStats.map((row) => row.requests)),
    [dailyStats],
  );

  const dailyRows = useMemo(() => {
    const newestFirst = [...dailyStats].reverse();
    return onlyActiveDays
      ? newestFirst.filter((row) => row.sessions > 0 || row.requests > 0)
      : newestFirst;
  }, [dailyStats, onlyActiveDays]);

  const filteredHistory = useMemo(
    () =>
      history.filter((entry) => {
        if (toolFilter !== 'all' && entry.toolId !== toolFilter) return false;
        if (selectedDay !== null && localDayKey(entry.lastSeenAt) !== selectedDay) return false;
        return true;
      }),
    [history, toolFilter, selectedDay],
  );

  const visibleHistory = showAllHistory
    ? filteredHistory
    : filteredHistory.slice(0, INITIAL_HISTORY_LIMIT);

  const isEntryLive = (entry: ConnectionHistoryEntry): boolean => {
    if (now - entry.lastSeenAt >= ACTIVE_WINDOW_MS) return false;
    const entryCwd = normalizeCwdKey(entry.cwd);
    return clients.some(
      (client) =>
        now - client.lastSeenAt < ACTIVE_WINDOW_MS &&
        client.toolId === entry.toolId &&
        normalizeCwdKey(client.cwd) === entryCwd &&
        (entry.pid === null || client.pid === null || client.pid === entry.pid),
    );
  };

  return (
    <div className="wrap connections-page" data-page="connections">
      <PageHead
        title="CONN"
        accent="ECTED"
        label={t('Connected tools', 'Công cụ kết nối')}
        eyebrow={t('Live CLI & leader sessions', 'Phiên CLI & leader đang kết nối')}
        actions={
          <>
            <button
              type="button"
              className="btn"
              aria-label={t('Refresh', 'Làm mới')}
              onClick={() => setAttempt((value) => value + 1)}
            >
              <Icon name="refresh" size={14} />
              {t('Refresh', 'Làm mới')}
            </button>
            <button
              type="button"
              className="btn"
              disabled={!guide}
              aria-label={t('Copy connection commands', 'Sao chép lệnh kết nối')}
              onClick={() => guide && void copy(guide.connect)}
            >
              <Icon name="terminal" size={14} />
              {t('Copy connection commands', 'Sao chép lệnh kết nối')}
            </button>
          </>
        }
      />

      {error && <Notice message={error} error onRetry={() => setAttempt((value) => value + 1)} />}
      {copied && <Notice message={t('Copied connection commands to clipboard.', 'Đã sao chép lệnh kết nối vào bộ nhớ tạm.')} />}

      {guide && (
        <section className="panel guide-connection">
          <div>
            <h4>{t('Server session', 'Phiên máy chủ')}</h4>
            <strong>{guide.baseUrl}</strong>
            <p className="mono small muted">{guide.dataDir}</p>
          </div>
          <div className="conn-stat-group">
            <div className="conn-stat">
              <span className="muted">{t('Connected tools', 'Đang kết nối')}:</span>{' '}
              <strong className="mono">{clients.length}</strong>
            </div>
            <div className="conn-stat">
              <span className="muted">{t('Saved sessions', 'Lịch sử phiên')}:</span>{' '}
              <strong className="mono">{history.length}</strong>
            </div>
          </div>
        </section>
      )}

      {loaded && clients.length === 0 && (
        <section className="panel conn-empty">
          <p>
            {t(
              'No tools have sent commands to this Fleet session yet. Copy connection commands and run in Antigravity, Codex, Qoder, OpenCode or PowerShell to see them appear here.',
              'Chưa có công cụ nào gửi lệnh tới phiên Fleet này. Sao chép lệnh kết nối và chạy trong Antigravity, Codex, Qoder, OpenCode hoặc PowerShell để thấy công cụ xuất hiện tại đây.',
            )}
          </p>
          {guide && (
            <button
              type="button"
              className="btn primary"
              aria-label={t('Copy connection commands', 'Sao chép lệnh kết nối')}
              onClick={() => void copy(guide.connect)}
            >
              <Icon name="terminal" size={14} />
              {t('Copy connection commands', 'Sao chép lệnh kết nối')}
            </button>
          )}
        </section>
      )}

      {clients.length > 0 && (
        <>
          <div className="conn-grid">
            {visibleClients.map((client) => {
              const isActive = now - client.lastSeenAt < ACTIVE_WINDOW_MS;
              return (
                <section key={client.id} className="conn-card panel">
                  <div className="conn-header">
                    <div className="conn-title-group">
                      <ClientLogo
                        toolId={client.toolId}
                        fallback={<span className="tool-logo"><Icon name="terminal" size={20} /></span>}
                      />
                      <h3>{client.toolName}</h3>
                    </div>
                    {isActive ? (
                      <span className="badge ok">{t('Active', 'Đang kết nối')}</span>
                    ) : (
                      <span className="badge plain">{t('Idle', 'Đã kết nối')}</span>
                    )}
                  </div>
                  <div className="conn-meta">
                    {client.projectName && (
                      <div className="conn-row">
                        <span className="conn-label">{t('Project', 'Dự án')}</span>
                        <span className="conn-project-pill mono" title={client.projectName}>
                          {client.projectName}
                        </span>
                      </div>
                    )}
                    <div className="conn-row">
                      <span className="conn-label">{t('Last command', 'Lệnh gần nhất')}</span>
                      <code className="mono conn-cmd" title={client.lastCommand}>
                        {client.lastCommand}
                      </code>
                    </div>
                    <div className="conn-row">
                      <span className="conn-label">{t('Working directory', 'Thư mục')}</span>
                      <code className="mono conn-cwd" title={client.cwd ?? undefined}>
                        {client.cwd ?? '—'}
                      </code>
                    </div>
                    <div className="conn-row">
                      <span className="conn-label">{t('PID & Requests', 'PID & Số lệnh')}</span>
                      <span className="mono">
                        PID {client.pid ?? '—'} · {client.requestCount} {t('requests', 'lệnh')}
                      </span>
                    </div>
                    <div className="conn-row">
                      <span className="conn-label">{t('Last seen', 'Gọi lúc')}</span>
                      <span className="mono">{clock(client.lastSeenAt)}</span>
                    </div>
                  </div>
                </section>
              );
            })}
          </div>
          {clients.length > INITIAL_CARDS_LIMIT && (
            <div className="conn-expand-row">
              <button
                type="button"
                className="btn sm"
                onClick={() => setShowAllClients((prev) => !prev)}
              >
                {showAllClients
                  ? t('Collapse', 'Thu gọn')
                  : t(`Show all (${clients.length})`, `Xem tất cả (${clients.length})`)}
              </button>
            </div>
          )}
        </>
      )}

      {/* Daily Leader Connection Statistics */}
      <section className="panel conn-section" aria-labelledby="conn-daily-heading">
        <div className="conn-section-head">
          <div className="conn-section-title">
            <h4 id="conn-daily-heading">{t('Daily leader statistics', 'Thống kê kết nối theo ngày')}</h4>
            <span className="conn-sub-note">
              {t('Click a day bar or date to filter connection history', 'Chọn cột hoặc ngày để lọc lịch sử bên dưới')}
            </span>
          </div>
          <div className="filters" role="group" aria-label={t('Statistics window', 'Khoảng thời gian thống kê')}>
            {([7, 14, 30] as const).map((days) => (
              <button
                key={days}
                type="button"
                className="chip"
                aria-pressed={dailyDays === days}
                onClick={() => setDailyDays(days)}
              >
                {days} {t('days', 'ngày')}
              </button>
            ))}
          </div>
        </div>

        <div className="conn-kpi-grid">
          <div className="conn-kpi-card">
            <span className="conn-kpi-label">{t('Active days', 'Ngày hoạt động')}</span>
            <strong className="conn-kpi-value mono">
              {dailySummary.activeDays} / {dailySummary.totalDays}
            </strong>
          </div>
          <div className="conn-kpi-card">
            <span className="conn-kpi-label">{t('Total sessions', 'Tổng phiên')}</span>
            <strong className="conn-kpi-value mono">{dailySummary.totalSessions}</strong>
          </div>
          <div className="conn-kpi-card">
            <span className="conn-kpi-label">{t('Total requests', 'Tổng lệnh')}</span>
            <strong className="conn-kpi-value mono">{dailySummary.totalRequests}</strong>
          </div>
          <div className="conn-kpi-card">
            <span className="conn-kpi-label">{t('Top leader', 'Leader chính')}</span>
            <div className="conn-kpi-leader">
              {dailySummary.topLeader ? (
                <>
                  <ClientLogo
                    toolId={dailySummary.topLeader.toolId}
                    small
                    fallback={<span className="conn-mini-dot" aria-hidden="true" />}
                  />
                  <strong className="conn-kpi-leader-name">{dailySummary.topLeader.toolName}</strong>
                  <span className="conn-kpi-leader-count mono">({dailySummary.topLeader.requests})</span>
                </>
              ) : (
                <strong className="conn-kpi-value mono">—</strong>
              )}
            </div>
          </div>
        </div>

        {dailyStats.length > 0 && (
          <div
            className="conn-daily-bars"
            role="group"
            aria-label={t('Daily request distribution', 'Biểu đồ lệnh theo ngày')}
          >
            {dailyStats.map((day) => {
              const pct = day.requests > 0
                ? Math.max(12, Math.round((day.requests / maxDailyRequests) * 100))
                : 4;
              const isSelected = selectedDay === day.day;
              const label = `${formatDayFull(day.day)}: ${day.sessions} ${t('sessions', 'phiên')}, ${day.requests} ${t('requests', 'lệnh')}`;
              return (
                <button
                  key={day.day}
                  type="button"
                  className={`conn-daily-bar${isSelected ? ' is-selected' : ''}${day.requests === 0 ? ' is-empty' : ''}`}
                  aria-pressed={isSelected}
                  aria-label={label}
                  title={label}
                  onClick={() => setSelectedDay((prev) => (prev === day.day ? null : day.day))}
                >
                  <span className="conn-daily-bar-track" aria-hidden="true">
                    <span className="conn-daily-bar-fill" style={{ height: `${pct}%` }} />
                  </span>
                  <span className="conn-daily-bar-label mono">{formatDayShort(day.day)}</span>
                </button>
              );
            })}
          </div>
        )}

        <div className="conn-daily-toolbar">
          <div className="filters" role="group" aria-label={t('Filter days', 'Lọc ngày')}>
            <button
              type="button"
              className="chip"
              aria-pressed={!onlyActiveDays}
              onClick={() => setOnlyActiveDays(false)}
            >
              {t('All', 'Tất cả')}
            </button>
            <button
              type="button"
              className="chip"
              aria-pressed={onlyActiveDays}
              onClick={() => setOnlyActiveDays(true)}
            >
              {t('Active days only', 'Chỉ ngày có hoạt động')}
            </button>
          </div>
          <span className="conn-count mono">
            {dailyRows.length} {t('days', 'ngày')}
          </span>
        </div>

        <div className="tscroll">
          <table
            className="table conn-table"
            aria-label={t('Daily leader statistics', 'Thống kê kết nối theo ngày')}
          >
            <thead>
              <tr>
                <th>{t('Day', 'Ngày')}</th>
                <th className="num">{t('Sessions', 'Số phiên')}</th>
                <th className="num">{t('Requests', 'Tổng lệnh')}</th>
                <th>{t('Leaders', 'Phân bổ Leader')}</th>
                <th>{t('Projects', 'Dự án')}</th>
                <th>{t('Time span', 'Khung giờ')}</th>
              </tr>
            </thead>
            <tbody>
              {dailyRows.length === 0 ? (
                <tr>
                  <td colSpan={6} className="conn-table-empty">
                    {t('No activity in the selected window.', 'Chưa có hoạt động trong khoảng thời gian đã chọn.')}
                  </td>
                </tr>
              ) : (
                dailyRows.map((row) => {
                  const isSelected = selectedDay === row.day;
                  const isToday = row.day === todayKey;
                  return (
                    <tr key={row.day} className={isSelected ? 'is-selected-row' : undefined}>
                      <td>
                        <button
                          type="button"
                          className={`conn-day-filter-btn mono${isSelected ? ' is-selected' : ''}`}
                          aria-pressed={isSelected}
                          aria-label={t(
                            `Filter history for ${formatDayFull(row.day)}`,
                            `Lọc lịch sử ngày ${formatDayFull(row.day)}`,
                          )}
                          onClick={() => setSelectedDay((prev) => (prev === row.day ? null : row.day))}
                        >
                          <span>{formatDayFull(row.day)}</span>
                          {isToday && <span className="badge plain">{t('Today', 'Hôm nay')}</span>}
                        </button>
                      </td>
                      <td className="num mono">{row.sessions}</td>
                      <td className="num mono">{row.requests}</td>
                      <td>
                        {row.tools.length === 0 ? (
                          <span className="muted">—</span>
                        ) : (
                          <div className="conn-tool-chips">
                            {row.tools.map((tool) => (
                              <span key={tool.toolId} className="conn-tool-chip" title={`${tool.toolName}: ${tool.requests}`}>
                                <ClientLogo
                                  toolId={tool.toolId}
                                  small
                                  fallback={<span className="conn-mini-dot" aria-hidden="true" />}
                                />
                                <span>{SHORT_TOOL_LABELS[tool.toolId] ?? tool.toolName}</span>
                                <span className="mono">{tool.requests}</span>
                              </span>
                            ))}
                          </div>
                        )}
                      </td>
                      <td>
                        {row.projects.length === 0 ? (
                          <span className="muted">—</span>
                        ) : (
                          <div className="conn-project-list">
                            {row.projects.map((project) => (
                              <span key={project} className="conn-project-pill mono">
                                {project}
                              </span>
                            ))}
                          </div>
                        )}
                      </td>
                      <td className="mono conn-timespan">
                        {row.firstSeenAt !== null && row.lastSeenAt !== null
                          ? `${formatTimeHm(row.firstSeenAt)} – ${formatTimeHm(row.lastSeenAt)}`
                          : '—'}
                      </td>
                    </tr>
                  );
                })
              )}
            </tbody>
          </table>
        </div>
      </section>

      {/* Leader Connection History */}
      <section className="panel conn-section" aria-labelledby="conn-history-heading">
        <div className="conn-section-head">
          <div className="conn-section-title">
            <h4 id="conn-history-heading">
              {t('Leader connection history', 'Lịch sử leader kết nối')}
            </h4>
            <span className="conn-count mono">
              {filteredHistory.length} / {history.length}
            </span>
          </div>
          <div className="conn-clear-controls">
            {confirmClear ? (
              <>
                <button
                  type="button"
                  className="btn danger sm"
                  disabled={clearing}
                  onClick={() => void handleClearHistory()}
                >
                  {clearing ? t('Clearing…', 'Đang xoá…') : t('Confirm clear', 'Xác nhận xoá')}
                </button>
                <button
                  type="button"
                  className="btn sm"
                  disabled={clearing}
                  onClick={() => setConfirmClear(false)}
                >
                  {t('Cancel', 'Huỷ')}
                </button>
              </>
            ) : (
              <button
                type="button"
                className="btn danger sm"
                disabled={(history.length === 0 && dailySummary.totalRequests === 0) || clearing}
                onClick={() => setConfirmClear(true)}
              >
                {t('Clear history', 'Xoá lịch sử')}
              </button>
            )}
          </div>
        </div>

        <div className="conn-history-filters">
          <div className="filters" role="group" aria-label={t('Filter by leader tool', 'Lọc theo công cụ leader')}>
            {TOOL_FILTERS.map((item) => (
              <button
                key={item.id}
                type="button"
                className="chip"
                aria-pressed={toolFilter === item.id}
                onClick={() => {
                  setToolFilter(item.id);
                  setShowAllHistory(false);
                }}
              >
                {t(item.en, item.vi)}
              </button>
            ))}
          </div>
          {selectedDay !== null && (
            <button
              type="button"
              className="chip active conn-day-badge"
              aria-label={t('Clear day filter', 'Bỏ lọc ngày')}
              onClick={() => setSelectedDay(null)}
            >
              <span>{t(`Day ${formatDayShort(selectedDay)}`, `Ngày ${formatDayShort(selectedDay)}`)}</span>
              <Icon name="close" size={12} />
            </button>
          )}
        </div>

        <div className="tscroll">
          <table
            className="table conn-table"
            aria-label={t('Leader connection history', 'Lịch sử leader kết nối')}
          >
            <thead>
              <tr>
                <th>{t('Time', 'Thời gian')}</th>
                <th>{t('Leader', 'Leader')}</th>
                <th className="num">PID</th>
                <th className="num">{t('Requests', 'Lệnh')}</th>
                <th>{t('Project & Directory', 'Dự án & Thư mục')}</th>
                <th>{t('Status', 'Trạng thái')}</th>
              </tr>
            </thead>
            <tbody>
              {visibleHistory.length === 0 ? (
                <tr>
                  <td colSpan={6} className="conn-table-empty">
                    {history.length === 0
                      ? t('No leader connection history yet.', 'Chưa có lịch sử kết nối leader nào.')
                      : t('No sessions match the active filters.', 'Không có phiên nào khớp bộ lọc hiện tại.')}
                  </td>
                </tr>
              ) : (
                visibleHistory.map((entry) => {
                  const live = isEntryLive(entry);
                  return (
                    <tr key={entry.id}>
                      <td
                        className="mono conn-time-cell"
                        title={`${clock(entry.connectedAt)} → ${clock(entry.lastSeenAt)}`}
                      >
                        {formatHistorySpan(entry.connectedAt, entry.lastSeenAt)}
                      </td>
                      <td>
                        <div className="conn-leader-cell">
                          <ClientLogo
                            toolId={entry.toolId}
                            small
                            fallback={<span className="tool-logo-sm"><Icon name="terminal" size={14} /></span>}
                          />
                          <span>{entry.toolName}</span>
                        </div>
                      </td>
                      <td className="num mono">{entry.pid ?? '—'}</td>
                      <td className="num mono">{entry.requestCount}</td>
                      <td>
                        <div className="conn-proj-cell">
                          <div className="conn-proj-top">
                            {entry.projectName && (
                              <span className="conn-project-pill mono">{entry.projectName}</span>
                            )}
                            <code className="conn-cmd-pill mono" title={entry.lastCommand}>
                              {entry.lastCommand}
                            </code>
                          </div>
                          {entry.cwd && (
                            <code className="conn-history-cwd mono" title={entry.cwd}>
                              {entry.cwd}
                            </code>
                          )}
                        </div>
                      </td>
                      <td>
                        {live ? (
                          <span className="badge ok">{t('Live', 'Đang mở')}</span>
                        ) : (
                          <span className="badge plain">{t('Previous', 'Trước đó')}</span>
                        )}
                      </td>
                    </tr>
                  );
                })
              )}
            </tbody>
          </table>
        </div>

        {filteredHistory.length > INITIAL_HISTORY_LIMIT && (
          <div className="conn-expand-row">
            <button
              type="button"
              className="btn sm"
              onClick={() => setShowAllHistory((prev) => !prev)}
            >
              {showAllHistory
                ? t('Collapse', 'Thu gọn')
                : t(`Show all (${filteredHistory.length})`, `Xem tất cả (${filteredHistory.length})`)}
            </button>
          </div>
        )}
      </section>
    </div>
  );
}
