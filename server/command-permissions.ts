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

/** Escape text for AGY `command(regex:...)` rules (Go RE2 syntax). */
export function escapeRe2(text: string): string {
  return text.replace(/[\\^$.|?*+()[\]{}]/g, (ch) => `\\${ch}`);
}

/** A Windows path as RE2, accepting `\` or `/` separators and any letter case. */
function pathRe2(dir: string): string {
  const parts = path.win32.resolve(dir).replace(/[\\/]+$/, '').split(/[\\/]+/).map(escapeRe2);
  return `(?i:${parts.join('[\\\\/]')})`;
}

/**
 * Optional `Set-Location '<worktree>'; ` prefix. AGY headless may start
 * run_command shells outside the worktree (seen as C:\ under secondary
 * accounts), so Fleet's brief tells the agent to prefix every command and each
 * allow rule accepts the command with or without that prefix.
 */
export function agyCwdPrefixRe2(cwd: string): string {
  return `(?:(?:Set-Location|Push-Location|sl|cd)(?: -LiteralPath| -Path)? ['"]?${pathRe2(cwd)}[\\\\/]?['"]?\\s*;\\s*)?`;
}

/** The exact prefix Fleet asks AGY to put before every shell command. */
export function agyCwdPrefix(cwd: string): string {
  return `Set-Location -LiteralPath '${path.win32.resolve(cwd).replaceAll("'", "''")}'; `;
}

/** Argument tail without chaining, redirection, subexpressions or script blocks. */
const SAFE_ARGS = '(?: [^;&|<>`$(){}\\r\\n]*)?';
const PS_READ = `(?:Get-Location|Test-Path|Get-ChildItem|Get-Content|Get-Item|Resolve-Path|Select-String|Select-Object|Measure-Object|Format-List|Format-Table)${SAFE_ARGS}`;
const GIT_READ = `git (?:status|diff|log|show|rev-parse|ls-files|branch --show-current)${SAFE_ARGS}`;
/** One path segment that can never be `.` or `..`. */
const SEGMENT = '[\\w@][\\w@.-]*';

function repoScripts(dir: string): string[] {
  try {
    const pkg = JSON.parse(readFileSync(path.win32.join(dir, 'package.json'), 'utf8').replace(/^\uFEFF/, '')) as { scripts?: unknown };
    if (!pkg.scripts || typeof pkg.scripts !== 'object') return [];
    return Object.keys(pkg.scripts).filter((name) => /^[\w:.@/-]+$/.test(name));
  } catch {
    return [];
  }
}

/**
 * Default `check-only` commands for AGY: read-only PowerShell and git, `node`
 * on a script inside the worktree or the main repo's node_modules, and
 * `npm run <script>` for the repo's own scripts. Each accepts the cwd prefix.
 */
export function agyDefaultCommandRules(cwd: string, repoPath?: string): string[] {
  const prefix = agyCwdPrefixRe2(cwd);
  const relScript = `(?:\\.[\\\\/])?(?:${SEGMENT}[\\\\/])*${SEGMENT}\\.(?:m?js|cjs)`;
  const roots = [pathRe2(cwd), ...(repoPath ? [`${pathRe2(repoPath)}[\\\\/]node_modules`] : [])];
  const absScript = `['"]?(?:${roots.join('|')})(?:[\\\\/]${SEGMENT})+['"]?`;
  const rules = [
    `command(regex:^${prefix}${PS_READ}(?:\\s*[;|]\\s*(?:${PS_READ}|${GIT_READ}))*$)`,
    `command(regex:^${prefix}${GIT_READ}(?:\\s*[;|]\\s*(?:${PS_READ}|${GIT_READ}))*$)`,
    `command(regex:^${prefix}node (?:${relScript}|${absScript})${SAFE_ARGS}$)`,
  ];
  const scripts = [...new Set([...repoScripts(cwd), ...(repoPath ? repoScripts(repoPath) : [])])];
  if (scripts.length > 0) {
    rules.push(`command(regex:^${prefix}npm run (?:${scripts.map(escapeRe2).join('|')})${SAFE_ARGS}$)`);
  }
  return rules;
}

/** AGY's allow rules are session settings, never written to global settings.
 * read_file(directory) covers descendants without a glob suffix.
 * https://antigravity.google/docs/permissions?tab=cli
 */
export function agyCommandArgs(args: string[], options: CommandOptions, checkCmd: string | null, cwd: string, repoPath?: string, allowedReadDirs?: readonly string[]): { args: string[]; rules: string[] } {
  validateCommandOptions(options);
  const policy = options.commandPolicy ?? 'ask';
  const explicit = [...new Set([checkCmd, ...(options.allowedCommands ?? [])].filter((value): value is string => Boolean(value?.trim())))];
  // An entry that already is a rule body (`regex:...`) is passed through as-is.
  const explicitRules = explicit.flatMap((command) => command.startsWith('regex:')
    ? [`command(${command})`]
    : [`command(${command})`, `command(regex:^${agyCwdPrefixRe2(cwd)}${escapeRe2(command)}$)`]);
  const commandRules = policy === 'ask' ? [] : policy === 'auto' ? ['command(*)']
    : [...new Set([...explicitRules, ...agyDefaultCommandRules(cwd, repoPath)])];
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
