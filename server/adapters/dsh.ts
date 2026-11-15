import { readFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';

import type { FleetEvent } from '../../shared/types.js';
import { defaultFinalMessage, rawEvent, type AgentAdapter, type LineParser } from './types.js';
import { asNumber, asRecord, asString, detectCli, parseJsonRecord, usageFrom } from './util.js';
import { isQuotaErrorText, parseQuotaResetHint } from './codex.js';
import { dshChatLaunch } from '../dsh-chat.js';

/** dsh tool names that write a file to `input.file_path`. */
const WRITE_TOOLS: ReadonlySet<string> = new Set(['write', 'edit']);

const RUN_AS_NODE: Record<string, string> = { ELECTRON_RUN_AS_NODE: '1' };

function isInsideOrSame(target: string, root: string): boolean {
  const rel = path.relative(path.resolve(root), path.resolve(target));
  return rel === '' || (!rel.startsWith('..') && !path.isAbsolute(rel));
}

/**
 * Resolves a writable temp root outside `cwd`: DSH's Windows sandbox denies
 * spawning shell commands when `TMP`/`TEMP` point inside the workspace (e.g.
 * `.fleet-tmp/tmp`).
 */
function externalTempDir(cwd: string): string {
  const candidates = [
    process.env.TEMP,
    process.env.TMP,
    process.env.TMPDIR,
    os.tmpdir(),
    process.env.LOCALAPPDATA ? path.join(process.env.LOCALAPPDATA, 'Temp') : undefined,
    path.join(path.dirname(path.resolve(cwd)), 'fleet-dsh-tmp'),
  ];
  for (const candidate of candidates) {
    const trimmed = candidate?.trim();
    if (trimmed && !isInsideOrSame(trimmed, cwd)) return path.resolve(trimmed);
  }
  return os.tmpdir();
}

/** Label used when the headless profile does not name its default model. */
export const DSH_UNKNOWN_MODEL = 'dsh-profile';

/**
 * The CLI never prints the model; it is the `agent-default-model` entry of the
 * headless profile's patch layer. Reads `provider/model` from that YAML text
 * (e.g. `tokenharbor/deepseek-v4.1-flash:free`), or null when absent.
 */
export function profileModel(yaml: string): string | null {
  const block = /-\s*id:\s*agent-default-model\b([\s\S]*?)(?=\n-\s|\n\S|$)/.exec(yaml)?.[1];
  if (!block) return null;
  const field = (name: string) => new RegExp(`^\\s+${name}:\\s*["']?([^"'\\r\\n#]+?)["']?\\s*(?:#.*)?$`, 'm').exec(block)?.[1]?.trim();
  const provider = field('provider');
  const model = field('model');
  return provider && model ? `${provider}/${model}` : model ?? null;
}

/** Model of `~/.dsh/profiles/headless`, read once per run (the user may edit the profile between runs). */
export function readHeadlessModel(): string {
  try {
    const file = path.join(process.env.DSH_HOME ?? path.join(os.homedir(), '.dsh'), 'profiles', 'headless', 'cordis.patch.yml');
    return profileModel(readFileSync(file, 'utf8')) ?? DSH_UNKNOWN_MODEL;
  } catch {
    return DSH_UNKNOWN_MODEL;
  }
}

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
 * An error event: exhausted quota/balance is its own category (with the reset
 * moment when the message names one); everything else stays system/agent.
 */
function errorEvent(code: string | undefined, text: string): Extract<FleetEvent, { kind: 'error' }> {
  if (isQuotaErrorText(text)) {
    const hint = parseQuotaResetHint(text);
    return {
      kind: 'error',
      category: 'quota',
      text,
      ...(hint?.resetAt !== undefined ? { resetAt: hint.resetAt } : {}),
      ...(hint?.resetText !== undefined ? { resetText: hint.resetText } : {}),
    };
  }
  return { kind: 'error', text, category: errorCategory(code, text) };
}

/**
 * DeepSeek Harness headless JSONL (dsh 0.2.2-rc.1):
 *   session{sessionId}                          → session
 *   tool_call{tool,input.file_path}             → file_edit (write/edit) or tool
 *   text{text}                                  → message
 *   status{phase:step_end,usage}                → usage (model lives in the profile)
 *   final{reason.kind:error,text}               → error or final message
 */
export function createDshParser(model: string = readHeadlessModel()): LineParser {
  const seenSessions = new Set<string>();
  const seenSteps = new Set<string>();
  /** `final.text` repeats the last `text` event; only emit it when it adds something. */
  let lastText: string | undefined;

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
          const input = asRecord(record.input) ?? (typeof record.arguments === 'string' ? parseJsonRecord(record.arguments) : asRecord(record.arguments));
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
        if (text !== undefined && text.length > 0) { events.push({ kind: 'message', text }); lastText = text; }
        break;
      }
      case 'status': {
        if (asString(record.phase) !== 'step_end') break;
        const usage = asRecord(record.usage);
        if (usage) {
          const event = usageFrom(usage, { input: 'inputTokens', output: 'outputTokens', cached: 'cacheReadTokens', inputExcludesCache: true });
          // Real token counts: they must add to the run totals, so never `attributionOnly`
          // (the runner skips those). The model comes from the headless profile.
          event.model = model;
          event.usageScope = 'delta';
          event.usageId = `step-${asNumber(record.turn) ?? 0}-${asNumber(record.step) ?? 0}`;
          events.push(event);
        }
        break;
      }
      case 'step_end': {
        const usage = asRecord(record.usage);
        const stepId = asString(record.stepId);
        if (!usage || !stepId || seenSteps.has(stepId)) break;
        seenSteps.add(stepId);
        const event = usageFrom(usage, { input: 'inputTokens', output: 'outputTokens', cached: 'cacheReadTokens', reasoning: 'reasoningTokens', inputExcludesCache: true });
        event.model = asString(record.model) ?? model;
        event.usageScope = 'delta'; event.usageId = stepId;
        events.push(event);
        break;
      }
      case 'interaction_required':
        events.push({ kind: 'error', category: 'agent', text: `DSH requires an interactive ${asString(record.kind) ?? 'answer'}. Open this task in the DSH terminal.` });
        break;
      case 'final': {
        const finish = asString(record.finishReason);
        const reason = asRecord(record.reason);
        if (finish && finish !== 'completed') {
          const text = asString(record.error) ?? `DeepSeek Harness ended: ${finish}`;
          events.push(errorEvent(asString(record.errorCode), text));
        } else if (reason && asString(reason.kind) === 'error') {
          const error = asRecord(reason.error);
          const code = error ? asString(error.code) : undefined;
          const text = (error ? asString(error.message) : undefined) ?? 'DeepSeek Harness error';
          events.push(errorEvent(code, text));
        } else {
          const text = asString(record.text);
          if (text !== undefined && text.length > 0 && text !== lastText) events.push({ kind: 'message', text });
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
    const launch = dshChatLaunch(i.bin);
    const tempDir = externalTempDir(i.cwd);
    return {
      cmd: launch.cmd,
      args: [
        launch.args[0]!, 'run', ...launch.args.slice(1),
        '--json',
        '--permission', 'workspace-write',
        '--approval-policy', 'never',
        '--cwd', i.cwd,
        ...i.extraArgs,
        ...(i.sessionId ? ['--session', i.sessionId] : []),
        '-',
      ],
      env: { DSH_CHAT_FLEET: '1', TMP: tempDir, TEMP: tempDir, TMPDIR: tempDir },
      stdin: i.brief,
    };
  },

  createParser(): LineParser {
    return createDshParser();
  },

  finalMessage: defaultFinalMessage,

  interactive(i): { cmd: string; args: string[] } {
    const launch = dshChatLaunch(i.bin);
    return { cmd: launch.cmd, args: [...launch.args, '--cwd', i.cwd,
      ...(i.sessionId ? ['--session', i.sessionId] : []), ...(i.model ? ['--model', i.model] : [])] };
  },
};
