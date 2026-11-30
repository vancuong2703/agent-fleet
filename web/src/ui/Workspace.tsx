import { Menu } from 'lucide-react';
import { lazy, Suspense, useEffect, useRef, useState } from 'react';
import type { DashboardAgent } from '../../../shared/dashboard.js';
import { DEFAULT_APP_SETTINGS } from '../../../shared/settings.js';
import { api } from '../api.js';
import { useCliWorkspace } from '../cli-workspace.js';
import { CommandPalette } from '../components/CommandPalette.js';
import { Icon, type IconName } from '../components/Icon.js';
const TaskComposer = lazy(() => import('../components/TaskComposer.js').then(module => ({ default: module.TaskComposer })));
import { useFleet } from '../store.js';
import { useObservability, formatBytes } from '../observability.js';
import { useTheme } from '../theme.js';
import { AppearanceMenu } from './AppearanceMenu.js';
import { type PaletteAction } from '../palette.js';
const Compare = lazy(() => import('./Compare.js').then(module => ({ default: module.Compare })));
const Connections = lazy(() => import('./Connections.js').then(module => ({ default: module.Connections })));
const AgentsPage = lazy(() => import('./AgentsPage.js').then(module => ({ default: module.AgentsPage })));
import { Dashboard } from './Dashboard.js';
const Guide = lazy(() => import('./Guide.js').then(module => ({ default: module.Guide })));
const Jobs = lazy(() => import('./Jobs.js').then(module => ({ default: module.Jobs })));
import { MemoryBreakdown, memoryTooltip } from './MemoryReadout.js';
const Resources = lazy(() => import('./Resources.js').then(module => ({ default: module.Resources })));
const Terminal = lazy(() => import('./Terminal.js').then(module => ({ default: module.Terminal })));
const ToolDetail = lazy(() => import('./ToolDetail.js').then(module => ({ default: module.ToolDetail })));
import { Meter, Notice } from './Common.js';
import { LanguageProvider, useLanguage } from './language.js';
import { known } from './model.js';

type View = 'dashboard' | 'agents' | 'terminal' | 'tasks' | 'compare' | 'usage' | 'guide' | 'tool' | 'connections';
const NAV: Array<{ id: Exclude<View, 'tool'>; en: string; vi: string; icon: IconName }> = [
  { id: 'dashboard', en: 'Dashboard', vi: 'Bảng điều khiển', icon: 'dashboard' },
  { id: 'agents', en: 'Agent CLI', vi: 'Agent CLI', icon: 'terminal' },
  { id: 'terminal', en: 'Terminal', vi: 'Terminal', icon: 'terminal' },
  { id: 'tasks', en: 'Jobs', vi: 'Công việc', icon: 'tasks' },
  { id: 'compare', en: 'Evaluate', vi: 'Đánh giá', icon: 'compare' },
  { id: 'usage', en: 'Resources & usage', vi: 'Tài nguyên', icon: 'activity' },
  { id: 'connections', en: 'Connected tools', vi: 'Công cụ kết nối', icon: 'terminal' },
];
export function Workspace() { return <LanguageProvider><WorkspaceBody /></LanguageProvider>; }
function WorkspaceBody() {
  const fleet = useFleet(); const { state, connected } = fleet;
  const [showReconnectNotice, setShowReconnectNotice] = useState(false);
  useEffect(() => {
    if (connected) { setShowReconnectNotice(false); return; }
    const timer = window.setTimeout(() => setShowReconnectNotice(true), 500);
    return () => window.clearTimeout(timer);
  }, [connected]);
  const { language, setLanguage, t } = useLanguage(); const { theme, setTheme } = useTheme();
  const [view, setView] = useState<View>('dashboard'); const [detailAgent, setDetailAgent] = useState<DashboardAgent>('codex'); const [selectedId, setSelectedId] = useState<string | null>(null);
  const [composer, setComposer] = useState(false); const [palette, setPalette] = useState(false); const [drawer, setDrawer] = useState(false); const [hardware, setHardware] = useState(true);
  const [checkOnStartup, setCheckOnStartup] = useState<boolean>(DEFAULT_APP_SETTINGS.checkOnStartup);
  const [startupSettingError, setStartupSettingError] = useState<string | null>(null);
  const navToggle = useRef<HTMLButtonElement>(null);
  const cli = useCliWorkspace(() => setView('terminal'), fleet.dashboardRevision);
  const needsFullObservability = view === 'usage' || view === 'tasks';
  const observations = useObservability(undefined, {
    lite: !needsFullObservability,
    paused: !hardware && view !== 'dashboard' && !needsFullObservability,
  });
  useEffect(() => {
    let cancelled = false;
    void api.settings()
      .then((settings) => {
        if (!cancelled) {
          setCheckOnStartup(settings.checkOnStartup);
          setStartupSettingError(null);
        }
      })
      .catch(() => { /* keep default in mock/offline tests */ });
    return () => { cancelled = true; };
  }, []);
  const toggleCheckOnStartup = () => {
    const previous = checkOnStartup;
    const next = !previous;
    setCheckOnStartup(next);
    setStartupSettingError(null);
    void api.updateSettings({ checkOnStartup: next })
      .then((updated) => {
        setCheckOnStartup(updated.checkOnStartup);
      })
      .catch((cause) => {
        setCheckOnStartup(previous);
        setStartupSettingError(cause instanceof Error ? cause.message : String(cause));
      });
  };
  const go = (next: View) => { setView(next); setDrawer(false); };
  const selectTask = (id: string) => { setSelectedId(id); go('tasks'); };
  const details = (agent: DashboardAgent) => { setDetailAgent(agent); go('tool'); };
  useEffect(() => {
    // Capture phase on purpose: xterm listens for keydown on its hidden
    // textarea, so a bubbling document handler loses the race and the CLI
    // receives the ^K byte. Capturing here and stopping propagation keeps
    // Ctrl+K a palette shortcut everywhere, including inside a focused
    // terminal, and leaves Escape to close the drawer.
    const key = (event: KeyboardEvent) => {
      if ((event.ctrlKey || event.metaKey) && !event.altKey && event.key.toLowerCase() === 'k') { event.preventDefault(); event.stopPropagation(); setPalette(true); return; }
      if (event.key === 'Escape') { if (drawer) { setDrawer(false); navToggle.current?.focus(); } }
    };
    document.addEventListener('keydown', key, true); return () => document.removeEventListener('keydown', key, true);
  }, [drawer]);
  useEffect(() => {
    const timers = new WeakMap<Element, number>();
    const onScroll = (event: Event) => {
      const target = event.target === document ? document.documentElement : event.target;
      if (!(target instanceof Element)) return;
      target.setAttribute('data-scrolling', 'true');
      const prev = timers.get(target);
      if (prev) window.clearTimeout(prev);
      timers.set(target, window.setTimeout(() => {
        target.removeAttribute('data-scrolling');
        timers.delete(target);
      }, 800));
    };
    document.addEventListener('scroll', onScroll, { capture: true, passive: true });
    return () => document.removeEventListener('scroll', onScroll, { capture: true });
  }, []);
  const paletteAction = (action: PaletteAction) => { if (action.type === 'view') go(action.view); else if (action.type === 'task') selectTask(action.taskId); else if (action.type === 'create') setComposer(true); else if (action.type === 'theme') setTheme(action.theme); else if (action.type === 'agent') void cli.launch(action.agent); };
  const resource = observations.snapshot?.resource; const totalMemory = observations.snapshot?.system.totalMemoryBytes;
  const current = NAV.find(item => item.id === view); const crumb = view === 'guide' ? t('Leader guide', 'Hướng dẫn leader') : view === 'tool' ? t('Tool details', 'Chi tiết công cụ') : current ? t(current.en, current.vi) : '';
  const isDark = theme === 'dark' || (theme === 'system' && typeof document !== 'undefined' && document.documentElement.dataset.theme === 'dark');
  return <div className={`app${drawer ? ' drawer-open' : ''}`}>
    <aside id="workspace-sidebar" className="side workspace-sidebar" aria-label={t('Navigation', 'Điều hướng')}>
      <div className="brand"><span className="mk">AF</span><span className="brand-copy"><b>Agent Fleet</b></span></div>
      <nav className="nav" aria-label={t('Main navigation', 'Điều hướng chính')}>{NAV.map(item => <button type="button" key={item.id} aria-label={t(item.en, item.vi)} aria-current={view === item.id || view === 'tool' && item.id === 'agents' ? 'page' : undefined} onClick={() => go(item.id)}><Icon name={item.icon} size={15} /><span>{t(item.en, item.vi)}</span></button>)}</nav>
      <div className="sidebar-extras"><button type="button" className={`sidebar-guide${view === 'guide' ? ' active' : ''}`} aria-label={t('Leader guide', 'Hướng dẫn leader')} aria-current={view === 'guide' ? 'page' : undefined} onClick={() => go('guide')}><Icon name="file" size={15} />{t('Leader guide', 'Hướng dẫn leader')}</button></div>
      <section className="side-res" id="resStrip" hidden={!hardware} aria-label={t('Hardware measurements', 'Số đo phần cứng')}><span className="rlabel">{t('Hardware', 'Phần cứng')}</span><div className="r"><div className="r-top"><span className="rname">CPU</span><b>{known(resource?.cpuPercent) ? resource.cpuPercent.toFixed(1) : '—'}</b><span className="unit">%</span></div><Meter pct={resource?.cpuPercent} /></div><div className="r" title={memoryTooltip(resource, language)}><div className="r-top"><span className="rname">RAM</span><b>{resource ? formatBytes(resource.privateMemoryBytes ?? resource.memoryBytes) : '—'}</b><span className="unit">{known(totalMemory) ? `/ ${formatBytes(totalMemory)}` : ''}</span></div><Meter pct={resource && totalMemory ? (resource.privateMemoryBytes ?? resource.memoryBytes) / totalMemory * 100 : null} /><MemoryBreakdown resource={resource} /></div><div className="r"><div className="r-top"><span className="rname">GPU</span><b>{known(resource?.gpu?.utilizationPercent) ? resource.gpu.utilizationPercent.toFixed(1) : '—'}</b><span className="unit">%{resource?.gpu?.scope === 'system' ? t(' system', ' hệ thống') : ''}</span></div><Meter pct={resource?.gpu?.utilizationPercent} /></div></section>
      <div className="foot side-foot"><span>DESKTOP · v{__APP_VERSION__}</span><span className={`connection${connected ? ' on' : ''}`} title={connected ? 'Đã kết nối' : 'Mất kết nối'}><i className={`dot${connected ? '' : ' warn'}`} aria-label={connected ? t('Connected', 'Đã kết nối') : t('Reconnecting', 'Đang kết nối lại')} /></span></div>
    </aside>
    {drawer && <button className="drawer-scrim" aria-label={t('Close navigation', 'Đóng điều hướng')} onClick={() => { setDrawer(false); navToggle.current?.focus(); }} />}
    <main className="main workspace-shell"><header className="topbar"><button ref={navToggle} className="tbtn nav-toggle" aria-label={t('Open navigation', 'Mở điều hướng')} aria-expanded={drawer} aria-controls="workspace-sidebar" onClick={() => setDrawer(value => !value)}><Menu size={16} /></button><span className="crumb">{crumb}</span><span className="spacer" /><AppearanceMenu isDark={isDark} language={language} onLanguageChange={setLanguage} theme={theme} onThemeChange={setTheme} hardware={hardware} onHardwareToggle={() => setHardware(value => !value)} checkOnStartup={checkOnStartup} onCheckOnStartupToggle={toggleCheckOnStartup} startupSettingError={startupSettingError} /></header>
      {showReconnectNotice && <Notice message={t('Reconnecting to the local server. Your workspace will resync automatically.', 'Đang kết nối lại server cục bộ. Không gian làm việc sẽ tự đồng bộ.')} />}
      <div className="view-stack">
        <section className="view-panel dashboard-host" hidden={view !== 'dashboard'}>
          <Dashboard visible={view === 'dashboard'} cli={cli} plans={state.plans} tasks={state.tasks} runsByTask={state.runsByTask} runsLoadState={state.runsLoadState} onRetryRuns={() => void fleet.retryRuns()} onDetails={details} onTask={selectTask} onOpenJobs={() => go('tasks')} snapshot={observations.snapshot} />
        </section>
        <section className="view-panel agents-host" hidden={view !== 'agents'}>
          <Suspense fallback={<p role="status">{t('Loading…', 'Đang tải…')}</p>}>
            {view === 'agents' && <AgentsPage visible={view === 'agents'} cli={cli} tasks={state.tasks} onDetails={details} onTask={selectTask} />}
          </Suspense>
        </section>
        <section className="view-panel terminal-workspace-host" hidden={view !== 'terminal'}>
          <Suspense fallback={<p role="status">{t('Loading…', 'Đang tải…')}</p>}>
            {(view === 'terminal' || (cli.snapshot?.terminalSessions?.length ?? 0) > 0) && <Terminal cli={cli} plans={state.plans} />}
          </Suspense>
        </section>
        <Suspense fallback={<p role="status">{t("Loading…", "Đang tải…")}</p>}>
          {view === 'compare' && <Compare cli={cli} plans={state.plans} onDetails={details} onSelectTask={selectTask} />}
          {view === 'tasks' && <Jobs state={state} selectedId={selectedId} onSelect={setSelectedId} onCreate={() => setComposer(true)} loaded={fleet.tasksLoaded} error={fleet.error} errorCode={fleet.errorCode} runErrors={fleet.runErrors} retryRuns={fleet.retryRuns} reload={fleet.reload} loadEvents={fleet.loadEvents} logState={fleet.logState} snapshot={observations.snapshot} />}
          {view === 'usage' && <Resources cli={cli} state={state} snapshot={observations.snapshot} error={observations.error} onRefresh={observations.reload} />}
          {view === 'guide' && <Guide />}{view === 'connections' && <Connections />}{view === 'tool' && <ToolDetail agent={detailAgent} cli={cli} onBack={() => go('agents')} />}
        </Suspense>
      </div>
    </main>
    <Suspense fallback={null}>{composer && <TaskComposer plans={state.plans} initialPlanId={state.tasks.find(task => task.id === selectedId)?.planId} onClose={() => setComposer(false)} onCreated={task => { setComposer(false); selectTask(task.id); }} />}</Suspense>
    <CommandPalette open={palette} tasks={state.tasks} onClose={() => setPalette(false)} onAction={paletteAction} />
  </div>;
}
