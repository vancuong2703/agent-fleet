import { afterEach, beforeEach, describe, expect, test } from 'vitest';
import { existsSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { homedir, tmpdir } from 'node:os';
import path from 'node:path';

import { dataDir, files } from '../../server/paths.js';
import { newId, slugify } from '../../server/ids.js';
import { getConfigWarnings, loadConfig, readOrCreateToken } from '../../server/config.js';
import { Store } from '../../server/store.js';

let savedDataDir: string | undefined;
let savedLocalAppData: string | undefined;

beforeEach(() => {
  savedDataDir = process.env.FLEET_DATA_DIR;
  savedLocalAppData = process.env.LOCALAPPDATA;
});

afterEach(() => {
  if (savedDataDir === undefined) delete process.env.FLEET_DATA_DIR;
  else process.env.FLEET_DATA_DIR = savedDataDir;
  if (savedLocalAppData === undefined) delete process.env.LOCALAPPDATA;
  else process.env.LOCALAPPDATA = savedLocalAppData;
});

function tempDir(): string {
  return mkdtempSync(path.join(tmpdir(), 'fleet-task3-'));
}

describe('slugify', () => {
  test.each(['', '!!!', '日本語'])('uses plan when the slug is empty for %s', (name) => {
    expect(slugify(name)).toBe('plan');
  });
  test('strips Vietnamese diacritics and punctuation to [a-z0-9-]', () => {
    expect(slugify('Plan 2 – Editor Việt')).toBe('plan-2-editor-viet');
  });

  test('handles đ/Đ and collapses separators', () => {
    expect(slugify('Sửa lỗi Đăng nhập!!')).toBe('sua-loi-dang-nhap');
  });

  test('truncates to 40 characters without a trailing dash', () => {
    const long = slugify('a'.repeat(39) + ' b');
    expect(long.length).toBeLessThanOrEqual(40);
    expect(long.endsWith('-')).toBe(false);
  });
});

describe('newId', () => {
  test('task ids match t- plus six base36 chars', () => {
    expect(newId('t')).toMatch(/^t-[0-9a-z]{6}$/);
  });

  test('plan and run ids use their prefix and length', () => {
    expect(newId('p')).toMatch(/^p-[0-9a-z]{6}$/);
    expect(newId('r')).toMatch(/^r-[0-9a-z]{6}$/);
  });
});

describe('paths', () => {
  test('dataDir honors FLEET_DATA_DIR on every call and creates it', () => {
    const first = tempDir();
    const second = tempDir();
    process.env.FLEET_DATA_DIR = first;
    expect(dataDir()).toBe(first);
    expect(existsSync(first)).toBe(true);

    process.env.FLEET_DATA_DIR = second;
    expect(dataDir()).toBe(second);
    expect(existsSync(second)).toBe(true);
  });

  test('files live under the current data dir', () => {
    const dir = tempDir();
    process.env.FLEET_DATA_DIR = dir;

    expect(files.db()).toBe(path.join(dir, 'fleet.db'));
    expect(files.log('r-abc123')).toBe(path.join(dir, 'logs', 'r-abc123.jsonl'));
    expect(files.brief('r-abc123')).toBe(path.join(dir, 'briefs', 'r-abc123.md'));
    expect(files.worktree('my-repo', 't-1a2b')).toBe(
      path.join(dir, 'worktrees', 'my-repo', 't-1a2b'),
    );
    expect(files.worktree('my-repo', 't-1a2b', 'C:\\fleet-wt')).toBe('C:\\fleet-wt\\my-repo\\t-1a2b');
    expect(files.token()).toBe(path.join(dir, 'token'));
    expect(files.config()).toBe(path.join(dir, 'fleet.config.json'));
  });
});

describe('loadConfig', () => {
  test('preserves an explicit total timeout on upgrade', () => {
    process.env.FLEET_DATA_DIR = tempDir();
    writeFileSync(files.config(), JSON.stringify({ timeouts: { totalMin: 30 } }));
    expect(loadConfig().timeouts).toEqual({ totalMin: 30, idleMin: 10, networkMin: 5 });
  });

  test('defaults the dashboard key-pool config and preserves an explicit override', () => {
    process.env.FLEET_DATA_DIR = tempDir();
    expect(loadConfig().dashboard?.opencode.keyPoolConfig).toBe(
      path.win32.join(process.env.USERPROFILE ?? homedir(), '.config', 'opencode', 'key-pool.json'),
    );
    writeFileSync(files.config(), JSON.stringify({ dashboard: { opencode: { keyPoolConfig: 'C:\\pool config\\pools.json' } } }));
    expect(loadConfig().dashboard?.opencode.keyPoolConfig).toBe('C:\\pool config\\pools.json');
    writeFileSync(files.config(), JSON.stringify({ dashboard: { opencode: { keyPoolConfig: 123 } } }));
    expect(loadConfig().dashboard?.opencode.keyPoolConfig).toBe(
      path.win32.join(process.env.USERPROFILE ?? homedir(), '.config', 'opencode', 'key-pool.json'),
    );
  });
  test('writes a config with detected bins and defaults when missing', () => {
    const dir = tempDir();
    process.env.FLEET_DATA_DIR = dir;

    const cfg = loadConfig();

    expect(cfg.port).toBe(4500);
    expect(cfg.maxParallelTotal).toBe(4);
    expect(cfg.timeouts).toEqual({ totalMin: 60, idleMin: 10, networkMin: 5 });

    const raw = JSON.parse(readFileSync(files.config(), 'utf8')) as {
      port: number;
      maxParallelTotal: number;
      timeouts: { totalMin: number; idleMin: number; networkMin: number };
      agents: Record<string, { bin: string | null; maxParallel: number; extraArgs: string[] }>;
    };
    expect(raw.port).toBe(4500);
    expect(raw.maxParallelTotal).toBe(4);
    expect(raw.timeouts).toEqual({ totalMin: 60, idleMin: 10, networkMin: 5 });
    expect(Object.keys(raw.agents).sort()).toEqual(['agy', 'codex', 'dsh', 'opencode', 'qodercli']);
    for (const id of Object.keys(raw.agents)) {
      const agent = raw.agents[id]!;
      expect(agent.maxParallel).toBe(2);
      expect(agent.extraArgs).toEqual([]);
      expect(agent.bin === null || typeof agent.bin === 'string').toBe(true);
    }
  });

  test('fills missing keys with defaults from a partial config', () => {
    const dir = tempDir();
    process.env.FLEET_DATA_DIR = dir;
    writeFileSync(files.config(), JSON.stringify({ port: 4600 }), 'utf8');

    const cfg = loadConfig();

    expect(cfg.port).toBe(4600);
    expect(cfg.maxParallelTotal).toBe(4);
    expect(cfg.timeouts).toEqual({ totalMin: 60, idleMin: 10, networkMin: 5 });
    expect(cfg.agents.codex.maxParallel).toBe(2);
    expect(cfg.agents.codex.extraArgs).toEqual([]);
    expect(cfg.agents.opencode.maxParallel).toBe(2);
  });

  test('networkMin: 0 disables the watchdog, valid values are kept, junk falls back to 5', () => {
    process.env.FLEET_DATA_DIR = tempDir();
    for (const [value, expected] of [[0, 0], [2.5, 2.5], [-1, 5], ['3', 5], [null, 5]] as const) {
      writeFileSync(files.config(), JSON.stringify({ timeouts: { networkMin: value } }), 'utf8');
      expect(loadConfig().timeouts.networkMin).toBe(expected);
    }
  });

  test('keeps provided agent fields and explicit null bins', () => {
    const dir = tempDir();
    process.env.FLEET_DATA_DIR = dir;
    writeFileSync(
      files.config(),
      JSON.stringify({
        port: 4700,
        agents: { codex: { bin: null, maxParallel: 5, extraArgs: ['--fast'] } },
        timeouts: { idleMin: 3 },
      }),
      'utf8',
    );

    const cfg = loadConfig();

    expect(cfg.port).toBe(4700);
    expect(cfg.agents.codex).toEqual({ bin: null, maxParallel: 5, extraArgs: ['--fast'] });
    expect(cfg.timeouts).toEqual({ totalMin: 60, idleMin: 3, networkMin: 5 });
    expect(cfg.agents.agy.maxParallel).toBe(2);
  });

  test('accepts a valid absolute worktreeRoot with no warnings', () => {
    process.env.FLEET_DATA_DIR = tempDir();
    writeFileSync(files.config(), JSON.stringify({ worktreeRoot: 'C:\\fleet-wt' }), 'utf8');

    const cfg = loadConfig();

    expect(cfg.worktreeRoot).toBe('C:\\fleet-wt');
    expect(getConfigWarnings()).toEqual([]);
  });

  test.each(['', '   ', 'relative\\wt', './wt', 'C:\\'])(
    'rejects invalid worktreeRoot %j and records a warning',
    (badRoot) => {
      process.env.FLEET_DATA_DIR = tempDir();
      writeFileSync(files.config(), JSON.stringify({ worktreeRoot: badRoot }), 'utf8');

      const cfg = loadConfig();

      expect(cfg.worktreeRoot).toBeUndefined();
      const warnings = getConfigWarnings();
      expect(warnings.length).toBeGreaterThan(0);
      expect(warnings.some((w) => w.includes('worktreeRoot'))).toBe(true);
    },
  );

  test('rejects worktreeRoot equal to or inside a plan repoPath in fleet.db', () => {
    process.env.FLEET_DATA_DIR = tempDir();
    const store = new Store(files.db());
    try {
      store.createPlan({
        name: 'Repo Plan',
        repoPath: 'C:\\repos\\my-app',
        baseBranch: 'main',
      });
    } finally {
      store.close();
    }

    for (const candidate of ['C:\\repos\\my-app', 'C:\\repos\\my-app\\.worktrees']) {
      writeFileSync(files.config(), JSON.stringify({ worktreeRoot: candidate }), 'utf8');
      const cfg = loadConfig();
      expect(cfg.worktreeRoot).toBeUndefined();
      const warnings = getConfigWarnings();
      expect(warnings.length).toBeGreaterThan(0);
      expect(warnings.some((w) => w.includes('worktreeRoot'))).toBe(true);
    }
  });
});

describe('readOrCreateToken', () => {
  test('returns the same 32-character hex token twice and stores it', () => {
    const dir = tempDir();
    process.env.FLEET_DATA_DIR = dir;

    const first = readOrCreateToken();
    const second = readOrCreateToken();

    expect(first).toMatch(/^[0-9a-f]{32}$/);
    expect(second).toBe(first);
    expect(readFileSync(files.token(), 'utf8').trim()).toBe(first);
  });
});
