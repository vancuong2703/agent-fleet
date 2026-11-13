import type { FleetEvent } from '../../shared/types.js';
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

function permissionDenied(text: string): boolean {
  return /permission check failed|user denied permission|headless mode cannot prompt|auto-denied/i.test(text);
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

  return (line, stream): FleetEvent[] => {
    const record = parseJsonRecord(line);
    if (!record) {
      // Print mode can exit 0 after denying a tool. Keep the original diagnostic
      // and surface the failure instead of hiding it inside collapsed raw logs.
      if (stream === 'stderr' && /^jetski:/.test(line) && permissionDenied(line)) {
        return [rawEvent(line, stream), { kind: 'error', category: 'permission', text: line }];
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
              return [...usageEvents, rawEvent(line, stream), { kind: 'error', category: 'permission', text: message }];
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
          const detail = path ?? (parameters ? asString(parameters.CommandLine) ?? asString(parameters.command) : undefined);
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
            events.push({ kind: 'error', category: permissionDenied(message) ? 'permission' : 'agent', text: message });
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
