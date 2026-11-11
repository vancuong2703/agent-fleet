import path from 'node:path';

import type { FleetEvent } from '../../shared/types.js';
import { defaultFinalMessage, rawEvent, type AgentAdapter, type LineParser } from './types.js';
import { asNumber, asRecord, asString, detectCli, parseJsonRecord, usageFrom } from './util.js';

/** dsh tool names that write a file to `input.file_path`. */
const WRITE_TOOLS: ReadonlySet<string> = new Set(['write', 'edit']);

const RUN_AS_NODE: Record<string, string> = { ELECTRON_RUN_AS_NODE: '1' };

/**
 * `dsh.cmd` is only a wrapper: it runs the Electron binary as Node against the
 * bundled CLI entry. Fleet spawns the .exe directly (shell:false, no .cmd).
 */
export function dshCliArgs(bin: string): string[] {
  const entry = path.win32.join(
    path.win32.dirname(bin),
    'resources', 'app.asar', 'dsh', 'node_modules', '@deepseek-ai', 'dsh-desktop-host', 'lib', 'cli.js',
  );
  return ['--expose-internals', entry];
}

/** SERVER/503/429 and transport failures are provider/network errors (retryable), not agent faults. */
function errorCategory(code: string | undefined, text: string): 'system' | 'agent' {
  const provider = code === 'SERVER'
    || /\b(?:503|429)\b/.test(text)
    || /network|socket hang up|ECONNRESET|ETIMEDOUT|fetch failed/i.test(text);
  return provider ? 'system' : 'agent';
}

/**
 * DeepSeek Harness headless JSONL (dsh 0.2.2-rc.1):
 *   session{sessionId}                          → session
 *   tool_call{tool,input.file_path}             → file_edit (write/edit) or tool
 *   text{text}                                  → message
 *   status{phase:step_end,usage}                → usage (model lives in the profile)
 *   final{reason.kind:error,text}               → error or final message
 */
function createDshParser(): LineParser {
  const seenSessions = new Set<string>();

  return (line, stream): FleetEvent[] => {
    const record = parseJsonRecord(line);
    if (!record) return [rawEvent(line, stream)];

    const events: FleetEvent[] = [];
    const sessionId = asString(record.sessionId);
    if (sessionId !== undefined && !seenSessions.has(sessionId)) {
      seenSessions.add(sessionId);
      events.push({ kind: 'session', id: sessionId });
    }

    switch (asString(record.type)) {
      case 'tool_call': {
        const tool = asString(record.tool);
        if (tool !== undefined) {
          const input = asRecord(record.input);
          const filePath = input
            ? (asString(input.file_path) ?? asString(input.filePath))
            : undefined;
          if (filePath !== undefined && WRITE_TOOLS.has(tool)) {
            events.push({ kind: 'file_edit', path: filePath });
          } else {
            const detail = input
              ? (asString(input.command) ?? asString(input.description) ?? filePath)
              : undefined;
            events.push(
              detail === undefined
                ? { kind: 'tool', name: tool }
                : { kind: 'tool', name: tool, detail },
            );
          }
        }
        break;
      }
      case 'text': {
        const text = asString(record.text);
        if (text !== undefined && text.length > 0) events.push({ kind: 'message', text });
        break;
      }
      case 'status': {
        if (asString(record.phase) !== 'step_end') break;
        const usage = asRecord(record.usage);
        if (usage) {
          const event = usageFrom(usage, { input: 'inputTokens', output: 'outputTokens', cached: 'cacheReadTokens' });
          // The CLI never names the model: it is whatever ~/.dsh/profiles/headless selects.
          event.model = 'dsh-profile';
          event.attributionOnly = true;
          event.usageScope = 'delta';
          event.usageId = `step-${asNumber(record.turn) ?? 0}-${asNumber(record.step) ?? 0}`;
          events.push(event);
        }
        break;
      }
      case 'final': {
        const reason = asRecord(record.reason);
        if (reason && asString(reason.kind) === 'error') {
          const error = asRecord(reason.error);
          const code = error ? asString(error.code) : undefined;
          const text = (error ? asString(error.message) : undefined) ?? 'DeepSeek Harness error';
          events.push({ kind: 'error', text, category: errorCategory(code, text) });
        } else {
          const text = asString(record.text);
          if (text !== undefined && text.length > 0) events.push({ kind: 'message', text });
        }
        break;
      }
      default:
        // session (handled above), thinking, tool_result and turn/step boundaries stay raw.
        break;
    }

    return events.length > 0 ? events : [rawEvent(line, stream)];
  };
}

/** Adapter for DeepSeek Harness (`dsh`): the desktop Electron exe run as Node. */
export const dshAdapter: AgentAdapter = {
  id: 'dsh',
  headlessSupported: true,

  detect(cfg) {
    return detectCli(cfg.bin, cfg.bin ? [...dshCliArgs(cfg.bin), '-V'] : undefined, RUN_AS_NODE);
  },

  headless(i) {
    return {
      cmd: i.bin,
      args: [
        ...dshCliArgs(i.bin),
        '--profile', 'headless',
        '--json',
        '--permission-mode', 'workspace-write',
        '--approval-policy', 'never',
        ...(i.sessionId ? ['--session-id', i.sessionId] : []),
        ...i.extraArgs,
        '-',
      ],
      env: { ...RUN_AS_NODE },
      stdin: i.brief,
    };
  },

  createParser(): LineParser {
    return createDshParser();
  },

  finalMessage: defaultFinalMessage,

  interactive(i): { cmd: string; args: string[] } {
    return { cmd: i.bin, args: [] };
  },
};