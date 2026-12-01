import { mkdir, access, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { existsSync, lstatSync, realpathSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import type { DepsMode } from '../../shared/types.js';
import * as gitModule from '../../server/git.js';
import { git, withRepoLock } from '../../server/git.js';
import {
  branchMergedInto, commitAll, createWorktree, currentBranch, diffWorktree, mergeBranch,
  reconcileWorktreeOnFinish, removeWorktree, setupWorktreeDeps, stripBom,
} from '../../server/worktree.js';
import { makeTempRepo } from '../helpers/repo.js';

let repo: string;
let worktrees: string;
const roots: string[] = [];
const created: Array<{ path: string; branch: string }> = [];

async function checkedGit(cwd: string, args: string[]): Promise<string> {
  const result = await git(cwd, args);
  expect(result.code, result.stderr).toBe(0);
  return result.stdout.trim();
}

async function create(id = 't-0001', depsMode?: DepsMode): Promise<{ path: string; branch: string }> {
  const wt = { path: path.join(worktrees, id), branch: `fleet/test/${id}` };
  await createWorktree({ repoPath: repo, baseBranch: 'main', ...wt, ...(depsMode ? { depsMode } : {}) });
  created.push(wt);
  return wt;
}

async function cleanupWorktree(wt: { path: string; branch: string }): Promise<void> {
  await removeWorktree({ repoPath: repo, ...wt, deleteBranch: true });
  created.splice(created.indexOf(wt), 1);
}

/** A repo layout with a workspace package and a populated primary node_modules. */
async function addWorkspaceFixtures(): Promise<void> {
  await mkdir(path.join(repo, 'packages', 'lib'), { recursive: true });
  await writeFile(path.join(repo, 'package.json'), JSON.stringify({
    name: 'fixture-root', private: true, workspaces: ['packages/*'],
  }, null, 2));
  await writeFile(path.join(repo, 'packages', 'lib', 'package.json'), JSON.stringify({
    name: 'lib', version: '1.0.0',
  }, null, 2));
  await checkedGit(repo, ['add', '-A']);
  await checkedGit(repo, ['commit', '-m', 'workspace layout']);

  await mkdir(path.join(repo, 'node_modules', 'fake-dep'), { recursive: true });
  await writeFile(path.join(repo, 'node_modules', 'fake-dep', 'package.json'), JSON.stringify({ name: 'fake-dep', version: '1.0.0' }));
  await writeFile(path.join(repo, 'node_modules', 'fake-dep', 'index.js'), 'module.exports = "fake";\n');
  await mkdir(path.join(repo, 'node_modules', '.bin'), { recursive: true });
  await writeFile(path.join(repo, 'node_modules', '.bin', 'fake.cmd'), '@echo fake\n');
  await mkdir(path.join(repo, 'node_modules', '@scope', 'pkg'), { recursive: true });
  await writeFile(path.join(repo, 'node_modules', '@scope', 'pkg', 'package.json'), JSON.stringify({ name: '@scope/pkg', version: '1.0.0' }));
  // The installed workspace copy must not win over the worktree's own package.
  await mkdir(path.join(repo, 'node_modules', 'lib'), { recursive: true });
  await writeFile(path.join(repo, 'node_modules', 'lib', 'package.json'), JSON.stringify({ name: 'lib', version: '0.0.0-installed' }));
  await mkdir(path.join(repo, 'packages', 'lib', 'node_modules', 'nested-dep'), { recursive: true });
  await writeFile(path.join(repo, 'packages', 'lib', 'node_modules', 'nested-dep', 'package.json'), JSON.stringify({ name: 'nested-dep', version: '1.0.0' }));
  // Caches in the primary tree must never be linked.
  await mkdir(path.join(repo, 'node_modules', '.vite'), { recursive: true });
  await writeFile(path.join(repo, 'node_modules', '.vite', 'stale'), 'stale\n');
}

beforeEach(async () => {
  repo = await makeTempRepo();
  roots.push(path.dirname(repo));
  worktrees = await mkdtemp(path.join(os.tmpdir(), 'fleet worktrees with space-'));
  roots.push(worktrees);
});

afterEach(async () => {
  vi.restoreAllMocks();
  // Unregister linked worktrees, then prune metadata before removing temp roots.
  for (const wt of created.splice(0)) {
    await checkedGit(repo, ['worktree', 'remove', '--force', wt.path]);
  }
  await checkedGit(repo, ['worktree', 'prune']);
  for (const root of roots.splice(0)) {
    await rm(root, { recursive: true, force: true });
  }
});

describe('git worktree manager', () => {
  test('creates a worktree on the new branch in a path containing spaces', async () => {
    const wt = await create();
    await expect(access(wt.path)).resolves.toBeUndefined();
    expect(wt.path).toContain(' ');
    expect(repo).toContain('repo with space');
    expect(await currentBranch(wt.path)).toBe(wt.branch);
    expect(await currentBranch(repo)).toBe('main');
  });

  test('diffWorktree includes new and modified files with added/removed counts', async () => {
    const wt = await create();
    await writeFile(path.join(wt.path, 'new file.txt'), 'Xin chào\nSecond line\n');
    await writeFile(path.join(wt.path, 'README.md'), 'Changed line\n');
    const diff = await diffWorktree(wt.path, 'main');
    expect(diff.files).toEqual([
      { path: 'README.md', added: 1, removed: 1 },
      { path: 'new file.txt', added: 2, removed: 0 },
    ]);
    expect(diff.patch).toContain('-Original line');
    expect(diff.patch).toContain('+Changed line');
    expect(diff.patch).toContain('+Xin chào');
    expect(await checkedGit(wt.path, ['status', '--porcelain', '--untracked-files=all'])).toContain('?? "new file.txt"');
    expect(await checkedGit(wt.path, ['diff', '--cached', '--name-only'])).toBe('');
  });

  test('diffWorktree marks a binary file and reports zero line counts', async () => {
    const wt = await create();
    await writeFile(path.join(wt.path, 'image.png'), Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x00, 0x01, 0x02, 0x03]));
    const diff = await diffWorktree(wt.path, 'main');
    expect(diff.files).toEqual([{ path: 'image.png', added: 0, removed: 0, binary: true }]);
  });

  test('diffWorktree preserves staged changes and the real index bytes', async () => {
    const wt = await create();
    await writeFile(path.join(wt.path, 'README.md'), 'staged\n');
    await checkedGit(wt.path, ['add', 'README.md']);
    await writeFile(path.join(wt.path, 'README.md'), 'unstaged\n');
    const index = path.resolve(wt.path, await checkedGit(wt.path, ['rev-parse', '--git-path', 'index']));
    const before = await readFile(index);
    expect((await diffWorktree(wt.path, 'main')).patch).toContain('+unstaged');
    expect(await readFile(index)).toEqual(before);
    expect(await checkedGit(wt.path, ['show', ':README.md'])).toBe('staged');
  });

  test('non-conflict merge failure returns an error and stderr', async () => {
    const result = await mergeBranch({ repoPath: repo, baseBranch: 'main', branch: 'missing-branch' });
    expect(result).toEqual({ ok: false, reason: 'error', files: [], message: expect.stringContaining('missing-branch') });
  });

  test('removeWorktree deletes the branch when the directory is already missing', async () => {
    const wt = await create();
    await rm(wt.path, { recursive: true, force: true });
    await removeWorktree({ repoPath: repo, ...wt, deleteBranch: true });
    created.splice(created.indexOf(wt), 1);
    expect((await git(repo, ['show-ref', '--verify', '--quiet', `refs/heads/${wt.branch}`])).code).toBe(1);
  });

  test('removeWorktree prunes and deletes the directory and branch after git removal fails', async () => {
    const wt = await create();
    const original = gitModule.git;
    const calls = vi.spyOn(gitModule, 'git').mockImplementation((cwd, args, env) => {
      if (args.includes('worktree') && args.includes('remove')) return Promise.resolve({ code: 1, stdout: '', stderr: 'cannot remove worktree' });
      return original(cwd, args, env);
    });
    const result = await removeWorktree({ repoPath: repo, ...wt, deleteBranch: true });
    created.splice(created.indexOf(wt), 1);
    expect(result).toEqual({ removed: true, leftover: null });
    expect(calls).toHaveBeenCalledWith(repo, ['-c', 'core.longpaths=true', 'worktree', 'prune']);
    await expect(access(wt.path)).rejects.toThrow();
    expect((await git(repo, ['show-ref', '--verify', '--quiet', `refs/heads/${wt.branch}`])).code).toBe(1);
  });

  test('removeWorktree deletes trees containing paths longer than 300 characters', async () => {
    const wt = await create('t-long');
    let deepDir = wt.path;
    while (path.join(deepDir, 'deep.txt').length <= 310) {
      deepDir = path.join(deepDir, 'a');
    }
    const deepFile = path.join(deepDir, 'deep.txt');
    expect(deepFile.length).toBeGreaterThan(300);

    const nsDeepDir = process.platform === 'win32' ? path.win32.toNamespacedPath(deepDir) : deepDir;
    const nsDeepFile = process.platform === 'win32' ? path.win32.toNamespacedPath(deepFile) : deepFile;
    await mkdir(nsDeepDir, { recursive: true });
    await writeFile(nsDeepFile, 'deep\n', 'utf8');

    const result = await removeWorktree({ repoPath: repo, ...wt, deleteBranch: true });
    created.splice(created.indexOf(wt), 1);
    expect(result).toEqual({ removed: true, leftover: null });

    const nsWt = process.platform === 'win32' ? path.win32.toNamespacedPath(wt.path) : wt.path;
    expect(existsSync(nsWt)).toBe(false);

    const list = await checkedGit(repo, ['worktree', 'list', '--porcelain']);
    expect(list).not.toContain(wt.branch);
    expect(list).not.toContain(wt.path.replace(/\\/g, '/'));
  });

  test.skipIf(process.platform !== 'win32')('removeWorktree reports leftover when a locked file prevents deletion on Windows', async () => {
    const wt = await create('t-locked');
    const db = new DatabaseSync(path.join(wt.path, 'locked.db'));
    try {
      db.exec('CREATE TABLE t(x INT);');
      const result = await removeWorktree({ repoPath: repo, ...wt, deleteBranch: false });
      expect(result).toEqual({ removed: false, leftover: path.win32.resolve(wt.path) });
    } finally {
      db.close();
      await removeWorktree({ repoPath: repo, ...wt, deleteBranch: true });
      const idx = created.indexOf(wt);
      if (idx !== -1) created.splice(idx, 1);
    }
  });

  test('diffWorktree ignores commits added to the base after the fork', async () => {
    const wt = await create();
    await writeFile(path.join(wt.path, 'mine.txt'), 'mine\n');
    await writeFile(path.join(repo, 'other.txt'), 'merged elsewhere\n');
    await checkedGit(repo, ['add', '-A']);
    await checkedGit(repo, ['commit', '-m', 'other task']);
    const diff = await diffWorktree(wt.path, 'main');
    expect(diff.files.map((f) => f.path)).toEqual(['mine.txt']);
  });

  test('commitAll returns true then false when there is nothing left to commit', async () => {
    const wt = await create();
    await writeFile(path.join(wt.path, 'new.txt'), 'new\n');
    expect(await commitAll(wt.path, 'fleet: Sửa "lỗi"')).toBe(true);
    expect(await checkedGit(wt.path, ['log', '-1', '--format=%s'])).toBe('fleet: Sửa "lỗi"');
    expect(await commitAll(wt.path, 'fleet: no changes')).toBe(false);
    expect(await checkedGit(wt.path, ['status', '--porcelain'])).toBe('');
  });

  test('merges into main with a merge commit', async () => {
    const wt = await create();
    await writeFile(path.join(wt.path, 'new.txt'), 'merged\n');
    await commitAll(wt.path, 'fleet: new file');
    expect(await mergeBranch({ repoPath: repo, baseBranch: 'main', branch: wt.branch })).toEqual({ ok: true });
    expect(await readFile(path.join(repo, 'new.txt'), 'utf8')).toBe('merged\n');
    expect(await currentBranch(repo)).toBe('main');
    expect((await checkedGit(repo, ['rev-list', '--parents', '-n', '1', 'HEAD'])).split(' ')).toHaveLength(3);
  });

  test('refuses to merge when the original repo is dirty', async () => {
    const wt = await create();
    await writeFile(path.join(repo, 'untracked.txt'), 'keep me\n');
    expect(await mergeBranch({ repoPath: repo, baseBranch: 'main', branch: wt.branch }))
      .toEqual({ ok: false, reason: 'dirty' });
    expect(await readFile(path.join(repo, 'untracked.txt'), 'utf8')).toBe('keep me\n');
  });

  test('refuses to merge when the original repo is on another branch', async () => {
    const wt = await create();
    // Change the temporary repo's branch without checkout or branch commands.
    await checkedGit(repo, ['update-ref', 'refs/heads/other', 'HEAD']);
    await checkedGit(repo, ['symbolic-ref', 'HEAD', 'refs/heads/other']);
    expect(await mergeBranch({ repoPath: repo, baseBranch: 'main', branch: wt.branch }))
      .toEqual({ ok: false, reason: 'wrong_branch' });
    expect(await currentBranch(repo)).toBe('other');
  });

  test('aborts a conflicting merge, reports files, and leaves the repo clean', async () => {
    const first = await create('t-0001');
    const second = await create('t-0002');
    await writeFile(path.join(first.path, 'README.md'), 'First task\n');
    await writeFile(path.join(second.path, 'README.md'), 'Second task\n');
    await commitAll(first.path, 'fleet: first');
    await commitAll(second.path, 'fleet: second');
    expect(await mergeBranch({ repoPath: repo, baseBranch: 'main', branch: first.branch })).toEqual({ ok: true });
    const head = await checkedGit(repo, ['rev-parse', 'HEAD']);
    expect(await mergeBranch({ repoPath: repo, baseBranch: 'main', branch: second.branch }))
      .toEqual({ ok: false, reason: 'conflict', files: ['README.md'] });
    expect(await checkedGit(repo, ['status', '--porcelain'])).toBe('');
    expect(await checkedGit(repo, ['rev-parse', 'HEAD'])).toBe(head);
    expect((await git(repo, ['rev-parse', '--verify', 'MERGE_HEAD'])).code).not.toBe(0);
    expect(await readFile(path.join(second.path, 'README.md'), 'utf8')).toBe('Second task\n');
  });

  test('parallel createWorktree on same repo', async () => {
    const result = await Promise.all(Array.from({ length: 5 }, (_, i) => create(`t-000${i}`)));
    for (const wt of result) {
      expect(await currentBranch(wt.path)).toBe(wt.branch);
    }
    expect((await checkedGit(repo, ['worktree', 'list', '--porcelain'])).match(/^worktree /gm)).toHaveLength(6);
  });

  test('removeWorktree deletes the directory and branch, including uncommitted files', async () => {
    const wt = await create();
    await writeFile(path.join(wt.path, 'untracked.txt'), 'discard\n');
    await removeWorktree({ repoPath: repo, ...wt, deleteBranch: true });
    created.splice(created.indexOf(wt), 1);
    await expect(access(wt.path)).rejects.toThrow();
    expect((await git(repo, ['show-ref', '--verify', '--quiet', `refs/heads/${wt.branch}`])).code).toBe(1);
    expect(await checkedGit(repo, ['worktree', 'list', '--porcelain'])).not.toContain(wt.branch);
  });

  test('removeWorktree can keep the branch', async () => {
    const wt = await create();
    await removeWorktree({ repoPath: repo, ...wt, deleteBranch: false });
    created.splice(created.indexOf(wt), 1);
    await expect(access(wt.path)).rejects.toThrow();
    expect(await checkedGit(repo, ['show-ref', '--verify', `refs/heads/${wt.branch}`])).toContain(wt.branch);
  });

  test('createWorktree throws the git error when the base branch does not exist', async () => {
    const result = await git(repo, ['rev-parse', '--verify', 'missing-base']);
    expect(result.code).not.toBe(0);
    expect(result.stderr).not.toBe('');
    await expect(createWorktree({
      repoPath: repo, baseBranch: 'missing-base', branch: 'fleet/test/t-0001', path: path.join(worktrees, 'bad'),
    })).rejects.toThrow(/missing-base/);
  });

  test('stripBom removes only a leading BOM', () => {
    expect(stripBom('\uFEFFfleet: fix')).toBe('fleet: fix');
    expect(stripBom('fleet: fix')).toBe('fleet: fix');
    expect(stripBom('\uFEFF\uFEFFtwo')).toBe('\uFEFFtwo');
  });

  test('commitAll strips a leading BOM from the commit message', async () => {
    const wt = await create();
    await writeFile(path.join(wt.path, 'bom.txt'), 'bom\n');
    expect(await commitAll(wt.path, '\uFEFFfleet: BOM free')).toBe(true);
    const subject = await checkedGit(wt.path, ['log', '-1', '--format=%s']);
    expect(subject).toBe('fleet: BOM free');
    expect(subject.charCodeAt(0)).not.toBe(0xfeff);
  });

  test('deps none creates sandbox cache dirs and excludes them once', async () => {
    const wt = await create('t-none', 'none');
    expect(existsSync(path.join(wt.path, 'node_modules'))).toBe(false);
    for (const dir of ['tmp', 'npm-cache', 'vite-cache']) {
      await expect(access(path.join(wt.path, '.fleet-tmp', dir))).resolves.toBeUndefined();
    }
    await writeFile(path.join(wt.path, '.fleet-tmp', 'tmp', 'scratch.txt'), 'scratch\n');
    expect(await checkedGit(wt.path, ['status', '--porcelain', '--untracked-files=all'])).toBe('');

    const exclude = path.join(repo, '.git', 'info', 'exclude');
    const count = async (): Promise<number> => (await readFile(exclude, 'utf8'))
      .split(/\r?\n/).filter((line) => line.trim() === '/.fleet-tmp/').length;
    expect(await count()).toBe(1);
    await setupWorktreeDeps({ repoPath: repo, worktreePath: wt.path, depsMode: 'none' });
    expect(await count()).toBe(1);
  });

  test('deps copy duplicates node_modules without caches', async () => {
    await mkdir(path.join(repo, 'node_modules', 'fake-dep'), { recursive: true });
    await writeFile(path.join(repo, 'node_modules', 'fake-dep', 'index.js'), 'module.exports = "copied";\n');
    await mkdir(path.join(repo, 'node_modules', '.vite'), { recursive: true });
    await writeFile(path.join(repo, 'node_modules', '.vite', 'stale'), 'stale\n');

    const wt = await create('t-copy', 'none');
    expect(existsSync(path.join(wt.path, 'node_modules'))).toBe(false);
    const result = await setupWorktreeDeps({ repoPath: repo, worktreePath: wt.path, depsMode: 'copy' });
    const nm = path.join(wt.path, 'node_modules');
    expect(result.linkedPaths).toContain(nm);
    expect(lstatSync(nm).isSymbolicLink()).toBe(false);
    expect(await readFile(path.join(nm, 'fake-dep', 'index.js'), 'utf8')).toContain('copied');
    expect(existsSync(path.join(nm, '.vite'))).toBe(false);
    expect(await checkedGit(wt.path, ['status', '--porcelain', '--untracked-files=all'])).toBe('');
  });

  test('deps link uses real node_modules dirs, local workspace targets, and writable caches', async () => {
    await addWorkspaceFixtures();
    const wt = await create();
    const nm = path.join(wt.path, 'node_modules');

    // A top-level junction would make Vite/Vitest write into the primary repo.
    expect(lstatSync(nm).isSymbolicLink()).toBe(false);
    expect(lstatSync(nm).isDirectory()).toBe(true);
    await mkdir(path.join(nm, '.vite-temp'));
    await writeFile(path.join(nm, '.vite-temp', 'vite.config.ts.timestamp.mjs'), 'export default {};\n');
    await mkdir(path.join(nm, '.vitest'));
    await writeFile(path.join(nm, '.vitest', '.vitest-secret-token'), 'token\n');

    const depLink = path.join(nm, 'fake-dep');
    expect(lstatSync(depLink).isSymbolicLink()).toBe(true);
    expect(realpathSync(depLink)).toBe(realpathSync(path.join(repo, 'node_modules', 'fake-dep')));

    const scope = path.join(nm, '@scope');
    expect(lstatSync(scope).isSymbolicLink()).toBe(false);
    expect(lstatSync(path.join(scope, 'pkg')).isSymbolicLink()).toBe(true);

    const bin = path.join(nm, '.bin');
    expect(lstatSync(bin).isSymbolicLink()).toBe(false);
    expect(await readFile(path.join(bin, 'fake.cmd'), 'utf8')).toContain('fake');

    // The workspace package must resolve to this worktree, not the installed copy.
    const libLink = path.join(nm, 'lib');
    expect(lstatSync(libLink).isSymbolicLink()).toBe(true);
    expect(realpathSync(libLink)).toBe(realpathSync(path.join(wt.path, 'packages', 'lib')));

    const nestedModules = path.join(wt.path, 'packages', 'lib', 'node_modules');
    expect(lstatSync(nestedModules).isSymbolicLink()).toBe(false);
    expect(lstatSync(path.join(nestedModules, 'nested-dep')).isSymbolicLink()).toBe(true);

    expect(existsSync(path.join(nm, '.vite'))).toBe(false);
    await writeFile(path.join(wt.path, '.fleet-tmp', 'vite-cache', 'probe.txt'), 'probe\n');
    expect(await checkedGit(wt.path, ['status', '--porcelain', '--untracked-files=all'])).toBe('');
    await cleanupWorktree(wt);
  });

  test('removeWorktree unlinks junctions without deleting the primary node_modules', async () => {
    await addWorkspaceFixtures();
    const wt = await create();
    expect(lstatSync(path.join(wt.path, 'node_modules', 'fake-dep')).isSymbolicLink()).toBe(true);
    await cleanupWorktree(wt);
    await expect(access(wt.path)).rejects.toThrow();
    expect(await readFile(path.join(repo, 'node_modules', 'fake-dep', 'index.js'), 'utf8')).toContain('module.exports');
    expect(await readFile(path.join(repo, 'node_modules', 'lib', 'package.json'), 'utf8')).toContain('0.0.0-installed');
    expect(await readFile(path.join(repo, 'packages', 'lib', 'node_modules', 'nested-dep', 'package.json'), 'utf8')).toContain('nested-dep');
  });

  test('reconcileWorktreeOnFinish moves a worker branch onto the expected Fleet branch', async () => {
    const wt = await create();
    await checkedGit(wt.path, ['checkout', '-b', 'worker/custom']);
    await writeFile(path.join(wt.path, 'worker.txt'), 'worker\n');
    expect(await commitAll(wt.path, 'fleet: worker commit')).toBe(true);

    const result = await reconcileWorktreeOnFinish({
      repoPath: repo, worktreePath: wt.path, baseBranch: 'main', expectedBranch: wt.branch, fallbackMessage: 'fleet: fallback',
    });
    expect(result).toMatchObject({
      actualBranch: 'worker/custom', reconciled: true, commitsAhead: 1, commitCreated: false, commitMessage: null, warning: null,
    });
    expect(await currentBranch(wt.path)).toBe(wt.branch);
    expect(await checkedGit(repo, ['rev-parse', wt.branch])).toBe(await checkedGit(wt.path, ['rev-parse', 'HEAD']));
  });

  test('reconcileWorktreeOnFinish warns without losing commits when the Fleet branch diverged', async () => {
    const wt = await create();
    await writeFile(path.join(wt.path, 'expected.txt'), 'expected\n');
    await commitAll(wt.path, 'fleet: expected commit');
    await checkedGit(wt.path, ['checkout', '-b', 'worker/diverged', 'main']);
    await writeFile(path.join(wt.path, 'worker.txt'), 'worker\n');
    await commitAll(wt.path, 'fleet: worker commit');

    const result = await reconcileWorktreeOnFinish({
      repoPath: repo, worktreePath: wt.path, baseBranch: 'main', expectedBranch: wt.branch, fallbackMessage: 'fleet: fallback',
    });
    expect(result.reconciled).toBe(false);
    expect(result.warning).toContain('worker/diverged');
    expect(result.warning).toContain('1 commit');
    expect(await currentBranch(wt.path)).toBe('worker/diverged');
    expect(await checkedGit(wt.path, ['log', '-1', '--format=%s'])).toBe('fleet: worker commit');
    // The Fleet branch still owns its earlier commit and nothing was discarded.
    expect(await checkedGit(repo, ['log', '-1', '--format=%s', wt.branch])).toBe('fleet: expected commit');
  });

  test('reconcileWorktreeOnFinish commits a BOM-prefixed .fleet message and removes the file', async () => {
    const wt = await create();
    await mkdir(path.join(wt.path, '.fleet'));
    await writeFile(path.join(wt.path, '.fleet', 'commit-message.txt'), '\uFEFFfleet: sửa lỗi\n', 'utf8');
    await writeFile(path.join(wt.path, 'fix.txt'), 'fix\n');

    const result = await reconcileWorktreeOnFinish({
      repoPath: repo, worktreePath: wt.path, baseBranch: 'main', expectedBranch: wt.branch, fallbackMessage: 'fleet: fallback',
    });
    expect(result.commitCreated).toBe(true);
    expect(result.commitMessage).toBe('fleet: sửa lỗi');
    expect(result.commitsAhead).toBe(1);
    const subject = await checkedGit(wt.path, ['log', '-1', '--format=%s']);
    expect(subject).toBe('fleet: sửa lỗi');
    expect(subject.charCodeAt(0)).not.toBe(0xfeff);
    expect(await checkedGit(wt.path, ['status', '--porcelain', '--untracked-files=all'])).toBe('');
    await expect(access(path.join(wt.path, '.fleet', 'commit-message.txt'))).rejects.toThrow();
    await expect(access(path.join(wt.path, '.fleet'))).rejects.toThrow();
  });

  test('reconcileWorktreeOnFinish prefixes a timeout commit with wip', async () => {
    const wt = await create();
    await writeFile(path.join(wt.path, 'partial.txt'), 'partial\n');
    const result = await reconcileWorktreeOnFinish({
      repoPath: repo, worktreePath: wt.path, baseBranch: 'main', expectedBranch: wt.branch,
      wipOnTimeout: true, fallbackMessage: 'fleet: partial work',
    });
    expect(result.commitCreated).toBe(true);
    expect(result.commitMessage).toBe('wip: timeout - fleet: partial work');
    expect(await checkedGit(wt.path, ['log', '-1', '--format=%s'])).toBe('wip: timeout - fleet: partial work');
  });

  test('reconcileWorktreeOnFinish amends a BOM at the start of the newest commit message', async () => {
    const wt = await create();
    await writeFile(path.join(wt.path, 'bom.txt'), 'bom\n');
    await checkedGit(wt.path, ['add', '-A']);
    await checkedGit(wt.path, ['commit', '-m', '\uFEFFfleet: bom subject']);

    const result = await reconcileWorktreeOnFinish({
      repoPath: repo, worktreePath: wt.path, baseBranch: 'main', expectedBranch: wt.branch, fallbackMessage: 'fleet: fallback',
    });
    expect(result.commitCreated).toBe(false);
    const subject = await checkedGit(wt.path, ['log', '-1', '--format=%s']);
    expect(subject).toBe('fleet: bom subject');
    expect(subject.charCodeAt(0)).not.toBe(0xfeff);
  });

  test('allowDirtyUnrelated merges over unrelated dirty and untracked files', async () => {
    const wt = await create();
    await writeFile(path.join(wt.path, 'feature.txt'), 'feature\n');
    await commitAll(wt.path, 'fleet: feature');
    await writeFile(path.join(repo, 'README.md'), 'local edit\n');
    await writeFile(path.join(repo, 'notes.txt'), 'private notes\n');

    expect(await mergeBranch({
      repoPath: repo, baseBranch: 'main', branch: wt.branch, allowDirtyUnrelated: true,
    })).toEqual({ ok: true });
    expect(await readFile(path.join(repo, 'README.md'), 'utf8')).toBe('local edit\n');
    expect(await readFile(path.join(repo, 'notes.txt'), 'utf8')).toBe('private notes\n');
    expect(await readFile(path.join(repo, 'feature.txt'), 'utf8')).toBe('feature\n');
  });

  test('allowDirtyUnrelated blocks dirty files that the branch also changes', async () => {
    const wt = await create();
    await writeFile(path.join(wt.path, 'README.md'), 'feature change\n');
    await commitAll(wt.path, 'fleet: change readme');
    await writeFile(path.join(repo, 'README.md'), 'local edit\n');

    const result = await mergeBranch({ repoPath: repo, baseBranch: 'main', branch: wt.branch, allowDirtyUnrelated: true });
    expect(result).toMatchObject({ ok: false, reason: 'dirty', files: ['README.md'], overlapping: ['README.md'] });
    expect(await readFile(path.join(repo, 'README.md'), 'utf8')).toBe('local edit\n');
  });

  test('allowDirtyUnrelated still blocks any staged index change', async () => {
    const wt = await create();
    await writeFile(path.join(wt.path, 'feature.txt'), 'feature\n');
    await commitAll(wt.path, 'fleet: feature');
    await writeFile(path.join(repo, 'staged.txt'), 'staged\n');
    await checkedGit(repo, ['add', 'staged.txt']);

    const result = await mergeBranch({ repoPath: repo, baseBranch: 'main', branch: wt.branch, allowDirtyUnrelated: true });
    expect(result).toMatchObject({ ok: false, reason: 'dirty', files: ['staged.txt'], overlapping: [] });
    expect(existsSync(path.join(repo, 'feature.txt'))).toBe(false);
  });

  test('branchMergedInto detects ancestor, cherry-picked equivalent, unmerged, modified squash, and missing branches', async () => {
    // 1) Branch is an ancestor of main
    const ancestorWt = await create('t-ancestor');
    await writeFile(path.join(ancestorWt.path, 'ancestor.txt'), 'ancestor\n');
    await commitAll(ancestorWt.path, 'fleet: ancestor commit');
    expect(await mergeBranch({ repoPath: repo, baseBranch: 'main', branch: ancestorWt.branch })).toEqual({ ok: true });
    expect(await branchMergedInto({ repoPath: repo, branch: ancestorWt.branch, base: 'main' })).toBe('ancestor');

    // 2) Branch commit was cherry-picked onto an advanced main -> equivalent
    const equivWt = await create('t-equiv');
    await writeFile(path.join(equivWt.path, 'equiv.txt'), 'equiv\n');
    await commitAll(equivWt.path, 'fleet: equiv commit');
    const equivSha = await checkedGit(equivWt.path, ['rev-parse', 'HEAD']);
    await writeFile(path.join(repo, 'main-advance.txt'), 'advance\n');
    await checkedGit(repo, ['add', 'main-advance.txt']);
    await checkedGit(repo, ['commit', '-m', 'main advances']);
    await checkedGit(repo, ['cherry-pick', equivSha]);
    expect(await branchMergedInto({ repoPath: repo, branch: equivWt.branch, base: 'main' })).toBe('equivalent');

    // 3) Branch has a commit not yet in main -> no
    const unmergedWt = await create('t-unmerged');
    await writeFile(path.join(unmergedWt.path, 'unmerged.txt'), 'unmerged\n');
    await commitAll(unmergedWt.path, 'fleet: unmerged commit');
    expect(await branchMergedInto({ repoPath: repo, branch: unmergedWt.branch, base: 'main' })).toBe('no');

    // 4) Branch was squashed onto main with a slight edit so git cherry still sees '+' -> no
    const squashWt = await create('t-squash');
    await writeFile(path.join(squashWt.path, 'squash.txt'), 'line 1\n');
    await commitAll(squashWt.path, 'fleet: squash part 1');
    await writeFile(path.join(squashWt.path, 'squash.txt'), 'line 1\nline 2\n');
    await commitAll(squashWt.path, 'fleet: squash part 2');
    await writeFile(path.join(repo, 'squash.txt'), 'line 1\nline 2\nslight edit on main\n');
    await checkedGit(repo, ['add', 'squash.txt']);
    await checkedGit(repo, ['commit', '-m', 'squash with tweak']);
    expect(await branchMergedInto({ repoPath: repo, branch: squashWt.branch, base: 'main' })).toBe('no');

    // 5) Missing branch -> missing
    expect(await branchMergedInto({ repoPath: repo, branch: 'fleet/test/does-not-exist', base: 'main' })).toBe('missing');
  });
});

test('withRepoLock normalizes paths, serializes operations, and releases after rejection', async () => {
  const order: string[] = [];
  let release!: () => void;
  const gate = new Promise<void>((resolve) => { release = resolve; });
  const first = withRepoLock(repo, async () => {
    order.push('first');
    await gate;
    throw new Error('expected failure');
  });
  const rejected = expect(first).rejects.toThrow('expected failure');
  const second = withRepoLock(path.join(repo, '.'), async () => { order.push('second'); });
  const other = withRepoLock(worktrees, async () => { order.push('other repo'); });
  await other;
  expect(order).toEqual(['first', 'other repo']);
  release();
  await rejected;
  await second;
  expect(order).toEqual(['first', 'other repo', 'second']);
});

describe('git output cap', () => {
  test('maxStdoutBytes truncates output and flags it, without failing the command', async () => {
    const { git } = await import('../../server/git.js');
    const full = await git(process.cwd(), ['log', '-n', '50', '--format=%H %s']);
    expect(full.truncated).toBeUndefined();
    const capped = await git(process.cwd(), ['log', '-n', '50', '--format=%H %s'], undefined, { maxStdoutBytes: 100 });
    expect(capped.code).toBe(0);
    expect(capped.truncated).toBe(true);
    expect(Buffer.byteLength(capped.stdout)).toBeLessThanOrEqual(100);
    expect(full.stdout.startsWith(capped.stdout.slice(0, 40))).toBe(true);
  });
});
