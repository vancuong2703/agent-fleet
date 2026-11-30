import { describe, expect, test } from 'vitest';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { agyCommandArgs, agyCwdPrefix, agyDefaultCommandRules, dshCommandArgs, hasDshFullAccess, validateAllowedReadDirs, validateCommandOptions } from '../../server/command-permissions.js';

/** AGY evaluates `command(regex:...)` with RE2; the subset Fleet emits also runs in JS. */
function allowedBy(rules: string[], command: string): boolean {
  return rules.some((rule) => {
    const body = /^command\((.*)\)$/s.exec(rule)?.[1];
    if (!body) return false;
    return body.startsWith('regex:') ? new RegExp(body.slice(6)).test(command) : command === body || command.startsWith(`${body} `);
  });
}

describe('AGY default check-only commands', () => {
  const wt = 'C:\\Users\\someone\\AppData\\Local\\AgentFleetDesktop\\worktrees\\app\\t-abc';
  const repo = mkdtempSync(path.join(tmpdir(), 'fleet-perm-repo-'));
  writeFileSync(path.join(repo, 'package.json'), JSON.stringify({ scripts: { test: 'vitest', 'test:e2e': 'playwright test' } }));
  const repoFwd = repo.replaceAll('\\', '/');
  const rules = agyDefaultCommandRules(wt, repo);
  const prefix = agyCwdPrefix(wt);

  test.each([
    'Get-Location',
    'Get-Location; Test-Path .fleet/probe.json; Get-ChildItem -Force .fleet -ErrorAction SilentlyContinue',
    'Get-Content package.json | Select-Object -First 20',
    `${prefix}git status --short`,
    'git diff --stat',
    'git log --oneline -5',
    `${prefix}node ${repoFwd}/node_modules/vitest/vitest.mjs run --root packages/daemon tests/engine`,
    `node "${wt}\\scripts\\check.mjs"`,
    'node scripts/build.mjs --fast',
    `${prefix}npm run test:e2e`,
    'npm run test -- --run',
    `Set-Location -LiteralPath '${wt.replaceAll('\\', '/')}'; Get-ChildItem`,
  ])('allows %s', (command) => {
    expect(allowedBy(rules, command)).toBe(true);
  });

  test.each([
    'Remove-Item -Recurse .',
    'Get-ChildItem; Remove-Item x',
    'Get-Content a > b.txt',
    'Get-ChildItem $(Remove-Item x)',
    'git push origin main',
    'git commit -m x',
    'node -e "require(\'fs\').rmSync(\'.\')"',
    'node ../../outside.js',
    'node C:/Windows/evil.js',
    'npm install left-pad',
    'npm run deploy',
    "Set-Location -LiteralPath 'C:\\other'; Get-ChildItem",
  ])('denies %s', (command) => {
    expect(allowedBy(rules, command)).toBe(false);
  });

  test('explicit commands are also allowed behind the worktree prefix only', () => {
    const result = agyCommandArgs([], { commandPolicy: 'check-only', allowedCommands: ['node -e "x()"'] }, null, wt);
    expect(allowedBy(result.rules, 'node -e "x()"')).toBe(true);
    expect(allowedBy(result.rules, `${prefix}node -e "x()"`)).toBe(true);
    expect(allowedBy(result.rules, `Set-Location 'C:\\elsewhere'; node -e "x()"`)).toBe(false);
    rmSync(repo, { recursive: true, force: true });
  });
});

describe('AGY per-run command approval', () => {
  test('ask permits reading the plan repository without granting commands or writes', () => {
    const result = agyCommandArgs(['--settings', JSON.stringify({ permissions: { deny: ['read_file(secret)'] } })], {}, null, 'C:\\worktree', 'C:\\main repo');
    expect(result.rules).toEqual(['read_file(C:/main repo)']);
    expect(JSON.parse(result.args.at(-1)!)).toEqual({ permissions: { allow: result.rules, deny: ['read_file(secret)'] } });
  });
  test('ask preserves settings and does not grant command permissions', () => {
    const args = ['--model', 'fast', '--settings', '{"theme":"dark"}'];
    expect(agyCommandArgs(args, {}, 'npm test', 'C:\\worktree')).toEqual({ args, rules: [] });
  });
  test('auto grants terminal commands only through session settings and preserves other rules', () => {
    const original = JSON.stringify({ theme: 'dark', permissions: { allow: ['read_file(*)'], deny: ['command(forbidden)'] } });
    const result = agyCommandArgs(['--model','fast','--settings',original], {commandPolicy:'auto'}, null, 'C:\\worktree');
    expect(result.args.slice(0,2)).toEqual(['--model','fast']);
    const settings = JSON.parse(result.args.at(-1)!);
    expect(settings).toEqual({theme:'dark',permissions:{allow:['read_file(*)','command(*)'],deny:['command(forbidden)']}});
    expect(result.args).not.toContain('--dangerously-skip-permissions');
    expect(JSON.parse(original).permissions.allow).toEqual(['read_file(*)']);
  });
  test('check-only allows explicit checks, deduplicates commands and never grants wildcard', () => {
    const result=agyCommandArgs([], {commandPolicy:'check-only',allowedCommands:['node check.cjs','npm test']}, 'node check.cjs', 'C:\\worktree');
    const exact = result.rules.filter((rule) => !rule.startsWith('command(regex:'));
    expect(exact).toEqual(['command(node check.cjs)','command(npm test)']);
    expect(result.rules.filter((rule) => rule === 'command(node check.cjs)')).toHaveLength(1);
    expect(result.rules).not.toContain('command(*)');
  });
  test('check-only with empty allowedCommands still grants checkCmd plus the safe defaults', () => {
    const result = agyCommandArgs([], { commandPolicy: 'check-only' }, 'npm test', 'C:\\wt');
    expect(result.rules[0]).toBe('command(npm test)');
    expect(result.rules).toEqual(expect.arrayContaining(agyDefaultCommandRules('C:\\wt')));
    expect(JSON.parse(result.args.at(-1)!)).toEqual({ permissions: { allow: result.rules } });
  });
  test('rejects invalid policies, multiline commands and oversized allow lists', () => {
    expect(()=>validateCommandOptions({commandPolicy:'invalid' as never})).toThrow();
    expect(()=>validateCommandOptions({allowedCommands:['node check.cjs\nother']})).toThrow();
    expect(()=>validateCommandOptions({allowedCommands:Array(65).fill('node check.cjs')})).toThrow();
  });
});

describe('AGY allowed read directories', () => {
  test('grants read_file rules for every extra directory next to the plan repository', () => {
    const result = agyCommandArgs(['--settings', '{}'], {}, null, 'C:\\worktree', 'C:\\main repo', ['C:\\shared docs', 'D:\\datasets']);
    expect(result.rules).toEqual([
      'read_file(C:/main repo)',
      'read_file(C:/shared docs)',
      'read_file(D:/datasets)',
    ]);
    expect(JSON.parse(result.args.at(-1)!)).toEqual({ permissions: { allow: result.rules } });
  });

  test('deduplicates directories that resolve to the same POSIX path', () => {
    const result = agyCommandArgs([], {}, null, 'C:\\worktree', 'C:\\main repo', ['C:/main repo', 'C:\\shared', 'C:\\shared']);
    expect(result.rules).toEqual(['read_file(C:/main repo)', 'read_file(C:/shared)']);
  });

  test('reads the directories from the run options when no explicit list is passed', () => {
    const result = agyCommandArgs(['--model', 'fast'], { allowedReadDirs: ['C:\\notes'] }, null, 'C:\\worktree');
    expect(result.rules).toEqual(['read_file(C:/notes)']);
    expect(JSON.parse(result.args.at(-1)!)).toEqual({ permissions: { allow: ['read_file(C:/notes)'] } });
  });

  test('adds read rules without granting commands in ask mode', () => {
    const result = agyCommandArgs([], {}, 'npm test', 'C:\\worktree', undefined, ['C:\\shared']);
    expect(result.rules).toEqual(['read_file(C:/shared)']);
  });

  test('validateAllowedReadDirs trims and deduplicates entries', () => {
    expect(validateAllowedReadDirs(undefined)).toEqual([]);
    expect(validateAllowedReadDirs([' C:\\a ', 'C:\\a', 'C:\\b'])).toEqual(['C:\\a', 'C:\\b']);
  });

  test('validateAllowedReadDirs rejects empty, control characters and rule-breaking characters', () => {
    for (const dirs of [[''], ['   '], ['C:\\a\0b'], ['C:\\a\nb'], ['C:\\a\rb'], ['C:\\a(b)'], ['C:\\a[b]'], [42], 'C:\\a', Array(65).fill('C:\\a')]) {
      expect(() => validateAllowedReadDirs(dirs as never), JSON.stringify(dirs)).toThrow();
    }
  });

  test('validateCommandOptions checks allowedReadDirs too', () => {
    expect(() => validateCommandOptions({ allowedReadDirs: ['C:\\a\nb'] })).toThrow();
    expect(() => validateCommandOptions({ allowedReadDirs: ['C:\\fine'] })).not.toThrow();
  });
});

describe('DSH command approval and permission flags', () => {
  test('dshCommandArgs appends --permission danger-full-access when commandPolicy is auto', () => {
    const result = dshCommandArgs(['--model', 'fast'], { commandPolicy: 'auto' });
    expect(result).toEqual({
      args: ['--model', 'fast', '--permission', 'danger-full-access'],
      rules: ['danger-full-access'],
    });
  });

  test('dshCommandArgs returns unmodified args and empty rules when commandPolicy is ask or undefined', () => {
    const args = ['--model', 'fast'];
    expect(dshCommandArgs(args, { commandPolicy: 'ask' })).toEqual({ args, rules: [] });
    expect(dshCommandArgs(args, {})).toEqual({ args, rules: [] });
  });

  test('hasDshFullAccess evaluates whether the last --permission flag is danger-full-access', () => {
    expect(hasDshFullAccess([])).toBe(false);
    expect(hasDshFullAccess(['--json', '--cwd', 'C:\\wt'])).toBe(false);
    expect(hasDshFullAccess(['--permission', 'workspace-write'])).toBe(false);
    expect(hasDshFullAccess(['--permission=workspace-write'])).toBe(false);
    expect(hasDshFullAccess(['--permission', 'danger-full-access'])).toBe(true);
    expect(hasDshFullAccess(['--permission=danger-full-access'])).toBe(true);
    expect(hasDshFullAccess(['--permission', 'danger-full-access', '--permission', 'workspace-write'])).toBe(false);
    expect(hasDshFullAccess(['--permission', 'danger-full-access', '--permission=workspace-write'])).toBe(false);
    expect(hasDshFullAccess(['--permission', 'workspace-write', '--permission', 'danger-full-access'])).toBe(true);
    expect(hasDshFullAccess(['--permission=workspace-write', '--permission=danger-full-access'])).toBe(true);
    expect(hasDshFullAccess(['--permission', 'workspace-write', '--other', 'value', '--permission', 'danger-full-access'])).toBe(true);
    expect(hasDshFullAccess(['--permission'])).toBe(false);
  });
});