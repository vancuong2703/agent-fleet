import type { DashboardAgent, DashboardCheck, DashboardTool } from '../../../shared/dashboard.js';
import type { Plan } from '../../../shared/types.js';
import type { CliWorkspace } from '../cli-workspace.js';
import { Bar } from './Common.js';
import { EvalPage } from './Eval.js';
import { useLanguage } from './language.js';
import { creditWindow, known, quotaRows } from './model.js';

export function ComparisonGauges({ tool }: { tool: DashboardTool }) {
  const { t, language } = useLanguage(); const check = tool.lastCheck;
  const rows = quotaRows(check); const credit = creditWindow(check) ?? rows.filter(row => row.unit === 'credits' && known(row.remainingPct)).sort((a, b) => a.remainingPct! - b.remainingPct!)[0];
  const windowLabels: Record<string, string> = { '5h': t('5 hours', '5 giờ'), week: t('Week', 'Tuần'), day: t('Day', 'Ngày'), month: t('Month', 'Tháng') };
  if (tool.agent === 'qodercli') return <div className="gbars"><Bar pct={credit?.remainingPct} label={credit && rows.filter(row => row.unit === 'credits').length > 1 ? credit.group : t('Credits left', 'Credit còn lại')} number={known(credit?.limit) && known(credit?.used) ? `${(credit.limit - credit.used).toLocaleString(language)} / ${credit.limit.toLocaleString(language)}` : known(check?.credits.remaining) ? check.credits.remaining.toLocaleString(language) : null} reset={credit?.resetAt} /></div>;
  if (tool.agent === 'opencode' && rows.some(row => row.unit === 'tokens' && known(row.limit) && row.limit > 0 && known(row.used))) {
    const row = rows.find(row => row.unit === 'tokens' && known(row.limit) && row.limit > 0 && known(row.used))!;
    return <div className="gbars"><Bar used pct={row.used! / row.limit! * 100} label={t('Tokens used', 'Token đã dùng')} number={`${(row.used! / 1e6).toFixed(2)}M / ${+(row.limit! / 1e6).toFixed(2)}M`} reset={row.resetAt} /></div>;
  }
  if (tool.agent === 'opencode' && !rows.length) {
    const pool = check?.keyPools?.[0];
    return <div className="gbars"><Bar pct={pool?.remainingPct} label={t('Key pool left', 'Key pool còn lại')} number={pool && known(pool.remainingPct) ? `${pool.ok} / ${pool.total} ${t('keys available', 'key còn hạn mức')}` : null} reset={pool?.resetAt} /></div>;
  }
  const firstGroup = rows[0]?.group;
  const selected = tool.agent === 'agy' ? rows.filter(row => row.group === firstGroup).slice(0, 2) : rows.slice(0, 2);
  return <div className="gbars">{selected.length ? selected.map(row => <Bar key={`${row.group}/${row.window}`} pct={row.remainingPct} label={windowLabels[row.window] ?? row.window} reset={row.resetAt} />) : <Bar pct={null} label={t('Quota left', 'Hạn mức còn lại')} />}</div>;
}

export function CreditText({ check }: { check?: DashboardCheck | null }) {
  const { t, language } = useLanguage(); const credit = creditWindow(check);
  if (known(credit?.used) && known(credit?.limit)) return <>{credit.used.toLocaleString(language)} / {credit.limit.toLocaleString(language)} {t('credits used', 'credit đã dùng')}</>;
  if (known(check?.credits.remaining)) return <>{check.credits.remaining.toLocaleString(language)} {t('credits left', 'credit còn lại')}</>;
  if (check?.plan && (check.plan.tier === 'plus' || check.plan.tier === 'pro')) return <>{t('included in', 'đã gồm trong')} {check.plan.name}</>;
  return <>{check?.keyPools?.[0]?.limitLabel ?? '—'}</>;
}

/**
 * The "Evaluate" screen (view id `compare` is kept for deep-links). `cli`,
 * `plans` and `onDetails` stay in the signature so the workspace call site and
 * deep-links keep working; the ranking is built from `/api/eval`.
 */
export function Compare({ onSelectTask }: { cli?: CliWorkspace; plans?: Plan[]; onDetails?: (agent: DashboardAgent) => void; onSelectTask?: (taskId: string) => void }) {
  return <EvalPage onSelectTask={onSelectTask} />;
}
