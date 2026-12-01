import path from 'node:path';
import { spawn } from 'node:child_process';
import type { Dirent } from 'node:fs';
import {
  copyFileSync, existsSync, lstatSync, mkdirSync, readdirSync, realpathSync, rmdirSync, statSync, symlinkSync, unlinkSync,
} from 'node:fs';
import {
  copyFile, lstat, mkdir, mkdtemp, readFile, readdir, rm, writeFile,
} from 'node:fs/promises';
import { tmpdir } from 'node:os';
import type { DepsMode, DiffFile, MergeResult, RemoveResult, SyncVerdict } from '../shared/types.js';
import { git, withRepoLock } from './git.js';

export type { MergeResult, RemoveResult, SyncVerdict } from '../shared/types.js';

const CACHE_DIRS = new Set(['.vite', '.vite-temp', '.vitest', '.cache']);

export function stripBom(text: string): string {
  return text.charCodeAt(0) === 0xfeff ? text.slice(1) : text;
}

async function checkedGit(cwd: string, args: string[], env?: NodeJS.ProcessEnv): Promise<string> {
  const result = await git(cwd, args, env);
  if (result.code !== 0) throw new Error(result.stderr || `git ${args[0]} failed (${result.code})`);
  return result.stdout;
}

async function optionalGit(cwd: string, args: string[]): Promise<string | null> {
  const result = await git(cwd, args);
  return result.code === 0 ? result.stdout.trim() : null;
}

async function withTemporaryIndex<T>(wt: string, fn: (env: NodeJS.ProcessEnv) => Promise<T>): Promise<T> {
  const dir = await mkdtemp(path.join(tmpdir(), 'fleet-index-'));
  const index = path.join(dir, 'index');
  try {
    const current = (await checkedGit(wt, ['rev-parse', '--git-path', 'index'])).trim();
    try { await copyFile(path.win32.resolve(wt, current), index); }
    catch (error) { if ((error as NodeJS.ErrnoException).code !== 'ENOENT') throw error; }
    return await fn({ GIT_INDEX_FILE: index });
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
}

async function withWorktreeLock<T>(cwd: string, fn: () => Promise<T>): Promise<T> {
  // Linked worktrees have different cwd values but share the original repo's .git.
  const commonDir = await checkedGit(cwd, ['rev-parse', '--path-format=absolute', '--git-common-dir']);
  return withRepoLock(path.win32.dirname(commonDir.trim()), fn);
}

async function commonGitDir(cwd: string): Promise<string> {
  const dir = (await checkedGit(cwd, ['rev-parse', '--path-format=absolute', '--git-common-dir'])).trim();
  return path.win32.resolve(cwd, dir);
}

/**
 * Add one line to the shared `info/exclude` exactly once. Git worktrees share
 * the common git dir, so this keeps `git status` clean in every linked tree.
 */
async function ensureExcludeEntry(commonDir: string, entry: string): Promise<void> {
  await withRepoLock(commonDir, async () => {
    const file = path.join(commonDir, 'info', 'exclude');
    let text = '';
    try { text = await readFile(file, 'utf8'); }
    catch (error) { if ((error as NodeJS.ErrnoException).code !== 'ENOENT') throw error; }
    const lines = text.split(/\r?\n/).map((line) => line.trim());
    if (lines.includes(entry)) return;
    await mkdir(path.dirname(file), { recursive: true });
    const prefix = text === '' || text.endsWith('\n') ? text : `${text}\n`;
    await writeFile(file, `${prefix}${entry}\n`, 'utf8');
  });
}

async function ensureIgnored(wt: string, commonDir: string, relPath: string): Promise<void> {
  const checked = await git(wt, ['check-ignore', '-q', '--', relPath]);
  if (checked.code === 0) return;
  await ensureExcludeEntry(commonDir, relPath);
}

function normalizeRel(value: string): string {
  return value.replace(/\\/g, '/').replace(/^\.\//, '').replace(/\/+$/, '');
}

function escapeRegExp(value: string): string {
  return value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

/** Expand a workspace pattern such as `packages/*` into repo-relative POSIX dirs. */
async function expandWorkspacePattern(repoPath: string, pattern: string): Promise<string[]> {
  const normalized = normalizeRel(pattern);
  if (normalized === '' || normalized === '.') return ['.'];
  let candidates = [''];
  for (const segment of normalized.split('/')) {
    if (segment === '' || segment === '.') continue;
    const next: string[] = [];
    for (const base of candidates) {
      const dir = path.join(repoPath, base);
      if (segment.includes('*')) {
        let entries: Dirent[];
        try { entries = await readdir(dir, { withFileTypes: true }); } catch { continue; }
        const matcher = segment === '*'
          ? null
          : new RegExp(`^${segment.split('*').map(escapeRegExp).join('[^/]*')}$`);
        for (const entry of entries) {
          if (!entry.isDirectory() || entry.name === 'node_modules' || entry.name.startsWith('.')) continue;
          if (matcher && !matcher.test(entry.name)) continue;
          next.push(base === '' ? entry.name : `${base}/${entry.name}`);
        }
      } else {
        next.push(base === '' ? segment : `${base}/${segment}`);
      }
    }
    candidates = next;
  }
  return candidates;
}

async function readJsonFile(file: string): Promise<Record<string, unknown> | null> {
  try { return JSON.parse(stripBom(await readFile(file, 'utf8'))) as Record<string, unknown>; }
  catch { return null; }
}

/** Root plus every workspace package directory, as repo-relative POSIX paths. */
async function workspaceDirs(repoPath: string): Promise<string[]> {
  const dirs = new Set<string>(['.']);
  const root = await readJsonFile(path.join(repoPath, 'package.json'));
  const raw = root?.workspaces;
  const patterns = Array.isArray(raw)
    ? raw
    : raw && typeof raw === 'object' && Array.isArray((raw as { packages?: unknown }).packages)
      ? (raw as { packages: unknown[] }).packages
      : [];
  for (const pattern of patterns) {
    if (typeof pattern !== 'string' || pattern.startsWith('!')) continue;
    for (const dir of await expandWorkspacePattern(repoPath, pattern)) dirs.add(dir);
  }
  return [...dirs];
}

/** Map each workspace package name to its directory inside the worktree. */
async function workspaceTargets(worktreePath: string, dirs: string[]): Promise<Map<string, string>> {
  const targets = new Map<string, string>();
  for (const dir of dirs) {
    const pkg = await readJsonFile(path.join(worktreePath, dir === '.' ? '' : dir, 'package.json'));
    if (pkg && typeof pkg.name === 'string' && pkg.name !== '') {
      targets.set(pkg.name, path.resolve(worktreePath, dir === '.' ? '' : dir));
    }
  }
  return targets;
}

function toFsPath(p: string): string {
  return process.platform === 'win32' ? path.win32.toNamespacedPath(p) : p;
}

/** Remove a junction/symlink itself, never the directory it points at. */
function removeLinkSync(linkPath: string): void {
  const target = toFsPath(linkPath);
  if (process.platform === 'win32') {
    try { rmdirSync(target); return; } catch { /* not a directory link */ }
    try { unlinkSync(target); return; } catch { /* already gone */ }
    return;
  }
  try { unlinkSync(target); return; } catch { /* maybe a directory link */ }
  try { rmdirSync(target); } catch { /* already gone */ }
}

function isDirectoryPath(filePath: string): boolean {
  try { return statSync(filePath).isDirectory(); } catch { return false; }
}

function entryIsDirectory(entry: Dirent, filePath: string): boolean {
  return entry.isDirectory() || (entry.isSymbolicLink() && isDirectoryPath(filePath));
}

function ensureJunction(source: string, dest: string): void {
  try {
    const info = lstatSync(dest);
    if (info.isSymbolicLink()) removeLinkSync(dest);
    else if (info.isDirectory()) return;
    else unlinkSync(dest);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== 'ENOENT') throw error;
  }
  try { symlinkSync(path.resolve(source), dest, 'junction'); }
  catch (error) {
    if ((error as NodeJS.ErrnoException).code !== 'EEXIST') throw error;
  }
}

function copyBinSync(source: string, dest: string): void {
  mkdirSync(dest, { recursive: true });
  let entries: Dirent[];
  try { entries = readdirSync(source, { withFileTypes: true }); } catch { return; }
  for (const entry of entries) {
    const from = path.join(source, entry.name);
    try {
      if (entry.isDirectory()) continue;
      copyFileSync(from, path.join(dest, entry.name));
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== 'ENOENT') throw error;
    }
  }
}

function linkPackage(source: string, dest: string, name: string, targets: Map<string, string>): void {
  ensureJunction(targets.get(name) ?? source, dest);
}

/** `node_modules` itself must be a real directory so caches stay in the worktree. */
function ensureRealDirectorySync(dest: string): void {
  try { if (lstatSync(dest).isSymbolicLink()) removeLinkSync(dest); }
  catch (error) { if ((error as NodeJS.ErrnoException).code !== 'ENOENT') throw error; }
  mkdirSync(dest, { recursive: true });
}

function linkNodeModulesSync(source: string, dest: string, targets: Map<string, string>): void {
  ensureRealDirectorySync(dest);
  let entries: Dirent[];
  try { entries = readdirSync(source, { withFileTypes: true }); }
  catch (error) { if ((error as NodeJS.ErrnoException).code === 'ENOENT') return; throw error; }
  for (const entry of entries) {
    if (CACHE_DIRS.has(entry.name)) continue;
    const from = path.join(source, entry.name);
    const to = path.join(dest, entry.name);
    try {
      if (entry.name === '.bin') {
        if (entryIsDirectory(entry, from)) copyBinSync(from, to);
        continue;
      }
      if (entry.name.startsWith('@') && entryIsDirectory(entry, from)) {
        mkdirSync(to, { recursive: true });
        for (const child of readdirSync(from, { withFileTypes: true })) {
          if (CACHE_DIRS.has(child.name)) continue;
          const childFrom = path.join(from, child.name);
          const childTo = path.join(to, child.name);
          if (entryIsDirectory(child, childFrom)) linkPackage(childFrom, childTo, `${entry.name}/${child.name}`, targets);
          else if (child.isFile()) copyFileSync(childFrom, childTo);
        }
        continue;
      }
      if (entryIsDirectory(entry, from)) linkPackage(from, to, entry.name, targets);
      else if (entry.isFile()) copyFileSync(from, to);
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== 'ENOENT') throw error;
    }
  }
}

/** Recursively copy a node_modules tree, skipping caches and never following links. */
async function copyNodeModules(source: string, dest: string): Promise<void> {
  let info;
  try { info = await lstat(source); }
  catch { return; }
  if (info.isSymbolicLink()) {
    await mkdir(path.dirname(dest), { recursive: true });
    ensureJunction(realpathSync(source), dest);
    return;
  }
  if (!info.isDirectory()) {
    await mkdir(path.dirname(dest), { recursive: true });
    await copyFile(source, dest);
    return;
  }
  try { if ((await lstat(dest)).isSymbolicLink()) removeLinkSync(dest); } catch { /* missing */ }
  await mkdir(dest, { recursive: true });
  let entries: Dirent[];
  try { entries = await readdir(source, { withFileTypes: true }); } catch { return; }
  for (const entry of entries) {
    if (CACHE_DIRS.has(entry.name)) continue;
    await copyNodeModules(path.join(source, entry.name), path.join(dest, entry.name));
  }
}

function fleetTmpEnv(fleetTmp: string): NodeJS.ProcessEnv {
  return {
    TMP: path.join(fleetTmp, 'tmp'),
    TEMP: path.join(fleetTmp, 'tmp'),
    TMPDIR: path.join(fleetTmp, 'tmp'),
    npm_config_cache: path.join(fleetTmp, 'npm-cache'),
    npm_config_tmp: path.join(fleetTmp, 'tmp'),
    VITE_CACHE_DIR: path.join(fleetTmp, 'vite-cache'),
  };
}

async function runNpm(cwd: string, args: string[], env: NodeJS.ProcessEnv): Promise<void> {
  await new Promise<void>((resolve, reject) => {
    // Node refuses to spawn `.cmd` without a shell, so go through cmd.exe on Windows.
    const command = process.platform === 'win32' ? (process.env.ComSpec || 'cmd.exe') : 'npm';
    const commandArgs = process.platform === 'win32' ? ['/d', '/s', '/c', 'npm', ...args] : args;
    const child = spawn(command, commandArgs, {
      cwd: path.win32.resolve(cwd),
      env: { ...process.env, ...env },
      shell: false,
      windowsHide: true,
      stdio: ['ignore', 'ignore', 'pipe'],
    });
    let stderr = '';
    child.stderr?.setEncoding('utf8');
    child.stderr?.on('data', (chunk: string) => { stderr += chunk; });
    child.on('error', reject);
    child.on('close', (code) => {
      if (code === 0) resolve();
      else reject(new Error(stderr || `npm ${args[0] ?? ''} failed (${code ?? -1})`));
    });
  });
}

async function installDeps(worktreePath: string, fleetTmp: string): Promise<void> {
  if (!existsSync(path.join(worktreePath, 'package.json'))) return;
  const args = existsSync(path.join(worktreePath, 'package-lock.json'))
    ? ['ci', '--prefer-offline']
    : ['install', '--prefer-offline'];
  await runNpm(worktreePath, args, fleetTmpEnv(fleetTmp));
}

/**
 * Prepare a fresh worktree so checks and tests can run without touching the
 * primary checkout: private temp/cache dirs, and node_modules resolved through
 * real directories containing per-package junctions.
 */
export async function setupWorktreeDeps(o: {
  repoPath: string; worktreePath: string; depsMode?: DepsMode; commonDir?: string;
}): Promise<{ linkedPaths: string[] }> {
  const depsMode = o.depsMode ?? 'link';
  const fleetTmp = path.join(o.worktreePath, '.fleet-tmp');
  for (const dir of ['tmp', 'npm-cache', 'vite-cache']) {
    await mkdir(path.join(fleetTmp, dir), { recursive: true });
  }
  const commonDir = o.commonDir ?? await commonGitDir(o.repoPath);
  await ensureExcludeEntry(commonDir, '/.fleet-tmp/');

  const linkedPaths: string[] = [];
  if (depsMode === 'none') return { linkedPaths };

  if (depsMode === 'install') {
    await installDeps(o.worktreePath, fleetTmp);
    const rootModules = path.join(o.worktreePath, 'node_modules');
    if (existsSync(rootModules)) {
      linkedPaths.push(rootModules);
      await ensureIgnored(o.worktreePath, commonDir, 'node_modules/');
    }
    return { linkedPaths };
  }

  const dirs = await workspaceDirs(o.repoPath);
  const targets = depsMode === 'link' ? await workspaceTargets(o.worktreePath, dirs) : new Map<string, string>();
  for (const dir of dirs) {
    const rel = dir === '.' ? '' : dir;
    const source = path.join(o.repoPath, rel, 'node_modules');
    let info;
    try { info = await lstat(source); } catch { continue; }
    if (!info.isDirectory()) continue;
    const dest = path.join(o.worktreePath, rel, 'node_modules');
    if (depsMode === 'link') linkNodeModulesSync(source, dest, targets);
    else await copyNodeModules(source, dest);
    linkedPaths.push(dest);
    await ensureIgnored(o.worktreePath, commonDir, rel === '' ? 'node_modules/' : `${rel}/node_modules/`);
  }
  return { linkedPaths };
}

export async function currentBranch(repo: string): Promise<string> {
  return (await checkedGit(repo, ['branch', '--show-current'])).trim();
}

export async function createWorktree(o: {
  repoPath: string; baseBranch: string; branch: string; path: string; depsMode?: DepsMode;
}): Promise<void> {
  const commonDir = await commonGitDir(o.repoPath);
  await withRepoLock(path.win32.dirname(commonDir), async () => {
    await checkedGit(o.repoPath, ['worktree', 'add', '-b', o.branch, path.win32.resolve(o.path), o.baseBranch]);
  });
  await setupWorktreeDeps({
    repoPath: o.repoPath,
    worktreePath: path.win32.resolve(o.path),
    commonDir,
    ...(o.depsMode ? { depsMode: o.depsMode } : {}),
  });
}

/** Largest patch text returned by `diffWorktree`; the file list is always complete. */
export const MAX_PATCH_BYTES = 4 * 1024 * 1024;

export async function diffWorktree(
  wt: string,
  baseBranch: string,
  options?: { includePatch?: boolean },
): Promise<{ files: DiffFile[]; patch: string }> {
  if (!existsSync(wt)) throw new Error(`Worktree not found: ${wt}`);
  const includePatch = options?.includePatch !== false;
  return withWorktreeLock(wt, () => withTemporaryIndex(wt, async (env) => {
    await checkedGit(wt, ['add', '-A'], env);
    // Compare against the fork point, so commits merged into the base later do not show up reversed.
    const base = (await checkedGit(wt, ['merge-base', 'HEAD', baseBranch])).trim();
    const numstat = await checkedGit(wt, ['diff', '--cached', '--numstat', '-z', base, '--'], env);
    const records = numstat.split('\0');
    const files: DiffFile[] = [];
    for (let i = 0; i < records.length && records[i] !== ''; i++) {
      const record = records[i];
      const firstTab = record.indexOf('\t');
      const secondTab = record.indexOf('\t', firstTab + 1);
      let filePath = record.slice(secondTab + 1);
      if (filePath === '') {
        // A rename has an empty path followed by NUL-separated old and new paths.
        i += 2;
        filePath = records[i];
      }
      const added = record.slice(0, firstTab);
      const removed = record.slice(firstTab + 1, secondTab);
      // `git diff --numstat` prints `-` for both counters of a binary (or mode-only) change.
      const binary = added === '-' || removed === '-';
      files.push({ path: filePath, added: binary ? 0 : Number(added), removed: binary ? 0 : Number(removed), ...(binary ? { binary: true } : {}) });
    }
    let patch = '';
    if (includePatch) {
      // The UI only renders a patch; an agent that generated huge text files must not
      // turn one diff request into hundreds of MB of server heap.
      const result = await git(wt, ['diff', '--cached', '--no-ext-diff', base, '--'], env, { maxStdoutBytes: MAX_PATCH_BYTES });
      if (result.code !== 0) throw new Error(result.stderr || `git diff failed (${result.code})`);
      patch = result.truncated
        ? `${result.stdout}\n\n[Fleet: patch truncated at ${MAX_PATCH_BYTES / (1024 * 1024)} MB; open the worktree to see the rest]\n`
        : result.stdout;
    }
    return { files, patch };
  }));
}

export async function commitAll(wt: string, message: string): Promise<boolean> {
  return withWorktreeLock(wt, async () => {
    await checkedGit(wt, ['add', '-A']);
    const diff = await git(wt, ['diff', '--cached', '--quiet']);
    if (diff.code === 0) return false;
    if (diff.code !== 1) throw new Error(diff.stderr);
    await checkedGit(wt, ['commit', '-m', stripBom(message)]);
    return true;
  });
}

/**
 * Reconcile the worker's final HEAD with its Fleet branch and capture any
 * uncommitted edit. A worker that created its own branch keeps its commits;
 * they are moved onto `expectedBranch` when that is a safe fast-forward.
 */
export async function reconcileWorktreeOnFinish(o: {
  repoPath: string;
  worktreePath: string;
  baseBranch: string;
  expectedBranch: string;
  wipOnTimeout?: boolean;
  fallbackMessage: string;
}): Promise<{
  actualBranch: string | null;
  reconciled: boolean;
  commitsAhead: number;
  commitCreated: boolean;
  commitMessage: string | null;
  warning: string | null;
}> {
  const wt = o.worktreePath;
  const branchResult = await git(wt, ['symbolic-ref', '-q', '--short', 'HEAD']);
  const actualBranch = branchResult.code === 0 ? branchResult.stdout.trim() || null : null;

  const countAhead = async (): Promise<number> => {
    const value = await optionalGit(wt, ['rev-list', '--count', `${o.baseBranch}..HEAD`]);
    const count = value === null ? Number.NaN : Number(value);
    return Number.isFinite(count) ? count : 0;
  };

  let commitsAhead = await countAhead();
  let reconciled = false;
  let warning: string | null = null;

  if (actualBranch !== o.expectedBranch) {
    const expectedRev = await optionalGit(wt, ['rev-parse', '--verify', '--quiet', `refs/heads/${o.expectedBranch}`]);
    const baseRev = await optionalGit(wt, ['rev-parse', '--verify', '--quiet', o.baseBranch]);
    const expectedIsAncestor = expectedRev !== null
      && (await git(wt, ['merge-base', '--is-ancestor', o.expectedBranch, 'HEAD'])).code === 0;
    const expectedAtBase = expectedRev !== null && baseRev !== null && expectedRev === baseRev
      && (await git(wt, ['merge-base', '--is-ancestor', o.baseBranch, 'HEAD'])).code === 0;
    if (expectedRev === null || expectedIsAncestor || expectedAtBase) {
      await checkedGit(wt, ['checkout', '-B', o.expectedBranch, 'HEAD']);
      reconciled = true;
    } else {
      warning = `HEAD was on ${actualBranch ?? 'a detached HEAD'} with ${commitsAhead} commit(s); ${o.expectedBranch} has diverged so it was not moved`;
    }
  }

  let message = o.fallbackMessage;
  const messageFile = path.join(wt, '.fleet', 'commit-message.txt');
  try {
    message = stripBom(await readFile(messageFile, 'utf8')).trim();
    await rm(messageFile, { force: true });
    try {
      const fleetDir = path.join(wt, '.fleet');
      if ((await readdir(fleetDir)).length === 0) await rm(fleetDir, { recursive: true, force: true });
    } catch { /* directory already gone */ }
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== 'ENOENT') throw error;
  }
  message = stripBom(message).trim();
  if (message === '') message = stripBom(o.fallbackMessage).trim();
  if (o.wipOnTimeout && !message.startsWith('wip:')) message = `wip: timeout - ${message}`;

  const commitCreated = await commitAll(wt, message);
  const commitMessage = commitCreated ? message : null;

  commitsAhead = await countAhead();
  if (commitsAhead > 0) {
    const raw = await checkedGit(wt, ['log', '-1', '--format=%B']);
    if (raw.charCodeAt(0) === 0xfeff) {
      const cleaned = stripBom(raw).trim();
      await checkedGit(wt, ['commit', '--amend', '--no-edit', '-m', cleaned]);
    }
  }

  return { actualBranch, reconciled, commitsAhead, commitCreated, commitMessage, warning };
}

export function parseStatusZ(output: string): string[] {
  const records = output.split('\0');
  const paths: string[] = [];
  for (let i = 0; i < records.length; i++) {
    const record = records[i];
    if (record === '') continue;
    const status = record.slice(0, 2);
    const file = record.slice(3);
    if (file !== '') paths.push(file);
    if (status.includes('R') || status.includes('C')) i++;
  }
  return paths;
}

function unique(values: string[]): string[] {
  return [...new Set(values)];
}

export async function mergeBranch(o: {
  repoPath: string; baseBranch: string; branch: string; allowDirtyUnrelated?: boolean;
}): Promise<MergeResult> {
  return withWorktreeLock(o.repoPath, async () => {
    const status = (await checkedGit(o.repoPath, ['status', '--porcelain'])).trim();
    if (status !== '' && !o.allowDirtyUnrelated) return { ok: false, reason: 'dirty' };

    if (status !== '' && o.allowDirtyUnrelated) {
      const dirty = parseStatusZ(await checkedGit(o.repoPath, ['status', '--porcelain=v1', '-z', '-uall']));
      const staged = (await checkedGit(o.repoPath, ['diff', '--cached', '--name-only', '-z'])).split('\0').filter(Boolean);
      const mergeBase = await optionalGit(o.repoPath, ['merge-base', o.baseBranch, o.branch]);
      const changed = mergeBase === null
        ? []
        : (await checkedGit(o.repoPath, ['diff', '--name-only', '-z', mergeBase, o.branch])).split('\0').filter(Boolean);
      const changedSet = new Set(changed);
      const overlapping = unique(dirty.filter((file) => changedSet.has(file)));
      if (staged.length > 0 || overlapping.length > 0) {
        const files = unique([...staged, ...overlapping]);
        const message = staged.length > 0
          ? `Staged changes block the merge: ${files.join(', ')}`
          : `These dirty files are also changed by ${o.branch}: ${files.join(', ')}`;
        return { ok: false, reason: 'dirty', files, overlapping, message };
      }
    }

    if (await currentBranch(o.repoPath) !== o.baseBranch) {
      return { ok: false, reason: 'wrong_branch' };
    }
    const merged = await git(o.repoPath, ['merge', '--no-ff', '--no-edit', o.branch]);
    if (merged.code === 0) return { ok: true };
    const files = (await checkedGit(o.repoPath, ['diff', '--name-only', '--diff-filter=U', '-z'])).split('\0').filter(Boolean);
    if (files.length === 0) return { ok: false, reason: 'error', files: [], message: merged.stderr };
    await checkedGit(o.repoPath, ['merge', '--abort']);
    return { ok: false, reason: 'conflict', files };
  });
}

/** Remove junction/symlink entries first so their targets stay untouched. */
function removeLinksIn(dir: string): void {
  let entries: Dirent[];
  try { entries = readdirSync(toFsPath(dir), { withFileTypes: true }); } catch { return; }
  for (const entry of entries) {
    const filePath = path.join(dir, entry.name);
    let info;
    try { info = lstatSync(toFsPath(filePath)); } catch { continue; }
    if (info.isSymbolicLink()) removeLinkSync(filePath);
    else if (info.isDirectory()) removeLinksIn(filePath);
  }
}

export interface WorktreeStateSnapshot {
  head: string;
  status: string;
}

/** Capture read-only git HEAD and porcelain status for capacity retry safety checks. */
export async function snapshotWorktreeState(wt: string): Promise<WorktreeStateSnapshot | null> {
  if (!existsSync(wt)) return null;
  const [head, status] = await Promise.all([
    git(wt, ['rev-parse', '--verify', 'HEAD']),
    git(wt, ['status', '--porcelain=v1', '-z', '-uall']),
  ]);
  if (head.code !== 0 || status.code !== 0) return null;
  return {
    head: head.stdout.trim(),
    status: status.stdout,
  };
}

export function isSameWorktreeState(
  a: WorktreeStateSnapshot | null,
  b: WorktreeStateSnapshot | null,
): boolean {
  if (!a || !b) return false;
  return a.head === b.head && a.status === b.status;
}

export async function removeWorktree(o: {
  repoPath: string; path: string; branch: string; deleteBranch: boolean;
}): Promise<RemoveResult> {
  return withWorktreeLock(o.repoPath, async () => {
    const wt = path.win32.resolve(o.path);
    const nsWt = toFsPath(wt);
    // Never let git (or rm) follow a junction into the primary checkout's
    // node_modules. Removing the link itself is enough.
    removeLinksIn(wt);
    try {
      await checkedGit(o.repoPath, ['-c', 'core.longpaths=true', 'worktree', 'remove', '--force', wt]);
    } catch {
      await git(o.repoPath, ['-c', 'core.longpaths=true', 'worktree', 'prune']).catch(() => {});
      await rm(nsWt, { recursive: true, force: true }).catch(() => {});
      await git(o.repoPath, ['-c', 'core.longpaths=true', 'worktree', 'prune']).catch(() => {});
    }
    const stillExists = existsSync(nsWt);
    if (o.deleteBranch) {
      if (!stillExists) await checkedGit(o.repoPath, ['-c', 'core.longpaths=true', 'branch', '-D', o.branch]);
      else await git(o.repoPath, ['-c', 'core.longpaths=true', 'branch', '-D', o.branch]).catch(() => {});
    }
    return { removed: !stillExists, leftover: stillExists ? wt : null };
  });
}

export async function branchMergedInto(o: {
  repoPath: string; branch: string; base: string;
}): Promise<SyncVerdict> {
  const exists = await git(o.repoPath, ['rev-parse', '--verify', '--quiet', `refs/heads/${o.branch}`]);
  if (exists.code !== 0) return 'missing';

  const ancestor = await git(o.repoPath, ['merge-base', '--is-ancestor', `refs/heads/${o.branch}`, o.base]);
  if (ancestor.code === 0) return 'ancestor';

  const cherry = await git(o.repoPath, ['cherry', o.base, `refs/heads/${o.branch}`]);
  if (cherry.code !== 0) return 'no';

  const lines = cherry.stdout.split(/\r?\n/).map((line) => line.trim()).filter(Boolean);
  return lines.length > 0 && lines.every((line) => line.startsWith('-')) ? 'equivalent' : 'no';
}
