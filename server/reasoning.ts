import { execFile } from 'node:child_process';
import { readFile } from 'node:fs/promises';
import { mkdirSync } from 'node:fs';
import { homedir } from 'node:os';
import path from 'node:path';
import type { AgentId } from '../shared/types.js';
import { isReasoningLevel, type ReasoningOptions } from '../shared/reasoning.js';
import { applyModelArg, configuredModel } from './adapters/metadata.js';
import { codexDefaultModel, dshDefaultModel, listAgentModels } from './model-list.js';
import { dataDir } from './paths.js';

const pending = new Map<string, Promise<ReasoningOptions>>();
const cache = new Map<string, { at: number; options: ReasoningOptions }>();
const unknown = (): ReasoningOptions => ({ levels: [], current: null, source: 'Chưa có metadata thinking cho model này; dùng mặc định CLI.' });
export async function reasoningOptions(agent: AgentId, bin: string, model?: string | null): Promise<ReasoningOptions> {
  const requested = model && model.trim() ? model : null;
  const resolved = requested ?? (agent === 'codex' ? await codexDefaultModel() : agent === 'dsh' ? await dshDefaultModel(bin) : null);
  if (agent === 'codex') {
    try {
      const home = process.env.CODEX_HOME ?? path.join(process.env.USERPROFILE ?? homedir(), '.codex');
      const data = JSON.parse(await readFile(path.join(home, 'models_cache.json'), 'utf8'));
      const row = data.models?.find((row: { slug: string }) => row.slug === resolved);
      return { levels: (row?.supported_reasoning_levels ?? []).map((row: { effort: unknown }) => row.effort).filter(isReasoningLevel),
        current: isReasoningLevel(row?.default_reasoning_level) ? row.default_reasoning_level : null, source: 'Codex models_cache.json' };
    } catch { return unknown(); }
  }
  if (agent === 'opencode') {
    // Support both installed v1 provider/variants-object and current v2 providers/variants-array.
    // Select only model metadata; credentials and provider options never leave this function.
    try {
      const file = process.env.OPENCODE_CONFIG ?? path.join(process.env.USERPROFILE ?? homedir(), '.config', 'opencode', 'opencode.json');
      const config = JSON.parse(await readFile(file, 'utf8'));
      // A #variant override needs an explicit model argument; CLI defaults can change.
      const selected = resolved;
      const slash = selected?.indexOf('/') ?? -1;
      if (selected && slash > 0) {
        const provider = selected.slice(0, slash), name = selected.slice(slash + 1).split('#')[0]!;
        const variants = (config.providers ?? config.provider)?.[provider]?.models?.[name]?.variants;
        const levels = (Array.isArray(variants) ? variants.filter(row => row.disabled !== true).map(row => row.id)
          : variants && typeof variants === 'object' ? Object.entries(variants).filter(([, value]) => (value as { disabled?: boolean })?.disabled !== true).map(([id]) => id) : []).filter(isReasoningLevel);
        if (levels.length) return { levels, current: null, source: 'OpenCode configured model variants' };
      }
    } catch { /* Missing/invalid metadata uses CLI defaults. */ }
  }
  if (!resolved || agent === 'fake') return unknown();
  if (agent === 'qodercli') {
    // Exact /effort panels from Qoder 1.1.86, checked 2026-11-14.
    // "None" is the thinking toggle; Ultracode is workflow orchestration, not an effort flag.
    const name = resolved.toLowerCase().replace(/[^a-z0-9]/g, '');
    const known: Record<string, string[]> = {
      ultimate: ['off', 'low', 'medium', 'high', 'xhigh', 'max'],
      sonus: ['off', 'low', 'medium', 'high', 'xhigh', 'max'],
      cantus: ['off', 'low', 'medium', 'high', 'xhigh', 'max'],
      qwen4maxpreview: ['off', 'low', 'high', 'xhigh'],
      qwen38max: ['off', 'low', 'medium', 'xhigh'], qwen38flash: ['off', 'low', 'medium', 'xhigh'],
      kimik31pro: ['off', 'low', 'high', 'max'], kimik28preview: ['off', 'low', 'high', 'max'],
      glm53: ['off', 'low', 'high', 'max'], glm53flash: ['off', 'high', 'max'],
      deepseekv4pro: ['off', 'high', 'max'], deepseekflash: ['off', 'low', 'high', 'max'],
      minimaxm31flash: ['off', 'low', 'medium', 'high', 'xhigh', 'max'],
    };
    if (known[name]) return { levels: known[name]!, current: null, source: 'Qoder 1.1.86 /effort · 2026-11-14' };
    // Preserve documented support for older catalog names, without guessing new aliases.
    const documented: Record<string, string[]> = { kimik3: ['low', 'high', 'max'], glm52: ['high', 'max'], deepseekv4flash: ['low', 'high', 'max'] };
    return documented[name] ? { levels: documented[name]!, current: null, source: 'docs.qoder.com/cli/model · 2026-11-14' } : unknown();
  }
  if (agent === 'opencode' || agent === 'dsh') {
    const list = await listAgentModels(agent, bin);
    const row = list.ids.find(row => row.id === resolved.split('#')[0]);
    const variants = list.ids.filter(row => row.id.startsWith(`${resolved.split('#')[0]}#`)).map(row => row.id.split('#')[1]).filter(isReasoningLevel);
    const levels = row?.reasoningLevels?.filter(isReasoningLevel) ?? variants;
    const selected = resolved.split('#')[1];
    const current = selected && levels.includes(selected) ? selected
      : row?.reasoningDefault && levels.includes(row.reasoningDefault) ? row.reasoningDefault : null;
    return levels.length ? { levels, current, source: 'CLI model catalog' } : unknown();
  }
  const key = JSON.stringify([dataDir(), agent, bin, resolved, process.env.USERPROFILE, process.env.LOCALAPPDATA]);
  const previous = cache.get(key);
  if (previous && Date.now() - previous.at < 24 * 3_600_000) return structuredClone(previous.options);
  if (pending.has(key)) return structuredClone(await pending.get(key)!);
  const cwd = path.join(dataDir(), 'status-workspaces', 'agy');
  mkdirSync(cwd, { recursive: true });
  const request = new Promise<ReasoningOptions>(resolve => {
    const child = execFile(bin, ['--model', resolved, '-p', '/effort', '--output-format', 'json', '--print-timeout', '5s'],
      { cwd, windowsHide: true, shell: false, timeout: 20_000, maxBuffer: 128_000, encoding: 'utf8' }, (error, stdout) => {
        try {
          const report = JSON.parse(stdout);
          const data = report.command?.name === 'effort' ? report.command.data : null;
          if (error || !Array.isArray(data?.available)) { resolve(unknown()); return; }
          const options = { levels: data.adjustable === true ? data.available.filter(isReasoningLevel) : [],
            current: isReasoningLevel(data.current) ? data.current : null, source: 'AGY /effort (read-only)' };
          cache.set(key, { at: Date.now(), options });
          if (cache.size > 200) cache.delete(cache.keys().next().value!);
          resolve(options);
        } catch { resolve(unknown()); }
      });
    child.stdin?.end();
  });
  pending.set(key, request);
  try { return structuredClone(await request); } finally { pending.delete(key); }
}

/** Per-run overrides only. Never edit the user's agent settings. */
export function applyReasoningArg(agent: AgentId, args: string[], effort: string | null | undefined, model: string | null): string[] {
  if (effort == null) return args;
  if (!isReasoningLevel(effort)) throw new Error('Invalid thinking level');
  const result: string[] = [];
  for (let index = 0; index < args.length; index++) {
    const arg = args[index]!;
    if (['--effort', '--reasoning-effort'].includes(arg)) { index++; continue; }
    if (/^--(?:effort|reasoning-effort)=/.test(arg)) continue;
    if (agent === 'qodercli' && ['--thinking', '--thinking-budget'].includes(arg)) { index++; continue; }
    if (agent === 'qodercli' && /^--thinking(?:-budget)?=/.test(arg)) continue;
    if (['-c', '--config'].includes(arg) && /^model_reasoning_effort\s*=/.test(args[index + 1] ?? '')) { index++; continue; }
    result.push(arg);
  }
  if (agent === 'codex') return [...result, '-c', `model_reasoning_effort="${effort}"`];
  if (agent === 'agy' || agent === 'dsh') return [...result, '--effort', effort];
  if (agent === 'qodercli') return effort === 'off' || effort === 'none'
    ? [...result, '--thinking', 'disabled']
    // "enabled" is fixed-budget mode in Qoder and requires --thinking-budget.
    // Effort-based thinking uses the CLI's model-aware mode without a token budget.
    : [...result, '--reasoning-effort', effort];
  const selectedModel = model ?? configuredModel(args);
  if (agent === 'opencode' && selectedModel) return applyModelArg(result, `${selectedModel.split('#')[0]}#${effort}`);
  throw new Error('Thinking override is not supported by this agent');
}
