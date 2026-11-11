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

export async function enrichDsh(_context: DashboardEnrichmentContext): Promise<DashboardEnrichment> {
  return {};
}