import type { ErrorCategory, FleetEvent } from '../../shared/types.js';
import { isQuotaErrorText, parseQuotaResetHint } from './codex.js';
import { defaultFinalMessage, rawEvent, type AgentAdapter, type LineParser } from './types.js';
import { asNumber, asRecord, asString, detectCli, parseJsonRecord, usageFrom } from './util.js';

/** agy tool names that write a file to a path in `tool_info.parameters.Path`. */
const WRITE_TOOLS: ReadonlySet<string> = new Set([
  'write_file',
  'write_to_file',
  'replace_file_content',
  'multi_replace_file_content',
  'sed_file',
]);

const AGY_ERROR_LINE = /^\s*AGY_ERROR:\s*(.+)$/;
const BRIDGE_LINE_RE = /\[agy\d*\]|AgyBridge worker error/i;
const BRIDGE_AUTH_RE = /Mật khẩu đã lưu không khớp|\b(?:1326|1909|1331|1385|1069|1317)\b/i;
const AUTH_TEXT_RE = /\b(?:401|403)\b|UNAUTHENTICATED|PERMISSION_DENIED/i;
const QUOTA_STATUS_RE = /\bRESOURCE_EXHAUSTED\b/i;
const BAD_REQUEST_TEXT_RE = /\b400\b|INVALID_ARGUMENT/i;
const CAPACITY_CODE_RE = /\bcode\s*503\b/i;
const CAPACITY_MSG_RE = /no\s+capacity\s+available/i;

function permissionDenied(text: string): boolean {
  return /permission check failed|user denied permission|headless mode cannot prompt|auto-denied/i.test(text);
}

function buildErrorEvent(category: ErrorCategory, text: string): Extract<FleetEvent, { kind: 'error' }> {
  if (category !== 'quota') return { kind: 'error', category, text };
  const hint = parseQuotaResetHint(text);
  return {
    kind: 'error',
    category,
    text,
    ...(hint?.resetAt !== undefined ? { resetAt: hint.resetAt } : {}),
    ...(hint?.resetText !== undefined ? { resetText: hint.resetText } : {}),
  };
}

function classifyBridgeCategory(text: string): ErrorCategory | null {
  const isBridge = BRIDGE_LINE_RE.test(text);
  if ((isBridge || /Mật khẩu đã lưu không khớp/i.test(text)) && BRIDGE_AUTH_RE.test(text)) {
    return 'auth';
  }
  return isBridge ? 'system' : null;
}

function isQuotaText(text: string): boolean {
  return QUOTA_STATUS_RE.test(text) || isQuotaErrorText(text);
}

function isCapacityText(text: string): boolean {
  return CAPACITY_CODE_RE.test(text) && CAPACITY_MSG_RE.test(text);
}

function classifyAgyText(text: string): ErrorCategory {
  const bridge = classifyBridgeCategory(text);
  if (bridge) return bridge;
  if (permissionDenied(text)) return 'permission';
  if (AUTH_TEXT_RE.test(text)) return 'auth';
  if (isQuotaText(text)) return 'quota';
  if (BAD_REQUEST_TEXT_RE.test(text)) return 'agent';
  if (isCapacityText(text)) return 'capacity';
  return 'agent';
}

function classifyFallbackText(text: string): ErrorCategory | null {
  const bridge = classifyBridgeCategory(text);
  if (bridge) return bridge;
  if (permissionDenied(text)) return 'permission';
  if (AUTH_TEXT_RE.test(text)) return 'auth';
  if (isQuotaText(text)) return 'quota';
  if (BAD_REQUEST_TEXT_RE.test(text)) return 'agent';
  if (isCapacityText(text)) return 'capacity';
  return null;
}

function classifyStructuredAgyError(record: Record<string, unknown>, rawLine: string): { category: ErrorCategory; text: string } {
  const status = asString(record.status);
  const errorCode = asNumber(record.error_code) ?? asNumber(record.errorCode);
  const retryable = typeof record.retryable === 'boolean' ? record.retryable : undefined;
  const shortError = asString(record.short_error) ?? asString(record.message) ?? rawLine;

  let category: ErrorCategory = 'agent';
  if (errorCode === 401 || errorCode === 403 || status === 'UNAUTHENTICATED' || status === 'PERMISSION_DENIED') {
    category = 'auth';
  } else if (permissionDenied(shortError)) {
    category = 'permission';
  } else if (errorCode === 429 || status === 'RESOURCE_EXHAUSTED' || isQuotaErrorText(shortError)) {
    category = 'quota';
  } else if (errorCode === 400 || status === 'INVALID_ARGUMENT') {
    category = 'agent';
  } else if (retryable === true && (errorCode === 503 || status === 'UNAVAILABLE') && (errorCode === undefined || errorCode === 503)) {
    category = 'capacity';
  }
  return { category, text: shortError };
}

function parameterPath(parameters: Record<string, unknown> | null): string | undefined {
  if (!parameters) return undefined;
  return (
    asString(parameters.Path) ??
    asString(parameters.path) ??
    asString(parameters.file_path) ??
    asString(parameters.filePath)
  );
}

/**
 * agy (Antigravity) NDJSON. The agent's answer streams as many `text_delta`
 * chunks, so the parser accumulates text per `step_index` and only emits one
 * `message` when that step reaches `DONE` (or when the `result` event flushes
 * anything still pending). Structurally-lost lines stay as `raw`.
 */
function createAgyParser(): LineParser {
  const pendingByStep = new Map<number, string>();
  let emittedMessage = false;
  let structuredError: { category: ErrorCategory; text: string } | null = null;

  return (line, stream): FleetEvent[] => {
    const agyErrorMatch = AGY_ERROR_LINE.exec(line);
    if (agyErrorMatch) {
      const payload = agyErrorMatch[1]!.trim();
      const parsed = parseJsonRecord(payload);
      if (parsed) {
        const classified = classifyStructuredAgyError(parsed, line);
        structuredError = classified;
        return [rawEvent(line, stream), buildErrorEvent(classified.category, classified.text)];
      }
      const fallbackCategory = classifyFallbackText(payload);
      if (fallbackCategory) {
        structuredError ??= { category: fallbackCategory, text: line };
        return [rawEvent(line, stream), buildErrorEvent(fallbackCategory, line)];
      }
      return [rawEvent(line, stream)];
    }

    const record = parseJsonRecord(line);
    if (!record) {
      // Print mode can exit 0 after denying a tool. Keep the original diagnostic
      // and surface the failure instead of hiding it inside collapsed raw logs.
      if (stream === 'stderr' && /^jetski:/.test(line) && permissionDenied(line)) {
        return [rawEvent(line, stream), { kind: 'warning', code: 'denied_turn_end', text: line }];
      }
      if (!structuredError) {
        const bridge = classifyBridgeCategory(line);
        if (bridge) {
          return [rawEvent(line, stream), buildErrorEvent(bridge, line)];
        }
        if (AUTH_TEXT_RE.test(line)) {
          return [rawEvent(line, stream), buildErrorEvent('auth', line)];
        }
        if (isQuotaText(line)) {
          return [rawEvent(line, stream), buildErrorEvent('quota', line)];
        }
        if (!BAD_REQUEST_TEXT_RE.test(line) && isCapacityText(line)) {
          return [rawEvent(line, stream), buildErrorEvent('capacity', line)];
        }
      }
      return [rawEvent(line, stream)];
    }

    switch (asString(record.event)) {
      case 'init': {
        const id = asString(record.conversation_id);
        return id === undefined ? [rawEvent(line, stream)] : [{ kind: 'session', id }];
      }
      case 'step_update': {
        const step = asRecord(record.step_update);
        if (!step) return [rawEvent(line, stream)];
        const index = asNumber(step.step_index) ?? -1;
        const state = asString(step.state);
        const stepType = asString(step.step_type);

        const usageEvents: FleetEvent[] = [];
        const stepUsage = asRecord(step.usage);
        if (stepUsage) {
          const usage = usageFrom(stepUsage, {
            input: 'input_tokens',
            cached: 'cache_read_tokens',
            inputExcludesCache: true,
            output: 'output_tokens',
            reasoning: 'thinking_tokens',
          });
          usage.usageScope = 'delta';
          usage.usageId = `step-${index}`;
          usageEvents.push(usage);
        }

        if (stepType === 'agent_response') {
          const delta = asString(step.text_delta);
          if (delta !== undefined) pendingByStep.set(index, (pendingByStep.get(index) ?? '') + delta);
          if (state !== 'DONE') return [...usageEvents, rawEvent(line, stream)];
          const text = pendingByStep.get(index) ?? '';
          pendingByStep.delete(index);
          if (text.length === 0) return usageEvents.length > 0 ? usageEvents : [rawEvent(line, stream)];
          emittedMessage = true;
          return [...usageEvents, { kind: 'message', text }];
        }

        if (stepType === 'tool') {
          if (state === 'ERROR') {
            const toolInfo = asRecord(step.tool_info);
            const error = toolInfo ? asRecord(toolInfo.error) : null;
            const message = error ? asString(error.message) : undefined;
            if (message && permissionDenied(message)) {
              // A single denied command must not fail the whole turn: AGY can keep
              // working with other tools. The runner decides at the end of the run.
              const params = toolInfo ? asRecord(toolInfo.parameters) : null;
              const command = params ? asString(params.CommandLine) ?? asString(params.command) : undefined;
              return [...usageEvents, rawEvent(line, stream), {
                kind: 'warning', code: 'command_denied',
                text: command ? `Lệnh bị từ chối (headless không duyệt được): ${command}` : message,
                ...(command ? { command } : {}),
              }];
            }
          }
          if (state !== 'DONE') return [...usageEvents, rawEvent(line, stream)];
          const toolInfo = asRecord(step.tool_info);
          const toolName =
            asString(step.tool_name) ?? (toolInfo ? asString(toolInfo.name) : undefined) ?? '';
          const parameters = toolInfo ? asRecord(toolInfo.parameters) : null;
          const path = parameterPath(parameters);
          if (path !== undefined && WRITE_TOOLS.has(toolName)) {
            return [...usageEvents, { kind: 'file_edit', path }];
          }
          const commandLine = parameters ? asString(parameters.CommandLine) ?? asString(parameters.command) : undefined;
          const output = toolInfo ? asString(toolInfo.output) : undefined;
          if (commandLine !== undefined && output !== undefined) {
            const exit = /Command exited with code (-?\d+)/.exec(output);
            return [...usageEvents, {
              kind: 'command', cmd: commandLine, output: output.slice(0, 20_000),
              ...(exit ? { exitCode: Number(exit[1]) } : {}),
            }];
          }
          const detail = path ?? commandLine;
          return [...usageEvents, detail === undefined
            ? { kind: 'tool', name: toolName }
            : { kind: 'tool', name: toolName, detail }];
        }

        return usageEvents.length > 0 ? usageEvents : [rawEvent(line, stream)];
      }
      case 'result': {
        const events: FleetEvent[] = [];
        for (const [index, text] of [...pendingByStep.entries()].sort((a, b) => a[0] - b[0])) {
          if (text.length > 0) {
            events.push({ kind: 'message', text });
            emittedMessage = true;
          }
        }
        pendingByStep.clear();

        const result = asRecord(record.result);
        if (result) {
          const usage = asRecord(result.usage);
          if (usage) {
            const usageEvent = usageFrom(usage, {
              input: 'input_tokens',
              cached: 'cache_read_tokens',
              inputExcludesCache: true,
              output: 'output_tokens',
              reasoning: 'thinking_tokens',
            });
            usageEvent.usageScope = 'cumulative';
            events.push(usageEvent);
          }
          const response = asString(result.response);
          if (!emittedMessage && response !== undefined && response.length > 0) {
            events.push({ kind: 'message', text: response });
            emittedMessage = true;
          }
          const status = asString(result.status);
          if (status && status !== 'SUCCESS') {
            const error = asRecord(result.error);
            const message = (error ? asString(error.message) : undefined)
              ?? asString(result.error) ?? response ?? `AGY ended with status ${status}`;
            const category = structuredError?.category ?? classifyAgyText(message);
            events.push(buildErrorEvent(category, message));
          }
        }
        return events.length > 0 ? events : [rawEvent(line, stream)];
      }
      default:
        return [rawEvent(line, stream)];
    }
  };
}

/** Adapter for the Antigravity `agy` CLI (`--output-format stream-json`). */
export const agyAdapter: AgentAdapter = {
  id: 'agy',
  headlessSupported: true,

  detect(cfg) {
    return detectCli(cfg.bin);
  },

  headless(i) {
    return {
      cmd: i.bin,
      // `-p` consumes the brief, so nothing may follow it.
      args: [
        '--output-format',
        'stream-json',
        '--mode',
        'accept-edits',
        ...(i.sessionId ? ['--conversation', i.sessionId] : []),
        ...i.extraArgs,
        '-p',
        i.brief,
      ],
    };
  },

  createParser(): LineParser {
    return createAgyParser();
  },

  finalMessage: defaultFinalMessage,

  interactive(i): { cmd: string; args: string[] } {
    return { cmd: i.bin, args: i.sessionId ? ['--conversation', i.sessionId] : [] };
  },
};
