import { execFile } from 'node:child_process';
import { mkdirSync } from 'node:fs';
import path from 'node:path';
import type { CommandProbeResult } from './dashboard.js';
import { dataDir } from './paths.js';
import { AGY_AUTH_REQUIRED, agyVersionCached, checkAgyWarm, isAgyWarmEligible, runAgyConptyPrint } from './agy-warm-worker.js';

export { AGY_AUTH_REQUIRED };
const AUTH_REQUIRED = /authentication required|waiting for authentication|you are not logged|not logged in|please log in|login required/i;
export function agyVersion(bin: string, directory?: string): Promise<string> {
  if (isAgyWarmEligible(bin)) {
    return agyVersionCached(bin, directory ?? dataDir());
  }
  return new Promise(resolve => {
    const child = execFile(bin, ['--version'], { windowsHide: true, shell: false, timeout: 2000, encoding: 'utf8', maxBuffer: 64000 }, (error, stdout) => resolve(error ? '' : String(stdout).trim()));
    child.stdin?.end();
  });
}
/** The installed 1.5.8 exposes local usageReport/creditsReport in print mode.
 * Older builds may treat slash text differently, so never send them a prompt. */
export function supportsAgyReports(version: string): boolean {
  const match = /\b(\d+)\.(\d+)\.(\d+)\b/.exec(version);
  return !!match && (Number(match[1]) > 1 || Number(match[1]) === 1 && (Number(match[2]) > 5 || Number(match[2]) === 5 && Number(match[3]) >= 8));
}

function report(bin: string, command: '/usage' | '/credits', cwd: string): Promise<CommandProbeResult> {
  const args = ['-p', command, '--output-format', 'text', '--print-timeout', '5s'];
  const label = `${path.basename(bin)} ${args.join(' ')}`;
  return new Promise(resolve => {
    let authRequired = false, inspected = '';
    // --print-timeout bounds the report, not AGY's cold startup (observed 8–10s).
    const child = execFile(bin, args, { cwd, windowsHide: true, shell: false, timeout: 20000, encoding: 'utf8', maxBuffer: 1024 * 1024 }, (error, stdout, stderr) => {
      if (authRequired || AUTH_REQUIRED.test(String(stdout ?? '') + String(stderr ?? ''))) { resolve({ command: label, kind: 'status', ok: false, exitCode: null, stdout: '', stderr: AGY_AUTH_REQUIRED }); return; }
      const text = String(stdout ?? '');
      resolve({ command: label, kind: 'status', ok: !error && !!text.trim(), exitCode: error ? typeof error.code === 'number' ? error.code : null : 0,
        stdout: text.slice(0, 64000), stderr: error ? `AGY report unavailable: ${error.killed ? 'timed out' : 'command failed'}.` : text.trim() ? '' : 'AGY returned an empty report.' });
    });
    const inspect = (chunk: Buffer | string) => {
      inspected = (inspected + chunk.toString()).slice(-4000);
      if (!authRequired && AUTH_REQUIRED.test(inspected)) {
        authRequired = true;
        // A status check must not continue into OAuth or wait for user input.
        child.kill();
      }
    };
    child.stdout?.on('data', inspect); child.stderr?.on('data', inspect);
    child.stdin?.end();
  });
}

async function runConptyJsonReports(bin: string, cwd: string, usageOnly?: boolean): Promise<CommandProbeResult[]> {
  const usage = await runAgyConptyPrint(bin, ['-p', '/usage', '--output-format', 'json', '--print-timeout', '5s'], { cwd, cols: 4096, rows: 24 });
  if (!usage.ok || usageOnly) return [usage];
  return [usage, await runAgyConptyPrint(bin, ['-p', '/credits', '--output-format', 'json', '--print-timeout', '5s'], { cwd, cols: 4096, rows: 24 })];
}

export async function agyStatusReports(bin: string, directory: string, version: string, options: { usageOnly?: boolean; highPrecisionJson?: boolean } = {}): Promise<CommandProbeResult[]> {
  if (!supportsAgyReports(version)) return [{ command: 'AGY print status', kind: 'status', ok: false, exitCode: null, stdout: '', stderr: 'Fast AGY reports require CLI 1.5.8 or newer. No interactive terminal was opened.' }];
  const cwd = path.join(directory, 'status-workspaces', 'agy');
  mkdirSync(cwd, { recursive: true });
  if (!isAgyWarmEligible(bin)) {
    const usage = await report(bin, '/usage', cwd);
    if (!usage.ok || options.usageOnly) return [usage];
    return [usage, await report(bin, '/credits', cwd)];
  }
  if (options.highPrecisionJson || options.usageOnly) {
    return runConptyJsonReports(bin, cwd, options.usageOnly);
  }
  try {
    const rows = await checkAgyWarm(bin, directory, { includeCredits: true });
    if (rows.some(row => row.stderr.includes(AGY_AUTH_REQUIRED)) || rows.every(row => row.ok)) return rows;
  } catch {
    // Fall back to ConPTY JSON reports when the warm worker fails unexpectedly.
  }
  return runConptyJsonReports(bin, cwd, false);
}
