import type { AgyAccountInfo } from '../../../shared/agy-accounts.js';
import type { DashboardAgent, DashboardCheck } from '../../../shared/dashboard.js';
import type { QuotaWindowEstimate } from '../../../shared/model-data.js';
import type { FleetAgentStatus } from '../../../shared/status.js';
import type { CliWorkspace } from '../cli-workspace.js';
import { copyText } from '../desktop.js';
import { Icon } from '../components/Icon.js';
import { CheckTime, Logo, Notice, Tier } from './Common.js';
import { ToolQuota } from './Dashboard.js';
import { ModelManager, formatCompactTokens, formatRateConversion } from './ModelManager.js';
import { useLanguage, type Language } from './language.js';
import { agentNames, formatGroupName, known, toolHealth } from './model.js';

function isLocalPlanSource(source: string): boolean {
  const lower = source.toLowerCase();
  return lower === 'local' || lower === 'config' || lower === 'cache' || lower.includes('local') || lower.includes('config');
}

function windowDisplayLabel(window: QuotaWindowEstimate, multipleGroups: boolean, t: (en: string, vi: string) => string): string {
  const unit = window.window === '5h' ? t('5h', '5 giờ') : t('Week', 'Tuần');
  return multipleGroups && window.group ? `${formatGroupName(window.group)} · ${unit}` : unit;
}

function QuotaWindowConversionList({
  windows,
  language,
  t,
}: {
  windows: readonly QuotaWindowEstimate[];
  language: Language;
  t: (en: string, vi: string) => string;
}) {
  const multipleGroups = new Set(windows.map((w) => w.group)).size > 1;
  return (
    <div className="tool-quota-windows">
      <h5 className="tool-quota-windows-title">{t('Quota to token conversion', 'Quy đổi hạn mức sang token')}</h5>
      <div className="tool-window-list">
        {windows.map((w, idx) => {
          const conv = w.tokensPerPct !== null && w.rateSource !== null
            ? formatRateConversion({ tokensPerPct: w.tokensPerPct, source: w.rateSource }, language)
            : null;
          return (
            <div className="tool-window-row" key={`${w.group}-${w.window}-${idx}`}>
              <span className="tool-window-head">
                <span className="tool-window-name">{windowDisplayLabel(w, multipleGroups, t)}</span>
                <span className="tool-window-pct">{w.remainingPct !== null ? `${Math.round(w.remainingPct)}%` : '—'}</span>
              </span>
              {conv ? (
                <span className="tool-window-conv">
                  <span>{conv.rateText}</span>
                  <span className={`model-conv-tag is-${conv.source}`}>{conv.badgeText}</span>
                  {w.estimatedRemainingTokens !== null && (
                    <span className="tool-window-est">
                      ≈ {formatCompactTokens(w.estimatedRemainingTokens)} {t('tok left', 'tok còn lại')}
                    </span>
                  )}
                </span>
              ) : (
                <span className="tool-window-missing">
                  {t('Need ≥ 1 run with % drop to convert', 'Chưa đủ mẫu quy đổi (cần ≥ 1 lần chạy giảm %)')}
                </span>
              )}
            </div>
          );
        })}
      </div>
    </div>
  );
}

function PlanMeta({
  planSource,
  agentStatus,
  currentModelLabel,
  details,
  t,
}: {
  planSource: string | null;
  agentStatus: FleetAgentStatus | undefined;
  currentModelLabel: string | null;
  details: readonly { label: string; value: string }[];
  t: (en: string, vi: string) => string;
}) {
  const defaultModel = agentStatus?.defaultModel ?? null;
  if (!planSource && !defaultModel && !currentModelLabel && details.length === 0) return null;
  const local = planSource ? isLocalPlanSource(planSource) : false;
  return (
    <div className="tool-plan-meta">
      {planSource && (
        <div className="tool-plan-source">
          <span className="small muted">{t('Plan source', 'Nguồn gói')}:</span>
          <span className={`tool-source-badge${local ? '' : ' is-server'}`} title={planSource}>
            {local ? t('local', 'cục bộ') : t('server-verified', 'xác thực từ server')}
          </span>
        </div>
      )}
      {(defaultModel || currentModelLabel) && (
        <div className="tool-plan-models">
          {defaultModel && (
            <span>{t('Default model', 'Model mặc định')}: <code>{defaultModel}</code></span>
          )}
          {currentModelLabel && (
            <span>{t('Selected model', 'Model đang chọn')}: <code>{currentModelLabel}</code></span>
          )}
        </div>
      )}
      {details.length > 0 && (
        <dl className="tool-plan-details">
          {details.map((item, idx) => (
            <div key={`${item.label}-${idx}`} style={{ display: 'contents' }}>
              <dt>{item.label}</dt>
              <dd>{item.value}</dd>
            </div>
          ))}
        </dl>
      )}
    </div>
  );
}

function accountStatusBadge(acc: AgyAccountInfo): { status: string; tone: string } {
  const status = acc.lastCheck?.status ?? (acc.installed ? 'unknown' : 'unavailable');
  const tone = status === 'ready'
    ? 'ok'
    : status === 'needs-login'
      ? 'warn'
      : status === 'unavailable' || status === 'error'
        ? 'bad'
        : '';
  return { status, tone };
}

function summarizeAccountQuotas(check: DashboardCheck | null, t: (en: string, vi: string) => string): string[] {
  const windows = check?.quotaWindows ?? [];
  const parts: string[] = [];
  const fiveH = windows.filter((w) => w.window === '5h' && w.remainingPct !== null);
  const week = windows.filter((w) => w.window === 'week' && w.remainingPct !== null);
  if (fiveH.length > 0) {
    const min5h = Math.min(...fiveH.map((w) => Math.round(w.remainingPct!)));
    parts.push(`5h: ${min5h}%`);
  }
  if (week.length > 0) {
    const minWeek = Math.min(...week.map((w) => Math.round(w.remainingPct!)));
    parts.push(`${t('Week', 'Tuần')}: ${minWeek}%`);
  }
  if (parts.length === 0) {
    for (const w of windows.slice(0, 2)) {
      if (w.remainingPct !== null) {
        parts.push(`${w.group ? `${formatGroupName(w.group)} ` : ''}${w.window}: ${Math.round(w.remainingPct)}%`);
      }
    }
  }
  if (parts.length === 0 && known(check?.quota.remaining)) {
    parts.push(`${Math.round(check.quota.remaining)}%`);
  }
  return parts;
}

function AgyAccountsPanel({
  accounts,
  cli,
  t,
}: {
  accounts: readonly AgyAccountInfo[];
  cli: CliWorkspace;
  t: (en: string, vi: string) => string;
}) {
  return (
    <section className="panel agy-accounts-panel">
      <div className="agy-accounts-head">
        <h4>{t('AGY Accounts', 'Tài khoản AGY')}</h4>
        <div className="agy-accounts-toolbar">
          <button
            type="button"
            className="btn sm"
            disabled={Boolean(cli.checkingAccount)}
            onClick={() => void cli.refreshAgyAccounts()}
          >
            {t('Refresh list', 'Làm mới danh sách')}
          </button>
          <button
            type="button"
            className="btn sm"
            onClick={() => void cli.openAgyManager()}
          >
            {t('Open AGY Account Manager', 'Mở AGY Account Manager')}
          </button>
        </div>
      </div>
      <div className="agy-accounts-list">
        {accounts.map((acc) => {
          const badge = accountStatusBadge(acc);
          const planName = acc.lastCheck?.plan?.name ?? null;
          const quotaSummary = summarizeAccountQuotas(acc.lastCheck, t);
          return (
            <div className="agy-account-row" key={acc.id} data-account={acc.id}>
              <div className="agy-account-info">
                <div className="agy-account-top">
                  <code className="agy-account-id">{acc.id}</code>
                  <span className="agy-account-label">{acc.label}</span>
                  <Tier check={acc.lastCheck} tier={acc.planTier} />
                  <span className={`badge ${badge.tone}`}>{badge.status}</span>
                </div>
                {(planName || quotaSummary.length > 0) && (
                  <div className="agy-account-meta">
                    {planName && <span>{planName}</span>}
                    {quotaSummary.map((item, idx) => (
                      <span key={idx}>{item}</span>
                    ))}
                  </div>
                )}
              </div>
              <div className="agy-account-actions">
                <button
                  type="button"
                  className="btn sm"
                  disabled={Boolean(cli.checkingAccount) || Boolean(cli.checking)}
                  onClick={() => void cli.checkAgyAccount(acc.id)}
                >
                  {cli.checkingAccount === acc.id ? t('Checking…', 'Đang kiểm tra…') : t('Check', 'Kiểm tra')}
                </button>
                <button
                  type="button"
                  className="btn sm"
                  disabled={!acc.installed || Boolean(cli.launching)}
                  onClick={() => void cli.launch('agy', acc.id)}
                >
                  {t('Open Terminal', 'Mở Terminal')}
                </button>
              </div>
            </div>
          );
        })}
      </div>
    </section>
  );
}

export function ToolDetail({ agent, cli, onBack }: { agent: DashboardAgent; cli: CliWorkspace; onBack: () => void }) {
  const { t, language } = useLanguage();
  const tool = cli.snapshot?.tools.find(tool => tool.agent === agent);
  const check = tool?.lastCheck;
  const agentStatus = cli.status?.agents.find((entry) => entry.agent === agent);
  if (!tool) return <div className="wrap"><Notice message={t('Loading tool…', 'Đang tải công cụ…')} /></div>;
  const planSource = check?.plan?.source ?? agentStatus?.plan?.source ?? null;
  const currentModel = check?.currentModel ?? agentStatus?.currentModel ?? null;
  const currentModelLabel = currentModel ? `${currentModel.id}${currentModel.effort ? ` (${currentModel.effort})` : ''}` : null;
  const details = check?.details?.length ? check.details : (agentStatus?.details ?? []);
  const showWindowConversion = (agent === 'codex' || agent === 'agy') && Boolean(agentStatus?.windows.length);
  const fallbackPrimary: AgyAccountInfo[] = [{
    id: 'agy',
    label: check?.account.label ?? agentStatus?.account.label ?? 'AGY (Primary)',
    windowsUser: null,
    binPath: tool.configuredBin,
    isPrimary: true,
    userCreated: false,
    installed: tool.installed,
    enabled: true,
    lastCheck: check ?? null,
  }];
  const agyAccountsList = cli.agyAccounts.length ? cli.agyAccounts : fallbackPrimary;

  return (
    <div className="wrap tool-page" data-page="tool">
      <div className="head">
        <div className="tool-title">
          <Logo agent={agent} />
          <div>
            <h1 className="title sm">{agentNames[agent]}</h1>
            <span className="stamp">{check?.version ?? '—'}</span>
          </div>
        </div>
        <div className="actions">
          <button className="btn ghost" onClick={onBack}>← {t('Agent CLI', 'Agent CLI')}</button>
          <button
            className={`check-all${cli.checking === agent ? ' is-checking' : ''}`}
            aria-busy={cli.checking === agent || undefined}
            disabled={Boolean(cli.checking)}
            onClick={() => void cli.check(agent)}
          >
            <svg className="check-pill-beam" aria-hidden="true"><rect pathLength={100} /></svg>
            <span className={cli.checking === agent ? 'spin' : ''}><Icon name="refresh" size={16} /></span>
            {t('Re-check', 'Kiểm tra lại')}
          </button>
        </div>
      </div>
      {cli.message && <Notice message={cli.message} error={cli.messageKind === 'error'} />}
      <div className="grid2">
        <div className="stack">
          {agent === 'agy' && <AgyAccountsPanel accounts={agyAccountsList} cli={cli} t={t} />}
          <section className="panel">
            <h4>{t('Quota by window / model', 'Hạn mức theo cửa sổ / model')}</h4>
            <ToolQuota tool={tool} expanded />
            {showWindowConversion && agentStatus && (
              <QuotaWindowConversionList windows={agentStatus.windows} language={language} t={t} />
            )}
          </section>
          <section className="panel">
            <h4>{t('Models & multipliers', 'Model & hệ số')}</h4>
            <ModelManager agent={agent} tool={tool} />
          </section>
          <section className="panel">
            <h4>{t('Latest check details', 'Chi tiết kiểm tra gần nhất')}</h4>
            {check?.probes.map((probe, index) => (
              <details className="probe" key={index}>
                <summary><span className={`badge ${probe.ok ? 'ok' : 'warn'}`}>{probe.ok ? 'OK' : 'ERROR'}</span><code>{probe.command}</code></summary>
                <p className="small muted">{probe.summary}</p>
                <pre>{probe.output ?? t('No raw output', 'Không có output thô')}</pre>
              </details>
            ))}
            {!check && <p className="muted small">{t('Run a check to read this CLI.', 'Nhấn Kiểm tra để đọc CLI.')}</p>}
          </section>
        </div>
        <div className="stack">
          <section className="panel">
            <h4>{t('Plan & account', 'Gói & tài khoản')}</h4>
            <div className="kpi"><b>{check?.plan?.name ?? agentStatus?.plan?.name ?? '—'}</b><Tier check={check} /></div>
            <p className="small muted">{check?.account.label ?? agentStatus?.account.label ?? t('Account not reported', 'Chưa đọc được tài khoản')}</p>
            {known(check?.credits.remaining) && <p>{check.credits.remaining.toLocaleString()} credit</p>}
            {check?.credits.reason && <p className="small muted">{check.credits.reason}</p>}
            <PlanMeta planSource={planSource} agentStatus={agentStatus} currentModelLabel={currentModelLabel} details={details} t={t} />
          </section>
          <section className="panel">
            <h4>{t('Actions', 'Thao tác')}</h4>
            <div className="row action-row">
              <button className="btn primary" disabled={Boolean(cli.launching)} onClick={() => void cli.launch(agent)} aria-label={`${t('Open', 'Mở')} ${tool.title}`}>
                <Icon name="terminal" size={15} />{t('Open CLI', 'Mở CLI')}
              </button>
              {tool.configuredBin && (
                <button
                  className="btn"
                  onClick={() => void copyText(tool.configuredBin!).then(() => cli.setMessage(t('CLI path copied.', 'Đã sao chép đường dẫn CLI.'), 'success')).catch(error => cli.setMessage(String(error)))}
                >
                  <Icon name="copy" size={14} />{t('Copy CLI path', 'Sao chép đường dẫn CLI')}
                </button>
              )}
            </div>
          </section>
          <section className="panel">
            <h4>{t('Latest check', 'Lần kiểm tra gần nhất')}</h4>
            <div className="row">
              <span className={`badge ${toolHealth(tool)}`}>{check?.status ?? t('Not checked', 'Chưa kiểm tra')}</span>
              <CheckTime tool={tool} />
            </div>
            <p className="small muted">{check?.probes.length ?? 0} {t('probes', 'lệnh kiểm tra')}</p>
          </section>
          {check?.keyPools?.map(pool => (
            <section className="panel" key={pool.name}>
              <h4>{pool.name}</h4>
              <p className="small muted">{pool.limitLabel}</p>
              <div className="key-grid">
                {pool.keys.map((key, index) => (
                  <span className={`badge ${key.status === 'ok' ? 'ok' : key.status === 'low' ? 'warn' : 'bad'}`} key={index} title={known(key.pct) ? `${key.pct}%` : undefined}>
                    {key.label}
                  </span>
                ))}
              </div>
            </section>
          ))}
        </div>
      </div>
    </div>
  );
}
