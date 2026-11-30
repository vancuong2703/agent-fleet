import { execFile } from 'node:child_process';
import { readFile } from 'node:fs/promises';
import { existsSync } from 'node:fs';
import { homedir } from 'node:os';
import path from 'node:path';
import { stripVTControlCharacters } from 'node:util';
import type { DashboardAgent } from '../shared/dashboard.js';
import { isValidModelId } from './adapters/metadata.js';
import { profileModel } from './adapters/dsh.js';
import { opencodeNoMcpEnv } from './adapters/opencode.js';
import { dataDir, files } from './paths.js';
import { cleanupProcessTree } from './process.js';
import { Store } from './store.js';
import { dshChatLaunch } from './dsh-chat.js';
import { agyModelsCached, isAgyWarmEligible } from './agy-warm-worker.js';

interface ModelList { ids: { id: string; label: string; reasoningLevels?: string[]; reasoningDefault?: string }[]; verified: boolean; fetchedAt: number | null }
const cache = new Map<string, ModelList>();
const inFlight = new Map<string, Promise<ModelList>>();
const CACHE_MS = 24 * 60 * 60_000;

/** Only root scalar model settings count; profiles are not the CLI default. */
export async function codexDefaultModel(): Promise<string | null> {
  const directory = process.env.CODEX_HOME ?? path.join(process.env.USERPROFILE ?? homedir(), '.codex');
  try {
    const toml = await readFile(path.join(directory, 'config.toml'), 'utf8');
    let model: string | null = null;
    for (const line of toml.replace(/^\uFEFF/, '').split(/\r?\n/)) {
      if (/^\s*\[/.test(line)) break;
      const match = /^\s*(?:model|"model"|'model')\s*=\s*("(?:[^"\\]|\\.)*"|'[^']*')\s*(?:#.*)?$/.exec(line);
      if (!match) continue;
      const id: unknown = match[1]!.startsWith('"') ? JSON.parse(match[1]!) : match[1]!.slice(1, -1);
      if (typeof id === 'string' && isValidModelId(id)) model = id;
    }
    return model;
  } catch { return null; }
}

/** Picker models from Codex's own `models_cache.json` (what the Codex CLI fetched); hidden entries are skipped. */
export async function codexCachedModels(): Promise<{ id: string; label: string }[]> {
  const directory = process.env.CODEX_HOME ?? path.join(process.env.USERPROFILE ?? homedir(), '.codex');
  try {
    const raw: unknown = JSON.parse((await readFile(path.join(directory, 'models_cache.json'), 'utf8')).replace(/^﻿/, ''));
    const models = raw && typeof raw === 'object' ? (raw as { models?: unknown }).models : undefined;
    if (!Array.isArray(models)) return [];
    const rows: { id: string; label: string }[] = [];
    for (const entry of models) {
      if (!entry || typeof entry !== 'object') continue;
      const { slug, display_name: name, visibility } = entry as { slug?: unknown; display_name?: unknown; visibility?: unknown };
      if (typeof slug !== 'string' || !isValidModelId(slug) || (visibility !== undefined && visibility !== 'list')) continue;
      rows.push({ id: slug, label: typeof name === 'string' && name.trim() ? name.trim() : slug });
    }
    return rows;
  } catch { return []; }
}

/** Curated DSH routes shown only when the bundled CLI cannot list models (e.g. a clean install). */
const DSH_FALLBACK_MODELS: { id: string; label: string }[] = [
  { id: 'tokenharbor/deepseek-v4.1-flash:free', label: 'DeepSeek V4.1 Flash (free)' },
  { id: 'tokenharbor/deepseek-v4.1-flash-1017', label: 'DeepSeek V4.1 Flash 1017' },
  { id: 'deepseek-official/deepseek-flash', label: 'DeepSeek Flash' },
  { id: 'deepseek-account/deepseek-pro', label: 'DeepSeek Pro' },
];

/** Headless-profile default first, else the first catalog route; null only when neither exists. */
export async function dshDefaultModel(bin?: string): Promise<string | null> {
  try {
    const file = path.join(process.env.DSH_HOME ?? path.join(homedir(), '.dsh'), 'profiles', 'headless', 'cordis.patch.yml');
    const model = profileModel(await readFile(file, 'utf8'));
    if (model) return model;
  } catch { /* An unconfigured profile falls back to the discovered catalog. */ }
  const list = await listAgentModels('dsh', bin ?? '');
  return list.ids[0]?.id ?? null;
}

export async function listAgentModels(agent: DashboardAgent, bin: string, opts: { refresh?: boolean; now?: number } = {}): Promise<ModelList> {
  const now = opts.now ?? Date.now();
  const key = JSON.stringify([dataDir(), agent, bin, agent === 'codex' ? process.env.CODEX_HOME ?? process.env.USERPROFILE ?? homedir() : agent === 'dsh' ? process.env.DSH_HOME ?? process.env.USERPROFILE ?? homedir() : '']);
  const previous = cache.get(key);
  if (!opts.refresh && previous?.verified && previous.fetchedAt !== null && now >= previous.fetchedAt && now - previous.fetchedAt < CACHE_MS) return structuredClone(previous);
  const pending = inFlight.get(key);
  if (pending) return structuredClone(await pending);
  const fetch = async (): Promise<ModelList> => {
    try {
      const ids: ModelList['ids'] = [];
      const add = (id: string, label = id) => {
        if (isValidModelId(id) && !ids.some(row => row.id === id)) ids.push({ id, label });
      };
      if (agent === 'codex') {
        const model = await codexDefaultModel();
        if (model) add(model);
        for (const row of await codexCachedModels()) add(row.id, row.label);
        if (existsSync(files.db())) {
          const store = new Store(files.db());
          try { for (const row of store.listModelUsage({ agent })) if (row.model !== 'unknown') add(row.model); }
          finally { store.close(); }
        }
      } else {
        let stdout: string;
        if (agent === 'agy' && isAgyWarmEligible(bin)) {
          const probe = await agyModelsCached(bin, dataDir(), { forceRefresh: Boolean(opts.refresh), maxAgeMs: CACHE_MS, now });
          if (!probe.ok) throw new Error(probe.stderr || 'Failed to list AGY models');
          stdout = probe.stdout;
        } else {
          const launch = agent === 'dsh' ? dshChatLaunch(bin) : { cmd: bin, args: [] };
          const args = agent === 'dsh' ? [launch.args[0]!, 'models', ...launch.args.slice(1), '--json'] : agent === 'qodercli' ? ['--list-models'] : ['models'];
          const env = agent === 'opencode' ? opencodeNoMcpEnv() : agent === 'dsh' ? { DSH_CHAT_FLEET: '1' } : undefined;
          const startedAt = Date.now();
          let pid: number | undefined;
          stdout = await new Promise<string>((resolve, reject) => {
            if (!bin) { reject(new Error('Missing executable')); return; }
            const child = execFile(launch.cmd, args, { timeout: agent === 'dsh' ? 50_000 : 20_000, shell: false, windowsHide: true, encoding: 'utf8', maxBuffer: 4 * 1024 * 1024, killSignal: 'SIGKILL',
              ...(env ? { env: { ...process.env, ...env } } : {}),
            }, (error, stdout) => {
              if (error) reject(error); else resolve(String(stdout));
            });
            pid = child.pid;
          }).finally(async () => {
            if (agent === 'opencode' && pid !== undefined) await cleanupProcessTree(pid, startedAt);
          });
        }
        if (agent === 'dsh') {
          const result = JSON.parse(stdout) as { items?: { id?: unknown; label?: unknown; reasoningLevels?: unknown; reasoningDefault?: unknown }[]; warning?: unknown };
          if (!Array.isArray(result.items)) throw new Error('Invalid DSH model catalog');
          for (const row of result.items) if (typeof row.id === 'string') {
            add(row.id, typeof row.label === 'string' ? row.label : row.id);
            const added = ids.find(item => item.id === row.id);
            if (added && Array.isArray(row.reasoningLevels)) added.reasoningLevels = row.reasoningLevels.filter((level): level is string => typeof level === 'string' && /^[a-z]+$/.test(level));
            if (added && typeof row.reasoningDefault === 'string' && added.reasoningLevels?.includes(row.reasoningDefault)) added.reasoningDefault = row.reasoningDefault;
          }
          // Partial provider failures must not make an incomplete list authoritative.
          if (result.warning) {
            const partial = { ids, verified: false, fetchedAt: now };
            cache.set(key, partial); return partial;
          }
        } else for (const raw of stripVTControlCharacters(stdout).split(/\r?\n/)) {
          const line = raw.replace(/^\s*(?:[-*•]|\d+[.)])\s+/, '').trim();
          if (!line) continue;
          const [id, ...label] = line.split('\t');
          if (agent === 'opencode' && !id!.includes('/')) continue;
          if (/^(?:id|name|models?|available|usage|context|price|credit)$/i.test(id!)) continue;
          add(id!.trim(), label.join('\t').trim() || id!.trim());
        }
      }
      if (!ids.length) throw new Error('No models listed');
      const result = { ids, verified: true, fetchedAt: now };
      cache.set(key, result);
      return result;
    } catch {
      const stale = previous?.ids ?? [];
      const ids = agent === 'dsh' && stale.length === 0 ? DSH_FALLBACK_MODELS.map(row => ({ ...row })) : stale;
      const result = { ids, verified: false, fetchedAt: previous?.fetchedAt ?? null };
      cache.set(key, result);
      return result;
    }
  };
  const request = fetch();
  inFlight.set(key, request);
  try { return structuredClone(await request); }
  finally { inFlight.delete(key); }
}
