import { readFileSync } from 'node:fs';
import { homedir } from 'node:os';
import path from 'node:path';

import type { FleetEvent } from '../../shared/types.js';
import { defaultFinalMessage, rawEvent, type AgentAdapter, type LineParser } from './types.js';
import { asNumber, asRecord, asString, detectCli, parseJsonRecord, usageFrom } from './util.js';

/**
 * Headless Fleet runs start none of the user's MCP servers (the Blender MCP alone
 * costs ~110 MB per run, measured on opencode 2.2.5). opencode has no flag for it,
 * so every configured server is re-declared with `enabled: false` through
 * OPENCODE_CONFIG_CONTENT, which is merged over the user's config for this process
 * only; the config file is never touched. An explicit OPENCODE_CONFIG_CONTENT wins.
 */
export function opencodeNoMcpEnv(
  env: NodeJS.ProcessEnv = process.env,
  read: (file: string) => string = (file) => readFileSync(file, 'utf8'),
): Record<string, string> | undefined {
  if (env.OPENCODE_CONFIG_CONTENT) return undefined;
  const file = env.OPENCODE_CONFIG ?? path.win32.join(env.USERPROFILE ?? homedir(), '.config', 'opencode', 'opencode.json');
  try {
    const mcp = asRecord(asRecord(JSON.parse(read(file)))?.mcp);
    if (!mcp) return undefined;
    const off: Record<string, unknown> = {};
    for (const [name, entry] of Object.entries(mcp)) {
      const server = asRecord(entry);
      if (server && server.enabled !== false) off[name] = { ...server, enabled: false };
    }
    return Object.keys(off).length ? { OPENCODE_CONFIG_CONTENT: JSON.stringify({ mcp: off }) } : undefined;
  } catch {
    return undefined; // no readable config: nothing to switch off
  }
}

/** opencode tool names that write a file to `state.input.path`. */
const WRITE_TOOLS: ReadonlySet<string> = new Set(['write', 'edit']);

/**
 * opencode `run --format json` JSONL. Every line carries `sessionID`; the
 * parser emits it once per run so the UI can resume the session in a terminal.
 *   text{part.text}                              → message
 *   tool_use{part.tool,part.state.input.path}    → file_edit (write/edit) or tool
 *   step_finish{part.cost,part.tokens}           → usage
 */
function createOpencodeParser(): LineParser {
  const seenSessions = new Set<string>();

  return (line, stream): FleetEvent[] => {
    const record = parseJsonRecord(line);
    if (!record) return [rawEvent(line, stream)];

    const events: FleetEvent[] = [];
    const sessionID = asString(record.sessionID);
    if (sessionID !== undefined && !seenSessions.has(sessionID)) {
      seenSessions.add(sessionID);
      events.push({ kind: 'session', id: sessionID });
    }

    switch (asString(record.type)) {
      case 'text': {
        const part = asRecord(record.part);
        const text = part ? asString(part.text) : undefined;
        if (text !== undefined) events.push({ kind: 'message', text });
        break;
      }
      case 'error': {
        // e.g. {"type":"error","error":{"type":"provider.quota","message":"Your Pass allowance … is used up"}}
        const error = asRecord(record.error);
        const type = (error ? asString(error.type) : undefined) ?? '';
        const text = (error ? asString(error.message) : undefined) ?? (type || 'OpenCode error');
        const category = /quota|rate.?limit|allowance|insufficient.?(credit|balance)/i.test(`${type} ${text}`) ? 'quota'
          : /auth|unauthori[sz]ed|api.?key|forbidden/i.test(type) ? 'auth' : 'agent';
        events.push({ kind: 'error', text, category });
        break;
      }
      case 'tool_use': {
        const part = asRecord(record.part);
        const tool = part ? asString(part.tool) : undefined;
        if (tool !== undefined) {
          const state = part ? asRecord(part.state) : null;
          const input = state ? asRecord(state.input) : null;
          const path = input
            ? (asString(input.path) ?? asString(input.filePath))
            : undefined;
          if (path !== undefined && WRITE_TOOLS.has(tool)) {
            events.push({ kind: 'file_edit', path });
          } else {
            const detail =
              (state ? asString(state.title) : undefined) ??
              (input ? asString(input.command) : undefined) ??
              path;
            events.push(
              detail === undefined
                ? { kind: 'tool', name: tool }
                : { kind: 'tool', name: tool, detail },
            );
          }
        }
        break;
      }
      case 'step_finish': {
        const part = asRecord(record.part);
        if (part) {
          const tokens = asRecord(part.tokens);
          const event: Extract<FleetEvent, { kind: 'usage' }> = tokens
            ? usageFrom(tokens, { input: 'input', output: 'output', reasoning: 'reasoning' })
            : { kind: 'usage' };
          const cache = tokens ? asRecord(tokens.cache) : null;
          event.inputIncludesCache = true;
          const cachedInputTokens = cache ? asNumber(cache.read) : undefined;
          if (cachedInputTokens !== undefined) {
            // OpenCode input excludes cache reads; include them to match Codex input_tokens totals.
            event.inputTokens = (event.inputTokens ?? 0) + cachedInputTokens;
            event.cachedInputTokens = cachedInputTokens;
          }
          if (event.tokenSource === undefined && cachedInputTokens !== undefined && cachedInputTokens > 0) {
            event.tokenSource = 'reported';
          }
          const costUsd = asNumber(part.cost);
          if (costUsd !== undefined) event.costUsd = costUsd;
          events.push(event);
        }
        break;
      }
      default:
        // step_start and unknown types have no event of their own.
        break;
    }

    return events.length > 0 ? events : [rawEvent(line, stream)];
  };
}

/** Adapter for the `opencode` CLI (`run --format json`). */
export const opencodeAdapter: AgentAdapter = {
  id: 'opencode',
  headlessSupported: true,

  detect(cfg) {
    return detectCli(cfg.bin);
  },

  headless(i) {
    const env = opencodeNoMcpEnv();
    return {
      cmd: i.bin,
      args: ['run', '--standalone', '--format', 'json', '--auto', ...(i.sessionId ? ['--session', i.sessionId] : []), ...i.extraArgs, '--', i.brief],
      ...(env ? { env } : {}),
    };
  },

  createParser(): LineParser {
    return createOpencodeParser();
  },

  finalMessage: defaultFinalMessage,

  interactive(i): { cmd: string; args: string[] } {
    return { cmd: i.bin, args: i.sessionId ? ['--session', i.sessionId] : [] };
  },
};
