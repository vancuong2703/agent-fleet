import { describe, expect, test } from 'vitest';
import { agyCommandArgs, dshCommandArgs, hasDshFullAccess, validateAllowedReadDirs, validateCommandOptions } from '../../server/command-permissions.js';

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
    expect(result.rules).toEqual(['command(node check.cjs)','command(npm test)']);
    expect(result.rules).not.toContain('command(*)');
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