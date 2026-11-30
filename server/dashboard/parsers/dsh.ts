import { existsSync, readFileSync } from 'node:fs';
import { homedir } from 'node:os';
import path from 'node:path';
import { profileModel } from '../../adapters/dsh.js';
import type { CommandProbeResult } from '../../dashboard.js';
import { createParseContext, type ParsedCliStatus, type DashboardEnrichment, type DashboardEnrichmentContext } from './common.js';

/**
 * dsh only gets a version probe: account, model and quota live in the desktop
 * profile (~/.dsh/profiles/headless), and no read-only CLI command exposes them.
 */
export function parseDshStatus(results: CommandProbeResult[], redact: (text: string) => string): ParsedCliStatus {
  const { result } = createParseContext(results, redact);
  return result;
}

/** Reads the headless profile patch file safely without spawning CLI commands. */
export async function enrichDsh(_context: DashboardEnrichmentContext): Promise<DashboardEnrichment> {
  try {
    const file = path.join(process.env.DSH_HOME ?? path.join(homedir(), '.dsh'), 'profiles', 'headless', 'cordis.patch.yml');
    if (!existsSync(file)) return {};
    const content = readFileSync(file, 'utf8');
    if (content.length > 256_000) return {};
    const model = profileModel(content);
    if (!model || /[\r\n\u0000-\u001f]|eyJ|sk-/i.test(model)) return {};
    return { currentModel: { id: model, label: model } };
  } catch {
    return {};
  }
}