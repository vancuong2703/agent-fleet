import { readFileSync } from 'node:fs';
import path from 'node:path';
import type { CommandPolicy } from '../shared/types.js';

export interface CommandOptions { commandPolicy?: CommandPolicy; allowedCommands?: string[]; allowedReadDirs?: string[] }

const MAX_RULES = 64;
const MAX_RULE_LENGTH = 2_000;
/** Rule syntax is `read_file(<path>)`, so these characters would break the rule. */
const FORBIDDEN_RULE_CHARS = /[\r\n\0()[\]]/;

export function validateCommandOptions(options: CommandOptions): void {
  if (options.commandPolicy !== undefined && !['ask', 'check-only', 'auto'].includes(options.commandPolicy)) throw new Error('Invalid command policy');
  if (options.allowedCommands !== undefined && (!Array.isArray(options.allowedCommands) || options.allowedCommands.length > MAX_RULES
    || options.allowedCommands.some(command => typeof command !== 'string' || !command.trim() || command.length > MAX_RULE_LENGTH || /[\r\n\0]/.test(command)))) {
    throw new Error('Allowed commands must be up to 64 nonempty single-line commands');
  }
  if (options.allowedReadDirs !== undefined) validateAllowedReadDirs(options.allowedReadDirs);
}

/**
 * Validate the extra read-only directories an AGY run may touch and return them
 * trimmed and deduplicated. Directory entries become `read_file(<dir>)` rules,
 * so empty values and rule-breaking characters are rejected up front.
 */
export function validateAllowedReadDirs(dirs: unknown): string[] {
  if (dirs === undefined || dirs === null) return [];
  if (!Array.isArray(dirs)) throw new Error('Allowed read directories must be a list of paths');
  if (dirs.length > MAX_RULES) throw new Error('Allowed read directories must be up to 64 paths');
  const allowed: string[] = [];
  for (const dir of dirs) {
    if (typeof dir !== 'string' || !dir.trim() || dir.length > MAX_RULE_LENGTH || FORBIDDEN_RULE_CHARS.test(dir)) {
      throw new Error('Allowed read directories must be up to 64 nonempty single-line paths');
    }
    allowed.push(dir.trim());
  }
  return [...new Set(allowed)];
}

/** `C:\main repo` → `C:/main repo`, the POSIX form AGY rules expect. */
function rulePath(cwd: string, value: string): string {
  return path.win32.resolve(cwd, value).replaceAll('\\', '/');
}

/** AGY's allow rules are session settings, never written to global settings.
 * read_file(directory) covers descendants without a glob suffix.
 * https://antigravity.google/docs/permissions?tab=cli
 */
export function agyCommandArgs(args: string[], options: CommandOptions, checkCmd: string | null, cwd: string, repoPath?: string, allowedReadDirs?: readonly string[]): { args: string[]; rules: string[] } {
  validateCommandOptions(options);
  const policy = options.commandPolicy ?? 'ask';
  const commandRules = policy === 'ask' ? [] : policy === 'auto' ? ['command(*)'] : [...new Set([checkCmd, ...(options.allowedCommands ?? [])]
    .filter((value): value is string => Boolean(value?.trim())).map(command => `command(${command})`))];
  const extraReadDirs = validateAllowedReadDirs(allowedReadDirs ?? options.allowedReadDirs ?? []);
  const readDirRules = [...new Set([...(repoPath ? [repoPath] : []), ...extraReadDirs].map(dir => `read_file(${rulePath(cwd, dir)})`))];
  const rules = [...readDirRules, ...commandRules];
  if (!rules.length) return { args: args.slice(), rules };
  let settings: Record<string, unknown> = {};
  const remaining: string[] = [];
  for (let index = 0; index < args.length; index++) {
    const arg = args[index]!;
    let value: string | undefined;
    if (arg === '--settings') { value = args[++index]; if (!value) throw new Error('AGY --settings needs a value'); }
    else if (arg.startsWith('--settings=')) value = arg.slice(11);
    else { remaining.push(arg); continue; }
    const json: unknown = JSON.parse(value.trim().startsWith('{') ? value : readFileSync(path.win32.resolve(cwd, value), 'utf8').replace(/^\uFEFF/, ''));
    if (!json || typeof json !== 'object' || Array.isArray(json)) throw new Error('AGY settings must be a JSON object');
    settings = { ...settings, ...json };
  }
  const rawPermissions = settings.permissions;
  const permissions = rawPermissions && typeof rawPermissions === 'object' && !Array.isArray(rawPermissions)
    ? rawPermissions as Record<string, unknown> : {};
  const existing = Array.isArray(permissions.allow) ? permissions.allow.filter((value): value is string => typeof value === 'string') : [];
  settings.permissions = { ...permissions, allow: [...new Set([...existing, ...rules])] };
  return { args: [...remaining, '--settings', JSON.stringify(settings)], rules };
}

/**
 * Appends `--permission danger-full-access` to DSH arguments when the command policy is auto.
 */
export function dshCommandArgs(args: string[], options: Pick<CommandOptions, 'commandPolicy'>): { args: string[]; rules: string[] } {
  if ((options.commandPolicy ?? 'ask') === 'auto') {
    return { args: [...args, '--permission', 'danger-full-access'], rules: ['danger-full-access'] };
  }
  return { args, rules: [] };
}

/**
 * Returns true iff the last `--permission` option value equals 'danger-full-access'.
 * Handles both `'--permission', value` and `'--permission=value'`.
 */
export function hasDshFullAccess(args: readonly string[]): boolean {
  let lastPermission: string | undefined;
  for (let index = 0; index < args.length; index++) {
    const arg = args[index]!;
    if (arg === '--permission') {
      if (index + 1 < args.length) {
        lastPermission = args[++index];
      }
    } else if (arg.startsWith('--permission=')) {
      lastPermission = arg.slice(13);
    }
  }
  return lastPermission === 'danger-full-access';
}
