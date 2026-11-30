import { spawn, type ChildProcess } from 'node:child_process';
import { existsSync, mkdirSync } from 'node:fs';
import { mkdir, writeFile } from 'node:fs/promises';
import path from 'node:path';
import type { Readable } from 'node:stream';
import type { ErrorCategory, FleetEvent } from '../shared/types.js';
import type { AgentAdapter, HeadlessSpec } from './adapters/types.js';
import { configuredModel, isAutoModel, withMetadata } from './adapters/metadata.js';
import { killTree, cleanupProcessTree } from './process.js';
import { codexDefaultModel } from './model-list.js';
import { parseJsonRecord } from './adapters/util.js';

export interface RunOutcome {
  status: 'done' | 'failed' | 'timeout' | 'interrupted';
  exitCode: number | null;
  finalMessage: string | null;
  errorCategory: ErrorCategory | null;
  sessionId: string | null;
  inputTokens: number | null;
  outputTokens: number | null;
  costUsd: number | null;
  checkPassed: boolean | null;
  quotaResetAt?: number | null;
  quotaResetText?: string | null;
}

export type AttemptResult = RunOutcome;

/** Commands that block on the network; a started one that never reports back is treated as hung. */
const NETWORK_COMMAND = /(?:^|[^\w.-])(?:curl|wget|invoke-webrequest|iwr|invoke-restmethod|irm|start-bitstransfer|aria2c)(?:\.exe)?(?![\w-])/i;
const COMMAND_PREVIEW = 120;
const PROGRESS_KINDS: ReadonlySet<FleetEvent['kind']> = new Set(['message', 'command', 'file_edit', 'tool', 'check', 'status']);
const SHELL_TOOLS = /^(?:bash|shell|powershell|pwsh|run_?command|execute_?command)$/i;
const MAX_QODER_MODEL_FALLBACK_RETRIES = 2;

/**
 * The command text of an event that announces a network command before it finishes: a `command`
 * without an exit code (codex, fake) or a shell `tool` event (qodercli emits its Bash tool_use
 * before the tool runs). Null for everything else.
 */
function startedNetworkStep(event: FleetEvent): string | null {
  if (event.kind === 'command' && event.exitCode === undefined && NETWORK_COMMAND.test(event.cmd)) return event.cmd;
  if (event.kind === 'tool' && event.detail !== undefined && SHELL_TOOLS.test(event.name) && NETWORK_COMMAND.test(event.detail)) return event.detail;
  return null;
}

/** How many times Fleet resumes an AGY turn that ended on an auto-denied command. */
export const MAX_AGY_DENIAL_CONTINUATIONS = 2;

/** Commands AGY's headless allow-list denied, in order, without duplicates. */
export function deniedCommandsIn(events: readonly FleetEvent[]): string[] {
  const out: string[] = [];
  for (const e of events) {
    if (e.kind === 'warning' && e.code === 'command_denied' && e.command && !out.includes(e.command)) out.push(e.command);
  }
  return out;
}

function sandboxEnvOverrides(cwd: string): Record<string, string> {
  const fleetTmp = path.join(cwd, '.fleet-tmp');
  if (!existsSync(fleetTmp)) return {};
  const tmpDir = path.join(fleetTmp, 'tmp');
  const npmCache = path.join(fleetTmp, 'npm-cache');
  const viteCache = path.join(fleetTmp, 'vite-cache');
  mkdirSync(tmpDir, { recursive: true });
  mkdirSync(npmCache, { recursive: true });
  mkdirSync(viteCache, { recursive: true });
  return {
    TMP: tmpDir,
    TEMP: tmpDir,
    TMPDIR: tmpDir,
    npm_config_cache: npmCache,
    NPM_CONFIG_CACHE: npmCache,
    VITE_CACHE_DIR: viteCache,
  };
}

export async function runAttempt(o: {
  adapter: AgentAdapter; bin: string; extraArgs: string[]; brief: string; briefFile: string; cwd: string;
  timeouts: { totalMs: number; idleMs: number; networkMs?: number }; checkCmd: string | null;
  onEvent: (e: FleetEvent) => void; onSpawn: (pid: number) => void; signal: AbortSignal;
  sessionId?: string | null; prompt?: string;
}): Promise<RunOutcome> {
  const sandboxEnv = sandboxEnvOverrides(path.win32.resolve(o.cwd));
  const outcome: RunOutcome = {
    status: 'failed', exitCode: null, finalMessage: null, errorCategory: null,
    sessionId: o.sessionId ?? null, inputTokens: null, outputTokens: null, costUsd: null, checkPassed: null,
  };
  const events: FleetEvent[] = [];
  const usageIds = new Set<string>();
  let currentModel: string | null = null;
  let currentProvider: string | undefined;
  let lastErrorCategory: ErrorCategory | null = null;
  let stopped: 'timeout' | 'interrupted' | null = null;
  let active: ChildProcess | null = null;
  let killing: Promise<void> | null = null;
  let systemError: Error | null = null;
  let totalTimer: ReturnType<typeof setTimeout> | undefined;
  let idleTimer: ReturnType<typeof setTimeout> | undefined;
  let networkTimer: ReturnType<typeof setTimeout> | undefined;
  let warnTimer: ReturnType<typeof setTimeout> | undefined;
  let settled = false;
  let warned = false;

  function clearTimers(): void {
    clearTimeout(totalTimer);
    clearTimeout(idleTimer);
    clearTimeout(networkTimer);
    clearTimeout(warnTimer);
  }

  function terminate(): void {
    if (!active?.pid || killing) return;
    const child = active;
    killing = killTree(child.pid!).catch((error: Error) => {
      systemError = error;
      // Surface denied termination as a system error and close our handles;
      // inherited pipes must not keep the attempt pending indefinitely.
      child.kill();
      child.stdin?.destroy();
      child.stdout?.destroy();
      child.stderr?.destroy();
    });
  }

  function stop(status: 'timeout' | 'interrupted'): void {
    if (stopped) return;
    stopped = status;
    clearTimers();
    terminate();
  }

  function resetIdle(): void {
    clearTimeout(idleTimer);
    if (!stopped && !systemError && active?.exitCode === null && active.signalCode === null) idleTimer = setTimeout(() => stop('timeout'), o.timeouts.idleMs);
  }

  /**
   * Armed by a started network step. Only structured progress (message, command, file_edit, tool,
   * check, status) cancels it: heartbeats (raw), usage, session, model and error events do not.
   */
  function watchNetwork(event: FleetEvent): void {
    if (!PROGRESS_KINDS.has(event.kind)) return;
    clearTimeout(networkTimer);
    const networkMs = o.timeouts.networkMs;
    if (!networkMs || networkMs <= 0 || stopped || systemError) return;
    const started = startedNetworkStep(event);
    if (started === null) return;
    const cmd = started.length > COMMAND_PREVIEW ? `${started.slice(0, COMMAND_PREVIEW)}…` : started;
    networkTimer = setTimeout(() => {
      if (stopped) return;
      emit({ kind: 'error', category: 'system', text: `Lệnh mạng không phản hồi sau ${+(networkMs / 60_000).toFixed(2)} phút: ${cmd}` });
      stop('timeout');
    }, networkMs);
  }

  function emit(event: FleetEvent): void {
    if (event.kind === 'model') {
      currentModel = event.model;
      currentProvider = event.provider;
    } else if (event.kind === 'usage' && !event.model && event.usageScope !== 'cumulative' && currentModel) {
      event = { ...event, model: currentModel, ...(currentProvider ? { provider: currentProvider } : {}) };
    }
    events.push(event);
    watchNetwork(event);
    switch (event.kind) {
      case 'error':
        lastErrorCategory = event.category ?? 'agent';
        if (event.category === 'quota') {
          outcome.quotaResetAt = event.resetAt ?? null;
          outcome.quotaResetText = event.resetText ?? null;
        }
        break;
      case 'session': outcome.sessionId = event.id; break;
      case 'usage':
        if (event.attributionOnly) break;
        if (event.usageId) {
          const key = `${event.provider ?? ''}/${event.model ?? ''}/${event.usageScope ?? 'delta'}/${event.usageId}`;
          if (usageIds.has(key)) break;
          usageIds.add(key);
        }
        for (const field of ['inputTokens', 'outputTokens', 'costUsd'] as const) {
          const value = event[field];
          if (value !== undefined && Number.isFinite(value) && value >= 0) {
            outcome[field] = event.usageScope === 'cumulative' ? value : (outcome[field] ?? 0) + value;
          }
        }
        break;
    }
    o.onEvent(event);
  }

  function fail(error: Error): void {
    systemError = error;
    clearTimers();
    terminate();
  }

  /** Wait for child exit, then give inherited stdout/stderr at most two seconds to close. */
  async function execute(
    spec: HeadlessSpec,
    onLine: (line: string, stream: 'stdout' | 'stderr') => void,
    onChunk?: (chunk: string) => void,
    reportSpawn = false,
    verbatimArguments = false,
  ): Promise<{ code: number | null; error: Error | null }> {
    let childError: Error | null = null;
    const startedAt = Date.now();
    const child = spawn(spec.cmd, spec.args, {
      cwd: path.win32.resolve(o.cwd),
      // Some CLIs (opencode) take PWD over the real cwd; the server's own PWD would point elsewhere.
      env: { ...process.env, ...sandboxEnv, ...spec.env, PWD: path.win32.resolve(o.cwd) },
      shell: false,
      windowsHide: true,
      windowsVerbatimArguments: verbatimArguments,
      stdio: ['pipe', 'pipe', 'pipe'],
    });
    active = child;
    killing = null;
    resetIdle();

    function readLines(stream: Readable, name: 'stdout' | 'stderr'): () => void {
      let pending = '';
      stream.setEncoding('utf8');
      stream.on('data', (chunk: string) => {
        try {
          onChunk?.(chunk);
          pending += chunk;
          let end: number;
          while ((end = pending.indexOf('\n')) !== -1) {
            const line = pending.slice(0, end).replace(/\r$/, '');
            pending = pending.slice(end + 1);
            resetIdle();
            onLine(line, name);
          }
        } catch (error) {
          fail(error as Error);
        }
      });
      const flush = () => {
        if (pending.length === 0) return;
        try {
          const line = pending.replace(/\r$/, '');
          pending = '';
          resetIdle();
          onLine(line, name);
        } catch (error) {
          fail(error as Error);
        }
      };
      stream.on('end', flush);
      stream.on('close', flush);
      stream.on('error', fail);
      return flush;
    }

    const closed = new Promise<void>((resolve) => { child.once('close', () => resolve()); });
    const completion = new Promise<number | null>((resolve) => {
      child.once('error', (error) => { childError = error; clearTimeout(idleTimer); resolve(null); });
      child.once('exit', resolve);
    });
    const flushStdout = readLines(child.stdout, 'stdout');
    const flushStderr = readLines(child.stderr, 'stderr');
    child.once('spawn', () => {
      try {
        if (reportSpawn) o.onSpawn(child.pid!);
        if (stopped) terminate();
      } catch (error) {
        fail(error as Error);
      }
    });
    // Some CLIs exit before reading their input. A broken stdin must not
    // become an unhandled stream error (particularly with a long brief).
    child.stdin.on('error', (error: NodeJS.ErrnoException) => {
      if (error.code !== 'EPIPE' && error.code !== 'ERR_STREAM_DESTROYED') fail(error);
    });
    child.stdin.end(spec.stdin ?? '', 'utf8');

    const code = await completion;
    clearTimeout(idleTimer);
    clearTimeout(networkTimer);
    active = null;
    let drainTimer: ReturnType<typeof setTimeout> | undefined;
    try {
      await Promise.race([closed, new Promise<void>((resolve) => { drainTimer = setTimeout(resolve, 2_000); })]);
    } finally {
      clearTimeout(drainTimer);
      child.stdout.destroy();
      child.stderr.destroy();
      flushStdout();
      flushStderr();
    }
    await killing;
    // OpenCode's launcher can exit before its local server/MCP children do.
    // Reap only descendants born in this attempt, before a check or done status.
    if (reportSpawn && o.adapter.id === 'opencode' && child.pid !== undefined) {
      try { await cleanupProcessTree(child.pid, startedAt); }
      catch (error) { childError ??= new Error(`OpenCode process cleanup failed: ${(error as Error).message}`); }
    }
    return { code: childError ? null : code, error: childError };
  }

  const onAbort = () => stop('interrupted');
  try {
    emit({ kind: 'status', status: 'running' });
    // Codex exec never names its model; without -m/--model it runs the config.toml default.
    const model = configuredModel(o.extraArgs) ?? (o.adapter.id === 'codex' ? await codexDefaultModel() : null);
    if (model) emit({ kind: 'model', model, source: 'configured' });
    const briefFile = path.win32.resolve(o.briefFile);
    await mkdir(path.win32.dirname(briefFile), { recursive: true });
    await writeFile(briefFile, o.brief, 'utf8');
    o.signal.addEventListener('abort', onAbort, { once: true });
    if (o.signal.aborted) stop('interrupted');
    if (stopped) return { ...outcome, status: stopped };

    const totalMs = o.timeouts.totalMs;
    if (totalMs > 0) {
      totalTimer = setTimeout(() => stop('timeout'), totalMs);
      if (totalMs >= 100) {
        const warnDelay = Math.floor(totalMs * 0.8);
        if (warnDelay > 0 && warnDelay < totalMs) {
          warnTimer = setTimeout(() => {
            if (stopped || settled || warned) return;
            warned = true;
            const remainingMs = totalMs - warnDelay;
            emit({
              kind: 'warning',
              code: 'timeout_approaching',
              remainingMs,
              text: `Cảnh báo: còn khoảng ${Math.max(1, Math.round(remainingMs / 60000))} phút (${Math.round(remainingMs / 1000)}s), hãy chạy kiểm tra và commit ngay.`,
            });
          }, warnDelay);
        }
      }
    }
    const spec = o.adapter.headless({
      bin: o.bin, extraArgs: o.extraArgs, brief: o.prompt ?? o.brief, briefFile, cwd: path.win32.resolve(o.cwd),
      sessionId: o.sessionId ?? null,
    });
    if (o.adapter.id === 'codex' && spec.env?.NPM_CONFIG_CACHE) await mkdir(spec.env.NPM_CONFIG_CACHE, { recursive: true });
    if ([spec.cmd, ...spec.args].join(' ').length > 30_000) {
      throw new Error(`Brief quá dài cho dòng lệnh của ${o.adapter.id} (giới hạn ~32k ký tự trên Windows)`);
    }
    const guardModelFallback = o.adapter.id === 'qodercli' && Boolean(model && !isAutoModel(model));
    const maxAttempts = guardModelFallback ? MAX_QODER_MODEL_FALLBACK_RETRIES + 1 : 1;
    let result: { code: number | null; error: Error | null } = { code: null, error: null };
    for (let attemptIdx = 0; attemptIdx < maxAttempts; attemptIdx++) {
      let abortedForAutoFallback = false;
      const parse = withMetadata(o.adapter.createParser(), o.adapter.id, { selectedModel: model });
      const meter = o.adapter.id === 'qodercli' ? (await import('./token-meter.js')).createQoderMeter(o.brief) : null;
      result = await execute(spec, (line, stream) => {
        const parsedLine = parseJsonRecord(line);
        // Qoder's result is a run aggregate, not another per-model delta.
        const aggregate = o.adapter.id === 'qodercli' && parsedLine?.type === 'result';
        const agyResultSuccess = o.adapter.id === 'agy'
          && parsedLine?.event === 'result'
          && typeof parsedLine.result === 'object'
          && parsedLine.result !== null
          && !Array.isArray(parsedLine.result)
          && (parsedLine.result as Record<string, unknown>).status === 'SUCCESS';
        for (const event of parse(line, stream)) {
          if (
            guardModelFallback &&
            !abortedForAutoFallback &&
            event.kind === 'model' &&
            event.source === 'reported' &&
            isAutoModel(event.model)
          ) {
            abortedForAutoFallback = true;
            terminate();
            if (attemptIdx < maxAttempts - 1) {
              emit({
                kind: 'warning',
                code: 'model_mismatch',
                text: `Qoder rơi về model "auto" thay vì "${model}" khi khởi động (lần ${attemptIdx + 1}/${maxAttempts}); đang dừng sớm và thử lại...`,
              });
              return;
            }
          }
          if (abortedForAutoFallback && attemptIdx < maxAttempts - 1) continue;
          emit(aggregate && event.kind === 'usage' ? { ...event, usageScope: 'cumulative' } : event);
        }
        if (agyResultSuccess && lastErrorCategory === 'capacity') {
          lastErrorCategory = null;
        }
        if (!abortedForAutoFallback && stream === 'stdout' && meter) {
          for (const event of meter(line)) emit(event);
        }
      }, undefined, true);

      if (abortedForAutoFallback && !stopped && !systemError) {
        if (attemptIdx < maxAttempts - 1) {
          currentModel = model;
          continue;
        }
        emit({
          kind: 'error',
          category: 'agent',
          text: `Qoder rơi về model "auto" thay vì "${model}" sau ${maxAttempts} lần thử khởi động.`,
        });
        result = { code: 1, error: null };
      }
      break;
    }

    if (o.adapter.id === 'agy') {
      // Headless AGY auto-denies commands outside the allow-list and may then end
      // the turn with no answer. Resume the same conversation so the agent can
      // finish with file tools and allowed commands instead of failing outright.
      let roundStart = 0;
      for (let round = 0; round < MAX_AGY_DENIAL_CONTINUATIONS; round++) {
        const roundEvents = events.slice(roundStart);
        const endedOnDenial = roundEvents.some((e) => e.kind === 'warning' && e.code === 'denied_turn_end');
        const answered = roundEvents.some((e) => e.kind === 'message');
        if (!endedOnDenial || answered || stopped || systemError || result.error || !outcome.sessionId
          || (lastErrorCategory !== null && lastErrorCategory !== 'permission')) break;
        const denied = deniedCommandsIn(roundEvents);
        emit({
          kind: 'warning', code: 'denied_continue',
          text: `AGY dừng lượt vì lệnh bị từ chối${denied.length ? `: ${denied.join(' | ')}` : ''}; Fleet tiếp tục phiên (lần ${round + 1}/${MAX_AGY_DENIAL_CONTINUATIONS}).`,
        });
        roundStart = events.length;
        lastErrorCategory = null;
        const note = `Fleet: ${denied.length ? `the command(s) ${denied.map((c) => `\`${c}\``).join(', ')} were` : 'a command was'} auto-denied because headless mode cannot approve commands outside the allow-list. Do not retry or rephrase denied commands. Continue the original task using file tools and the allowed commands only, then give your final answer.`;
        const spec = o.adapter.headless({
          bin: o.bin, extraArgs: o.extraArgs, brief: note, briefFile, cwd: path.win32.resolve(o.cwd), sessionId: outcome.sessionId,
        });
        const parse = withMetadata(o.adapter.createParser(), o.adapter.id, { selectedModel: model });
        result = await execute(spec, (line, stream) => {
          for (const event of parse(line, stream)) {
            // Each resumed process reports its own turn as "cumulative"; per-step deltas already count it.
            if (event.kind === 'usage' && event.usageScope === 'cumulative') continue;
            emit(event);
          }
        }, undefined, false);
      }
      const produced = events.some((e) => e.kind === 'message' || e.kind === 'file_edit');
      const anyDenied = events.some((e) => e.kind === 'warning' && (e.code === 'command_denied' || e.code === 'denied_turn_end'));
      if (anyDenied && !produced && lastErrorCategory === null && !stopped && !systemError) {
        const denied = deniedCommandsIn(events);
        emit({ kind: 'error', category: 'permission', text: `AGY không tạo được kết quả vì lệnh bị từ chối: ${denied.join(' | ') || '(không rõ lệnh)'}` });
      }
    }
    clearTimeout(warnTimer);
    settled = true;
    outcome.exitCode = result.code;
    outcome.finalMessage = o.adapter.finalMessage(events);
    if (result.error) systemError = result.error;
    outcome.status = stopped ?? (systemError || result.code !== 0 || lastErrorCategory !== null ? 'failed' : 'done');

    // An independent check is still useful when a zero-exit agent reported a
    // permission error. A passing check must never erase that agent failure.
    if (!stopped && !systemError && result.code === 0 && o.checkCmd !== null) {
      let output = '';
      const check = await execute(
        // cmd /s strips the outer quotes. Pass its command string verbatim:
        // Node's normal argv quoting uses escapes which cmd does not accept.
        { cmd: 'cmd.exe', args: ['/d', '/s', '/c', `"${o.checkCmd}"`] },
        () => {},
        (chunk) => { output += chunk.slice(0, 20_000 - output.length); },
        false,
        true,
      );
      if (check.error) output = (output + check.error.message).slice(0, 20_000);
      outcome.checkPassed = !stopped && !systemError && !check.error && check.code === 0;
      emit({ kind: 'check', cmd: o.checkCmd, passed: outcome.checkPassed, output });
      if (stopped) outcome.status = stopped;
      else if (!outcome.checkPassed) {
        outcome.status = 'failed';
        emit({ kind: 'error', category: check.error || systemError ? 'system' : lastErrorCategory ?? 'check', text: `Check failed: ${o.checkCmd}` });
      }
    }
    if (systemError) emit({ kind: 'error', category: 'system', text: systemError.message });
    if (outcome.status === 'failed') outcome.errorCategory = systemError ? 'system' : lastErrorCategory ?? 'agent';
    return outcome;
  } catch (error) {
    fail(error as Error);
    await killing;
    emit({ kind: 'error', category: 'system', text: (error as Error).message });
    return { ...outcome, status: stopped ?? 'failed', errorCategory: 'system' };
  } finally {
    clearTimers();
    o.signal.removeEventListener('abort', onAbort);
  }
}
