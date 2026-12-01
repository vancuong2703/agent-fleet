import { spawn } from 'node:child_process';
import { readFile } from 'node:fs/promises';
import { EOL } from 'node:os';
import path from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { Command, InvalidArgumentError, Option } from 'commander';
import type { CommandPolicy, DepsMode, DiffFile, ForgetMissingEntry, GcEntry, Plan, ProbeResult, Run, StoredEvent, SyncResult, Task, TaskResult } from '../shared/types.js';
import type { AgyAccountInfo } from '../shared/agy-accounts.js';
import type { DashboardAgent } from '../shared/dashboard.js';
import type { ConversionSource, QuotaWindowEstimate } from '../shared/model-data.js';
import type { FleetAgentModelsStatus, FleetAgentStatus, FleetModelStatusRow, FleetStatusResponse } from '../shared/status.js';
import { modelDisplaySummary, parseDurationMinutes, parseNonNegativeDurationMinutes, runDiagnostic, successfulResult } from '../shared/run-diagnostics.js';
import type { MergeResult } from '../server/worktree.js';
import { dataDir, files } from '../server/paths.js';
import { ApiError, apiRequest, configuredServerUrl, connectInfo, connectionInfo, ensureServer, probeHealth, psQuote, stopServer, tokenFilePath } from './client.js';
import { registerEvalCommands } from './eval.js';

const program = new Command().name('fleet').description('Dispatch and manage local coding agents')
  .option('--json', 'Print the API JSON');
const jsonMode = () => Boolean(program.opts().json);
const output = (value: unknown, human: () => void) => {
  if (jsonMode()) console.log(JSON.stringify(value, null, 2));
  else human();
};
const taskRoute = (id: string) => `/api/tasks/${encodeURIComponent(id)}`;
registerEvalCommands(program);

function duration(value: string): number {
  const match = /^(\d+(?:\.\d+)?)(s|m|h)$/.exec(value);
  const ms = match ? Number(match[1]) * ({ s: 1000, m: 60_000, h: 3_600_000 }[match[2]!] ?? 0) : NaN;
  if (!Number.isFinite(ms) || ms < 0 || ms > 2_147_483_647) {
    throw new InvalidArgumentError('Use a duration such as 30m, 90s or 2h (at most 2147483647 ms).');
  }
  return Math.round(ms);
}

function integer(value: string): number {
  if (!/^\d+$/.test(value) || !Number.isSafeInteger(Number(value))) {
    throw new InvalidArgumentError('Expected a nonnegative integer.');
  }
  return Number(value);
}

function elapsed(ms: number): string {
  const seconds = Math.floor(ms / 1000);
  const hours = Math.floor(seconds / 3600);
  const minutes = Math.floor(seconds % 3600 / 60);
  return `${hours ? `${hours}h` : ''}${hours || minutes ? `${minutes}m` : ''}${seconds % 60}s`;
}

function compactTok(n: number | null | undefined): string {
  if (n == null || !Number.isFinite(n)) return '—';
  const abs = Math.abs(n);
  if (abs >= 1_000_000) return `${(n / 1_000_000).toFixed(1).replace(/\.0$/, '')}M`;
  if (abs >= 1_000) return `${(n / 1_000).toFixed(abs >= 10_000 ? 0 : 1).replace(/\.0$/, '')}K`;
  return String(Math.round(n));
}

function sourceLabel(s: ConversionSource | null): string {
  switch (s) {
    case 'manual': return 'nhập tay';
    case 'calibrated': return 'ổn định';
    case 'provisional': return 'tạm tính';
    default: return '—';
  }
}

function formatQuotaWindow(w: QuotaWindowEstimate): string {
  const prefix = w.group !== 'Codex' ? `${w.group} · ` : '';
  const pct = `${w.remainingPct ?? '—'}%`;
  const conversion = w.tokensPerPct !== null
    ? ` (1% ≈ ${compactTok(w.tokensPerPct)} tok · ~${compactTok(w.estimatedRemainingTokens)} tok còn lại, ${sourceLabel(w.rateSource)}${w.rateSource === 'provisional' ? ` ${w.samples}/5 mẫu` : ''})`
    : '';
  const reset = w.resetAt ? ` · reset ${w.resetAt}` : '';
  return `  ${prefix}${w.window}: ${pct}${conversion}${reset}`;
}

function formatAgentStatusLines(agent: FleetAgentStatus): string[] {
  const modelId = agent.currentModel?.id ?? agent.defaultModel;
  const lines = [
    `${agent.agent}  ${agent.status}  plan: ${agent.plan?.name || '—'}  rec: ${agent.recommendation}${modelId ? `  model: ${modelId}` : ''}`,
  ];
  if (agent.windows.length > 0) {
    for (const w of agent.windows) lines.push(formatQuotaWindow(w));
  } else if (agent.credits?.remaining != null) {
    lines.push(`  credits: ${agent.credits.remaining}`);
  }
  for (const p of agent.keyPools) {
    lines.push(`  pool ${p.name}: ${p.remainingPct ?? '—'}% (${p.ok}/${p.total} keys)`);
  }
  return lines;
}

export function formatFleetStatus(status: FleetStatusResponse): string {
  const lines: string[] = [];
  if (status.startupCheck.state === 'running') {
    const checked = status.startupCheck.checkedAgents.length
      ? status.startupCheck.checkedAgents.join(', ')
      : 'initializing';
    lines.push(`startupCheck: running (${checked})`);
  }
  for (const agent of status.agents) lines.push(...formatAgentStatusLines(agent));
  if (status.agyAccounts?.length) {
    lines.push('AGY accounts:');
    for (const acc of status.agyAccounts) {
      const modelId = acc.currentModel?.id;
      lines.push(`  ${acc.id}${acc.isPrimary ? ' (primary)' : ''}  ${acc.status}  plan: ${acc.plan?.name || '—'}  rec: ${acc.recommendation}${modelId ? `  model: ${modelId}` : ''}`);
      for (const w of acc.windows) lines.push(`  ${formatQuotaWindow(w)}`);
    }
  }
  const sessionTok = status.session.totalTokens === null ? '—' : compactTok(status.session.totalTokens);
  lines.push(`Session: ${sessionTok} tokens (${status.session.runCount} runs, ${status.session.activeRunCount} active, uptime ${elapsed(status.session.uptimeMs)})`);
  return lines.join('\n');
}

function formatWindowConversion(
  label: string,
  per1M: number | null | undefined,
  tokensPerPct: number | null,
  estimatedRemaining: number | null,
): string | null {
  const resolvedPer1M = per1M ?? (tokensPerPct && tokensPerPct > 0 ? 1_000_000 / tokensPerPct : null);
  if (resolvedPer1M == null && tokensPerPct == null) return null;
  const rate = resolvedPer1M != null ? `${Number(resolvedPer1M.toFixed(2))}%/1M` : '—';
  const est = estimatedRemaining != null ? ` (~${compactTok(estimatedRemaining)})` : '';
  return `${label}: ${rate} · 1%≈${compactTok(tokensPerPct)}${est}`;
}

function formatModelRow(m: FleetModelStatusRow): string {
  const flags: string[] = [];
  if (m.pinned) flags.push('[pinned]');
  if (m.hidden) flags.push('[hidden]');
  const parts: string[] = [`  ${m.id}${flags.length ? ` ${flags.join(' ')}` : ''}`];
  const cal5h = m.calibrated.find((c) => c.unit === 'pct5h');
  const conv5h = formatWindowConversion('5h', m.manualRates.pct5h ?? cal5h?.per1M, m.tokensPerPct5h, m.estimatedRemaining5h);
  if (conv5h) parts.push(conv5h);
  const calWeek = m.calibrated.find((c) => c.unit === 'pctWeek');
  const convWeek = formatWindowConversion('week', m.manualRates.pctWeek ?? calWeek?.per1M, m.tokensPerPctWeek, m.estimatedRemainingWeek);
  if (convWeek) parts.push(convWeek);
  const calCredit = m.calibrated.find((c) => c.unit === 'credit');
  const per1MCredit = m.manualRates.credit ?? calCredit?.per1M ?? null;
  if (per1MCredit != null) parts.push(`credit: ${Number(per1MCredit.toFixed(2))}/1M`);
  parts.push(`7d: ${compactTok(m.tokens7d)}`);
  parts.push(`session: ${compactTok(m.sessionTokens)}`);
  return parts.join('  ');
}

export function formatFleetModels(rows: FleetAgentModelsStatus[]): string {
  const lines: string[] = [];
  for (const entry of rows) {
    lines.push(`${entry.agent}  ${entry.status}  plan: ${entry.plan?.name ?? '—'}  default: ${entry.defaultModel ?? '—'}  verified: ${entry.verified ? 'yes' : 'no'}`);
    if (entry.models.length === 0) lines.push('  (chưa có model)');
    else for (const model of entry.models) lines.push(formatModelRow(model));
  }
  return lines.join('\n');
}

export function normalizeAgentAndAccount(agentInput?: string, accountInput?: string): { agent?: string; account?: string } {
  if (agentInput && /^agy[2-9]\d*$/i.test(agentInput)) {
    return { agent: 'agy', account: accountInput ?? agentInput.toLowerCase() };
  }
  return { agent: agentInput, account: accountInput };
}

function formatLocalClock(ts: number): string {
  const date = new Date(ts);
  if (Number.isNaN(date.getTime())) return String(ts);
  const pad = (n: number) => String(n).padStart(2, '0');
  return `${pad(date.getHours())}:${pad(date.getMinutes())}:${pad(date.getSeconds())}`;
}

function formatCapacityWaitLabel(task: Task): string {
  const count = task.capacityRetryCount ?? 1;
  const max = task.capacityMaxRetries ?? 3;
  const retryPart = task.capacityRetryAt ? ` · thử lại ${formatLocalClock(task.capacityRetryAt)}` : '';
  return `Chờ chỗ (${count}/${max}${retryPart})`;
}

function formatCapacityLogLine(task: Task, run: Run | null): string {
  const count = task.capacityRetryCount ?? 1;
  const max = task.capacityMaxRetries ?? 3;
  const at = task.capacityRetryAt ? `, thử lại lúc ${formatLocalClock(task.capacityRetryAt)}` : '';
  const reason = task.capacityReason?.trim() || runDiagnostic(run);
  return `Chờ chỗ (${count}/${max}${at})${reason ? ` — ${reason}` : ''}`;
}

export function taskLine(task: Task, run: Run | null): string {
  const details: string[] = [];
  if (run?.checkPassed != null) details.push(`check ${run.checkPassed ? '✓' : '✗'}`);
  if (run?.errorCategory && task.status !== 'waiting_capacity') details.push(`error ${run.errorCategory}`);
  if (run?.durationMs != null) details.push(elapsed(run.durationMs));
  const agentLabel = task.account ? `${task.agent}(${task.account})` : task.agent;
  const statusLabel = task.status === 'waiting_capacity' ? formatCapacityWaitLabel(task) : task.status;
  return `${task.id}  ${statusLabel}  ${agentLabel}  ${task.title}${details.length ? `  (${details.join(', ')})` : ''}`;
}

export function formatResult(result: TaskResult): string {
  const lines: string[] = [taskLine(result.task, result.run)];
  const { task, run } = result;
  if (run) {
    const summary = modelDisplaySummary(run);
    if (summary.mismatch) {
      lines.push(`model: ${summary.requested} (thật: ${summary.actual})`);
    } else if (summary.label) {
      lines.push(`model: ${summary.label}`);
    }
    if (run.quotaResetText) lines.push(`quota reset: ${run.quotaResetText}`);
    if (run.branchWarning) lines.push(`branch warning: ${run.branchWarning}`);
    if (run.wipCommitted) lines.push('wip: uncommitted changes preserved');
  }
  if (task.actualBranch) lines.push(`actual branch: ${task.actualBranch}`);
  if (run?.finalMessage) lines.push(run.finalMessage);
  if (task.status === 'waiting_capacity') {
    const count = task.capacityRetryCount ?? 1;
    const max = task.capacityMaxRetries ?? 3;
    const at = task.capacityRetryAt ? `, thử lại lúc ${formatLocalClock(task.capacityRetryAt)}` : '';
    lines.push(`Chờ chỗ (${count}/${max})${at}`);
    const reason = task.capacityReason?.trim() || runDiagnostic(run);
    if (reason) lines.push(`${reason}\nfleet log ${task.id}`);
  } else {
    const diagnostic = runDiagnostic(run);
    if (diagnostic) lines.push(`${diagnostic}\nfleet log ${task.id}`);
  }
  if (result.files?.length) {
    for (const file of result.files) lines.push(`${file.path}  +${file.added} -${file.removed}`);
  }
  return lines.join('\n');
}

function printFiles(files: DiffFile[]): void {
  for (const file of files) console.log(`${file.path}  +${file.added} -${file.removed}`);
}

function printResult(result: TaskResult): void {
  console.log(formatResult(result));
}

function printEvents(events: StoredEvent[]): void {
  for (const { event } of events) {
    switch (event.kind) {
      case 'message': case 'error': case 'raw': console.log(event.text); break;
      case 'command': console.log(`$ ${event.cmd}${event.output ? `\n${event.output}` : ''}`); break;
      case 'file_edit': console.log(event.path); break;
      case 'status': console.log(event.status + (event.note ? `  ${event.note}` : '')); break;
      case 'check': console.log(`check ${event.passed ? '✓' : '✗'}: ${event.cmd}\n${event.output}`); break;
      case 'tool': console.log(`${event.name}${event.detail ? `  ${event.detail}` : ''}`); break;
      case 'session': console.log(`session ${event.id}`); break;
      case 'usage': console.log(JSON.stringify(event)); break;
      case 'model': console.log(`model ${event.model}${event.provider ? ` (${event.provider})` : ''}`); break;
      case 'warning': console.log(`[warning] ${event.text}`); break;
    }
  }
}

const plan = program.command('plan').description('Manage plans');
plan.command('create <name>').requiredOption('--repo <path>').option('--base <branch>')
  .addOption(new Option('--deps <mode>', 'Dependency setup mode').choices(['link', 'copy', 'install', 'none']))
  .action(async (name: string, opts: { repo: string; base?: string; deps?: DepsMode }) => {
    const baseUrl = await ensureServer();
    const created = await apiRequest<Plan>(baseUrl, '/api/plans', {
      name, repoPath: path.win32.resolve(opts.repo), baseBranch: opts.base,
      ...(opts.deps ? { depsMode: opts.deps } : {}),
    });
    output(created, () => console.log(created.id));
  });
plan.command('list').action(async () => {
  const plans = await apiRequest<Plan[]>(await ensureServer(), '/api/plans');
  output(plans, () => { for (const p of plans) console.log(`${p.id}  ${p.name}  ${p.repoPath}  ${p.baseBranch}`); });
});

program.command('run').requiredOption('--plan <id>').requiredOption('--agent <agent>')
  .option('--account <id>', 'AGY account id (e.g. agy, agy2)')
  .requiredOption('--title <title>')
  .addOption(new Option('--brief <file>').conflicts('briefText'))
  .addOption(new Option('--brief-text <text>').conflicts('brief'))
  .option('--check <cmd>')
  .option('--model <id>', 'Model for this run')
  .option('--thinking <level>', 'Thinking level for this run (default uses CLI settings)')
  .addOption(new Option('--command-policy <policy>', 'Command approval policy for this run (AGY: check-only/auto; DSH: ask/auto)').choices(['ask', 'check-only', 'auto']))
  .option('--allow-command <command>', 'Explicit command to allow for check-only policy (repeatable)', (value: string, previous: string[] = []) => [...previous, value])
  .addOption(new Option('--deps <mode>', 'Dependency setup mode').choices(['link', 'copy', 'install', 'none']))
  .option('--timeout <duration>', 'Maximum run duration (e.g. 30m, 90s, 2h)')
  .option('--allow-read <dir>', 'Allowed read directory (repeatable)', (value: string, previous: string[] = []) => [...previous, value])
  .option('--retry-on-quota', 'Automatically retry when quota resets')
  .option('--retry-on-capacity', 'Automatically retry when AGY reports capacity (503)')
  .option('--no-retry-on-capacity', 'Disable automatic retry when AGY reports capacity (503)')
  .action(async (opts: {
    plan: string; agent: string; account?: string; title: string; brief?: string; briefText?: string; check?: string;
    model?: string; thinking?: string; commandPolicy?: CommandPolicy; allowCommand?: string[];
    deps?: DepsMode; timeout?: string; allowRead?: string[]; retryOnQuota?: boolean; retryOnCapacity?: boolean;
  }, cmd: Command) => {
    if (opts.brief === undefined && opts.briefText === undefined) throw new Error('Provide --brief <file> or --brief-text <text>');
    const brief = opts.brief === undefined ? opts.briefText! : await readFile(path.win32.resolve(opts.brief), 'utf8');
    let timeoutMin: number | undefined;
    if (opts.timeout !== undefined) {
      const parsed = parseDurationMinutes(opts.timeout);
      if (parsed === null || parsed <= 0) {
        console.error(`Invalid duration: ${opts.timeout}. Use a duration such as 30m, 90s, 2h, or minutes.`);
        process.exitCode = 1;
        return;
      }
      timeoutMin = parsed;
    }
    const normalized = normalizeAgentAndAccount(opts.agent, opts.account);
    const hasRetryOnCapacity = cmd.getOptionValueSource('retryOnCapacity') === 'cli' && typeof opts.retryOnCapacity === 'boolean';
    const task = await apiRequest<Task>(await ensureServer(), '/api/tasks', {
      planId: opts.plan, agent: normalized.agent,
      ...(normalized.account !== undefined ? { account: normalized.account } : {}),
      title: opts.title, brief, checkCmd: opts.check,
      model: opts.model, reasoningEffort: opts.thinking === 'default' ? null : opts.thinking,
      commandPolicy: opts.commandPolicy, allowedCommands: opts.allowCommand,
      ...(opts.deps ? { depsMode: opts.deps } : {}),
      ...(timeoutMin !== undefined ? { timeoutMin } : {}),
      ...(opts.allowRead ? { allowedReadDirs: opts.allowRead } : {}),
      ...(opts.retryOnQuota ? { retryOnQuota: true } : {}),
      ...(hasRetryOnCapacity ? { retryOnCapacity: opts.retryOnCapacity } : {}),
    });
    output(task, () => console.log(task.id));
  });

program.command('wait <ids...>').option('--timeout <duration>', 'Maximum wait', duration, 30 * 60_000)
  .option('--any', 'Wait for any task to finish rather than all')
  .action(async (ids: string[], opts: { timeout: number; any?: boolean }) => {
    const results = await apiRequest<TaskResult[]>(await ensureServer(), '/api/wait', {
      ids,
      timeoutMs: opts.timeout,
      ...(opts.any ? { any: true } : {}),
    });
    output(results, () => { for (const result of results) printResult(result); });
    if (results.some((result) => !successfulResult(result))) process.exitCode = 1;
  });

program.command('result <id>').action(async (id: string) => {
  const result = await apiRequest<TaskResult>(await ensureServer(), taskRoute(id));
  output(result, () => printResult(result));
});

program.command('log <id>').option('--tail <count>', 'Last events', integer, 50).option('--follow', 'Follow the latest run until it finishes')
  .action(async (id: string, opts: { tail: number; follow?: boolean }) => {
    const baseUrl = await ensureServer();
    const runsRoute = `${taskRoute(id)}/runs`;
    const [taskResult, initialRuns] = await Promise.all([
      apiRequest<TaskResult>(baseUrl, taskRoute(id)).catch(() => null),
      apiRequest<Run[]>(baseUrl, runsRoute),
    ]);
    let task = taskResult?.task ?? null;
    let run = initialRuns.at(-1);
    if (!run) {
      output([], () => {
        if (task?.status === 'waiting_capacity') console.log(formatCapacityLogLine(task, null));
      });
      return;
    }
    let runId = run.id;
    let route = `/api/runs/${encodeURIComponent(runId)}/events`;
    // tail=0 must still establish the cursor so follow never replays older events.
    const initial = await apiRequest<StoredEvent[]>(baseUrl, `${route}?tail=${Math.max(1, opts.tail)}`);
    let afterSeq = initial.at(-1)?.seq ?? 0;
    const events = opts.tail === 0 ? [] : initial.slice(-opts.tail);
    output(events, () => printEvents(events));
    const capacityKey = (t: Task | null) =>
      t?.status === 'waiting_capacity' ? `${t.status}:${t.capacityRetryCount ?? ''}:${t.capacityRetryAt ?? ''}` : '';
    let lastCapacityKey = capacityKey(task);
    if (!jsonMode() && task?.status === 'waiting_capacity') {
      console.log(formatCapacityLogLine(task, run));
    }
    while (opts.follow && (run?.status === 'queued' || run?.status === 'running' || task?.status === 'waiting_capacity')) {
      await delay(200);
      // Read status first, then drain events, including the final status event.
      const [nextTaskResult, runs] = await Promise.all([
        apiRequest<TaskResult>(baseUrl, taskRoute(id)).catch(() => null),
        apiRequest<Run[]>(baseUrl, runsRoute),
      ]);
      if (nextTaskResult) task = nextTaskResult.task;
      run = runs.find((attempt) => attempt.id === runId);
      const next = await apiRequest<StoredEvent[]>(baseUrl, `${route}?afterSeq=${afterSeq}`);
      if (next.length) {
        afterSeq = next.at(-1)!.seq;
        output(next, () => printEvents(next));
      }
      const latest = runs.at(-1);
      if (latest && latest.id !== runId) {
        runId = latest.id;
        run = latest;
        route = `/api/runs/${encodeURIComponent(runId)}/events`;
        afterSeq = 0;
        if (!jsonMode()) console.log(`--- Attempt ${latest.attempt} ---`);
        const switched = await apiRequest<StoredEvent[]>(baseUrl, `${route}?afterSeq=0`);
        if (switched.length) {
          afterSeq = switched.at(-1)!.seq;
          output(switched, () => printEvents(switched));
        }
      }
      const currentCapacityKey = capacityKey(task);
      if (!jsonMode() && task?.status === 'waiting_capacity' && currentCapacityKey !== lastCapacityKey) {
        console.log(formatCapacityLogLine(task, run ?? latest ?? null));
      }
      lastCapacityKey = currentCapacityKey;
    }
  });

program.command('diff <id>').option('--stat').action(async (id: string, opts: { stat?: boolean }) => {
  const diff = await apiRequest<{ files: DiffFile[]; patch: string }>(await ensureServer(), `${taskRoute(id)}/diff`);
  output(diff, () => { if (opts.stat) printFiles(diff.files); else process.stdout.write(diff.patch); });
});

const retryAction = async (id: string, opts: {
  agent?: string; account?: string; note: string; model?: string; thinking?: string; commandPolicy?: CommandPolicy;
  allowCommand?: string[]; session?: boolean; timeout?: string; allowRead?: string[]; retryOnQuota?: boolean; retryOnCapacity?: boolean;
}, cmd: Command) => {
  let timeoutMin: number | undefined;
  if (opts.timeout !== undefined) {
    const parsed = parseDurationMinutes(opts.timeout);
    if (parsed === null || parsed <= 0) {
      console.error(`Invalid duration: ${opts.timeout}. Use a duration such as 30m, 90s, 2h, or minutes.`);
      process.exitCode = 1;
      return;
    }
    timeoutMin = parsed;
  }
  const normalized = normalizeAgentAndAccount(opts.agent, opts.account);
  const hasRetryOnCapacity = cmd.getOptionValueSource('retryOnCapacity') === 'cli' && typeof opts.retryOnCapacity === 'boolean';
  const run = await apiRequest<Run>(await ensureServer(), `${taskRoute(id)}/retry`, {
    agent: normalized.agent,
    ...(normalized.account !== undefined ? { account: normalized.account } : {}),
    model: opts.model,
    reasoningEffort: opts.thinking === 'default' ? null : opts.thinking,
    note: opts.note,
    commandPolicy: opts.commandPolicy,
    allowedCommands: opts.allowCommand,
    ...(opts.session === false ? { resumeSession: false } : {}),
    ...(timeoutMin !== undefined ? { timeoutMin } : {}),
    ...(opts.allowRead ? { allowedReadDirs: opts.allowRead } : {}),
    ...(opts.retryOnQuota ? { retryOnQuota: true } : {}),
    ...(hasRetryOnCapacity ? { retryOnCapacity: opts.retryOnCapacity } : {}),
  });
  const agentLabel = run.account ? `${run.agent}(${run.account})` : run.agent;
  output(run, () => console.log(`${id}  ${run.status}  ${agentLabel}  attempt ${run.attempt}  ${run.id}`));
};

program.command('retry <id>').option('--agent <agent>').option('--account <id>', 'AGY account id (e.g. agy, agy2)').requiredOption('--note <text>')
  .option('--model <id>', 'Override the previous run model')
  .option('--thinking <level>', 'Override thinking level; default clears the previous override')
  .addOption(new Option('--command-policy <policy>', 'Command approval policy for this run (AGY: check-only/auto; DSH: ask/auto)').choices(['ask', 'check-only', 'auto']))
  .option('--allow-command <command>', 'Explicit command to allow (repeatable)', (value: string, previous: string[] = []) => [...previous, value])
  .option('--no-session', 'Start a fresh agent session instead of resuming the previous one')
  .option('--timeout <duration>', 'Maximum run duration (e.g. 30m, 90s, 2h)')
  .option('--allow-read <dir>', 'Allowed read directory (repeatable)', (value: string, previous: string[] = []) => [...previous, value])
  .option('--retry-on-quota', 'Automatically retry when quota resets')
  .option('--retry-on-capacity', 'Automatically retry when AGY reports capacity (503)')
  .option('--no-retry-on-capacity', 'Disable automatic retry when AGY reports capacity (503)')
  .action(retryAction);

program.command('continue <id>').description('Continue a finished task in the same session to preserve context')
  .option('--agent <agent>').option('--account <id>', 'AGY account id (e.g. agy, agy2)').requiredOption('--note <text>')
  .option('--model <id>', 'Override the previous run model')
  .option('--thinking <level>', 'Override thinking level; default clears the previous override')
  .addOption(new Option('--command-policy <policy>', 'Command approval policy for this run (AGY: check-only/auto; DSH: ask/auto)').choices(['ask', 'check-only', 'auto']))
  .option('--allow-command <command>', 'Explicit command to allow (repeatable)', (value: string, previous: string[] = []) => [...previous, value])
  .option('--no-session', 'Start a fresh agent session instead of resuming the previous one')
  .option('--timeout <duration>', 'Maximum run duration (e.g. 30m, 90s, 2h)')
  .option('--allow-read <dir>', 'Allowed read directory (repeatable)', (value: string, previous: string[] = []) => [...previous, value])
  .option('--retry-on-quota', 'Automatically retry when quota resets')
  .option('--retry-on-capacity', 'Automatically retry when AGY reports capacity (503)')
  .option('--no-retry-on-capacity', 'Disable automatic retry when AGY reports capacity (503)')
  .action(retryAction);

for (const [action, status] of [['stop', 'interrupted'], ['discard', 'discarded']] as const) {
  program.command(`${action} <id>`).action(async (id: string) => {
    const response = await apiRequest<null>(await ensureServer(), `${taskRoute(id)}/${action}`, {});
    output(response, () => console.log(`${id}  ${status}`));
  });
}

program.command('merge <id>')
  .option('--force', 'Merge even when the run has a failed check or agent error')
  .option('--allow-dirty-unrelated', 'Allow merge when uncommitted changes in repo do not overlap with task diff')
  .action(async (id: string, opts: { force?: boolean; allowDirtyUnrelated?: boolean }) => {
    const result = await apiRequest<MergeResult>(await ensureServer(), `${taskRoute(id)}/merge`, {
      ...(opts.force ? { force: true } : {}),
      ...(opts.allowDirtyUnrelated ? { allowDirtyUnrelated: true } : {}),
    });
    output(result, () => {
      if (result.ok) {
        console.log(`${id}  merged`);
      } else {
        const details: string[] = [];
        if (result.reason === 'dirty') {
          if (result.overlapping?.length) details.push(`overlapping: ${result.overlapping.join(', ')}`);
          if (result.files?.length) details.push(`files: ${result.files.join(', ')}`);
        } else if (result.files?.length) {
          details.push(result.files.join(', '));
        }
        console.log(`${id}  merge refused: ${result.reason}${details.length ? `  ${details.join('  ')}` : ''}`);
      }
    });
    if (!result.ok) process.exitCode = 1;
  });

program.command('sync')
  .description('Mark tasks whose branch has already been merged into the base branch')
  .option('--plan <id>', 'Limit to one plan')
  .option('--apply', 'Apply changes instead of dry-run')
  .action(async (opts: { plan?: string; apply?: boolean }) => {
    const rows = await apiRequest<SyncResult[]>(await ensureServer(), '/api/tasks/sync', {
      ...(opts.plan !== undefined ? { planId: opts.plan } : {}),
      ...(opts.apply ? { apply: true } : {}),
    });
    output(rows, () => {
      for (const row of rows) {
        if (row.verdict === 'error') {
          console.log(`${row.taskId}  error  skipped (${row.error ?? 'unknown error'})`);
          continue;
        }
        const label = row.marked ? 'marked' : (row.verdict === 'ancestor' || row.verdict === 'equivalent' ? 'would mark' : 'kept');
        console.log(`${row.taskId}  ${row.verdict}  ${label}`);
      }
    });
  });

program.command('gc')
  .description('Remove worktrees of finished tasks while keeping their git branches')
  .option('--plan <id>', 'Limit to one plan')
  .option('--older <duration>', 'Minimum task age before removing worktree (e.g. 2d, 12h, 0m)', '2d')
  .option('--apply', 'Remove worktrees instead of dry-run')
  .option('--forget-missing', 'Mark tasks whose worktree is already gone so Fleet stops scanning them (DB only; branches kept)')
  .action(async (opts: { plan?: string; older: string; apply?: boolean; forgetMissing?: boolean }) => {
    if (opts.forgetMissing) {
      const marked = await apiRequest<ForgetMissingEntry[]>(await ensureServer(), '/api/tasks/forget-missing', {
        ...(opts.plan !== undefined ? { planId: opts.plan } : {}),
        ...(opts.apply ? { apply: true } : {}),
      });
      output(marked, () => {
        for (const entry of marked) console.log(`${entry.taskId}  ${entry.action}  ${entry.path}`);
        const counts = { would_mark: 0, marked: 0, already_marked: 0 };
        for (const entry of marked) counts[entry.action] += 1;
        console.log(`${counts.marked} marked, ${counts.would_mark} would mark${opts.apply ? '' : ' (dry-run; add --apply)'}, ${counts.already_marked} already marked`);
      });
      return;
    }
    if (parseNonNegativeDurationMinutes(opts.older) === null) {
      console.error(`Invalid duration: ${opts.older}. Use a duration such as 2d, 12h, 30m, or 0m.`);
      process.exitCode = 1;
      return;
    }
    const entries = await apiRequest<GcEntry[]>(await ensureServer(), '/api/tasks/gc', {
      ...(opts.plan !== undefined ? { planId: opts.plan } : {}),
      olderThan: opts.older,
      ...(opts.apply ? { apply: true } : {}),
    });
    output(entries, () => {
      for (const entry of entries) {
        console.log(`${entry.taskId}  ${entry.action}  ${entry.path}${entry.detail ? `  (${entry.detail})` : ''}`);
      }
    });
    if (entries.some((e) => e.action === 'failed')) process.exitCode = 1;
  });

program.command('probe')
  .description('Run a quick probe task to verify an agent can execute commands in its worktree')
  .requiredOption('--repo <path>', 'Repository path to probe')
  .requiredOption('--agent <agent>', 'Agent id (e.g. agy, agy2, codex, dsh)')
  .option('--account <id>', 'AGY account id (e.g. agy, agy2)')
  .option('--model <id>', 'Model id for the probe run')
  .option('--check <command>', 'Also ask the agent to run this real command (e.g. a vitest run) and report its exit code')
  .action(async (opts: { repo: string; agent: string; account?: string; model?: string; check?: string }) => {
    const normalized = normalizeAgentAndAccount(opts.agent, opts.account);
    const res = await apiRequest<ProbeResult>(await ensureServer(), '/api/probe', {
      repoPath: path.win32.resolve(opts.repo),
      agent: normalized.agent,
      ...(normalized.account !== undefined ? { account: normalized.account } : {}),
      ...(opts.model !== undefined ? { model: opts.model } : {}),
      ...(opts.check !== undefined ? { check: opts.check } : {}),
    });
    output(res, () => {
      console.log(`${res.ok ? 'ok' : 'failed'}  ${res.taskId}  cwdMatches=${res.cwdMatches}  commandRan=${res.commandRan}  checkPassed=${res.checkPassed ?? 'null'}${res.reportedModel ? `  model=${res.reportedModel}` : ''}  ${res.detail}`);
      if (res.actualCwd && !res.cwdMatches) console.log(`  actual cwd: ${res.actualCwd}`);
      for (const cmd of res.deniedCommands ?? []) console.log(`  denied: ${cmd}`);
      if (res.extraCheck) {
        console.log(`  check: ${res.extraCheck.ran ? `ran, exit=${res.extraCheck.exitCode ?? 'unknown'}` : 'did not run'}  ${res.extraCheck.cmd}`);
        if (res.extraCheck.output) console.log(res.extraCheck.output.split(/\r?\n/).slice(-15).map((line) => `    ${line}`).join('\n'));
      }
    });
    if (!res.ok) process.exitCode = 1;
  });

program.command('list').option('--plan <id>').option('--status <status>')
  .action(async (opts: { plan?: string; status?: string }) => {
    const query = new URLSearchParams();
    if (opts.plan !== undefined) query.set('planId', opts.plan);
    if (opts.status !== undefined) query.set('status', opts.status);
    const baseUrl = await ensureServer();
    const tasks = await apiRequest<Task[]>(baseUrl, `/api/tasks?${query}`);
    if (jsonMode()) { output(tasks, () => {}); return; }
    const runs = await Promise.all(tasks.map((task) => apiRequest<Run[]>(baseUrl, `${taskRoute(task.id)}/runs`)));
    for (const [index, task] of tasks.entries()) console.log(taskLine(task, runs[index]!.at(-1) ?? null));
  });

const AGENT_CHOICES: DashboardAgent[] = ['codex', 'qodercli', 'agy', 'opencode', 'dsh'];

program.command('status').alias('quota')
  .description('Show agent health, plan, remaining quota %, token conversion, and session usage')
  .addOption(new Option('--agent <agent>', 'Filter to one agent').choices(AGENT_CHOICES))
  .option('--refresh', 'Force re-check installed CLI(s) before reporting')
  .action(async (opts: { agent?: DashboardAgent; refresh?: boolean }) => {
    const query = new URLSearchParams();
    if (opts.agent !== undefined) query.set('agent', opts.agent);
    if (opts.refresh) query.set('refresh', '1');
    const suffix = query.size ? `?${query}` : '';
    const data = await apiRequest<FleetStatusResponse>(await ensureServer(), `/api/status${suffix}`);
    output(data, () => console.log(formatFleetStatus(data)));
  });

program.command('agy-accounts')
  .description('List AGY accounts, status, plan, and remaining quota')
  .option('--refresh', 'Force re-check installed AGY accounts before reporting')
  .action(async (opts: { refresh?: boolean }) => {
    const baseUrl = await ensureServer();
    const accounts = opts.refresh
      ? await apiRequest<AgyAccountInfo[]>(baseUrl, '/api/agy-accounts/check', {})
      : await apiRequest<AgyAccountInfo[]>(baseUrl, '/api/agy-accounts');
    output(accounts, () => {
      for (const acc of accounts) {
        const plan = acc.lastCheck?.plan?.name ?? '—';
        const status = acc.lastCheck?.status ?? (acc.installed ? 'unchecked' : 'unavailable');
        const windows = (acc.lastCheck?.quotaWindows ?? [])
          .filter((w) => w.remainingPct != null)
          .map((w) => `${w.group} ${w.window}:${w.remainingPct}%`)
          .join(', ');
        console.log(`${acc.id}${acc.isPrimary ? ' (primary)' : ''}  ${status}  plan: ${plan}${windows ? `  [${windows}]` : ''}${acc.label ? `  (${acc.label})` : ''}`);
      }
    });
  });

program.command('models')
  .description('Show model catalog, rates, 1% token conversion, and session usage')
  .addOption(new Option('--agent <agent>', 'Filter to one agent').choices(AGENT_CHOICES))
  .option('--refresh', 'Refresh model catalog from CLI')
  .option('--all', 'Include hidden models')
  .action(async (opts: { agent?: DashboardAgent; refresh?: boolean; all?: boolean }) => {
    const query = new URLSearchParams();
    if (opts.agent !== undefined) query.set('agent', opts.agent);
    if (opts.refresh) query.set('refresh', '1');
    if (opts.all) query.set('all', '1');
    const suffix = query.size ? `?${query}` : '';
    const data = await apiRequest<FleetAgentModelsStatus[]>(await ensureServer(), `/api/models${suffix}`);
    output(data, () => console.log(formatFleetModels(data)));
  });

program.command('doctor').action(async () => {
  const agents = await apiRequest<Array<{ id: string; ok: boolean; version?: string; reason?: string; maxParallel: number }>>(await ensureServer(), '/api/agents');
  output(agents, () => {
    for (const agent of agents) console.log(`${agent.id}  ${agent.ok ? 'ok' : 'unavailable'}  ${agent.version ?? agent.reason ?? ''}  maxParallel ${agent.maxParallel}`);
  });
});

program.command('connection').description('Show which Fleet session this CLI is connected to and verify the token').action(async () => {
  const info = await connectionInfo();
  // An authenticated call: a 401 throws the token-mismatch error with the exact fix.
  await apiRequest<Plan[]>(info.url, '/api/plans');
  const result = { url: info.url, instanceId: info.instanceId, pinned: info.pinned, instancePinned: info.instancePinned, tokenSource: info.tokenSource, authenticated: true };
  output(result, () => {
    console.log(`url: ${info.url}`);
    console.log(`instanceId: ${info.instanceId ?? 'unknown'}${info.instancePinned ? ' (pinned)' : ' (not pinned)'}`);
    console.log(`server pinned: ${info.pinned ? 'yes' : 'no'}`);
    console.log(`token file: ${info.tokenSource}`);
    console.log('authenticated: ok');
  });
});

program.command('connect')
  .description('Connect to a running Fleet server and print environment variables for this terminal')
  .option('--auto', 'Auto-discover live server from server.json ignoring stale env')
  .addOption(new Option('--shell <shell>', 'Shell output format').choices(['powershell', 'bash', 'cmd']).default('powershell'))
  .action(async (opts: { auto?: boolean; shell: 'powershell' | 'bash' | 'cmd' }) => {
    try {
      const info = await connectInfo();
      const psCommands = [
        `$env:FLEET_DATA_DIR = ${psQuote(info.dataDir)}`,
        `$env:FLEET_SERVER_URL = ${psQuote(info.url)}`,
        `$env:FLEET_SERVER_INSTANCE = ${psQuote(info.instanceId)}`,
      ].join('; ');

      if (jsonMode()) {
        console.log(JSON.stringify({
          url: info.url,
          port: info.port,
          instanceId: info.instanceId,
          pid: info.pid,
          dataDir: info.dataDir,
          authenticated: info.authenticated,
          powershell: psCommands,
        }, null, 2));
        return;
      }

      if (opts.shell === 'powershell') {
        console.log(`$env:FLEET_DATA_DIR = ${psQuote(info.dataDir)}`);
        console.log(`$env:FLEET_SERVER_URL = ${psQuote(info.url)}`);
        console.log(`$env:FLEET_SERVER_INSTANCE = ${psQuote(info.instanceId)}`);
      } else if (opts.shell === 'bash') {
        console.log(`export FLEET_DATA_DIR=${psQuote(info.dataDir)}`);
        console.log(`export FLEET_SERVER_URL=${psQuote(info.url)}`);
        console.log(`export FLEET_SERVER_INSTANCE=${psQuote(info.instanceId)}`);
      } else if (opts.shell === 'cmd') {
        console.log(`set FLEET_DATA_DIR=${info.dataDir}`);
        console.log(`set FLEET_SERVER_URL=${info.url}`);
        console.log(`set FLEET_SERVER_INSTANCE=${info.instanceId}`);
      }
    } catch (error) {
      console.error(error instanceof Error ? error.message : String(error));
      process.exitCode = 1;
    }
  });

const db = program.command('db').description('Check, back up or repair the local database (offline)');
const dbPath = () => files.db();
const backupDir = () => path.win32.join(dataDir(), 'backups');
db.command('check').description('Run an integrity check on fleet.db').action(async () => {
  const { checkDatabase } = await import('../server/db-maintenance.js');
  const result = checkDatabase(dbPath());
  output(result, () => console.log(result.ok ? 'database ok' : ['database damaged:', ...result.errors].join(EOL)));
  if (!result.ok) process.exitCode = 1;
});
db.command('backup').description('Copy fleet.db into the backups folder').action(async () => {
  const { backupDatabase } = await import('../server/db-maintenance.js');
  const backupPath = backupDatabase(dbPath(), backupDir());
  output({ backupPath }, () => console.log(backupPath));
});
db.command('repair').description('Back up, repair (REINDEX, recreate indexes, rebuild) and verify fleet.db (stop the server first)')
  .option('--yes', 'Confirm the repair')
  .action(async (opts: { yes?: boolean }) => {
    if (!opts.yes) {
      console.error([
        `This will repair ${dbPath()} offline:`,
        `  1. back up the database into ${backupDir()}`,
        '  2. REINDEX; if that fails, recreate the indexes; if that fails, rebuild from table scans',
        '  3. verify with an integrity check',
        '  4. report row counts',
        'Run again with --yes to proceed.',
      ].join(EOL));
      process.exitCode = 1;
      return;
    }
    const url = configuredServerUrl();
    if ((await probeHealth(url, 2_000)).ok) {
      throw new Error(`A Fleet server is running at ${url}. Close the Agent Fleet app (or run fleet server stop) before repairing the database.`);
    }
    const { repairDatabase } = await import('../server/db-maintenance.js');
    const result = repairDatabase(dbPath(), backupDir());
    output(result, () => {
      console.log(`backup: ${result.backupPath}`);
      console.log(result.ok ? 'repair ok' : ['repair failed:', ...result.errors].join(EOL));
      for (const [table, count] of Object.entries(result.rowCounts)) console.log(`${table}: ${count}`);
    });
    if (!result.ok) process.exitCode = 1;
  });

program.command('ui').action(async () => {
  const baseUrl = await ensureServer();
  const token = (await readFile(tokenFilePath(), 'utf8')).trim();
  const url = `${baseUrl}/auth?token=${encodeURIComponent(token)}`;
  await new Promise<void>((resolve, reject) => {
    const child = spawn('cmd.exe', ['/c', 'start', '', url], { shell: false, windowsHide: true, stdio: 'ignore' });
    child.once('error', reject);
    child.once('close', (code) => code === 0 ? resolve() : reject(new Error(`Could not open browser (${code})`)));
  });
  output({ url }, () => console.log(url));
});

const server = program.command('server').description('Run the server in the foreground').action(async () => {
  await import('../server/main.js');
});
server.command('stop').description('Stop the running server').action(async () => {
  await stopServer();
  output({ stopped: true }, () => console.log('stopped'));
});

try {
  await program.parseAsync();
} catch (error) {
  if (error instanceof ApiError && jsonMode()) console.log(JSON.stringify(error.body, null, 2));
  else console.error(error instanceof Error ? error.message : String(error));
  process.exitCode = 1;
}
