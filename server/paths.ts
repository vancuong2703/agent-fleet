import { mkdirSync } from 'node:fs';
import { homedir } from 'node:os';
import path from 'node:path';

/**
 * Base data directory. Honors FLEET_DATA_DIR on every call (never cached) so
 * tests can point it at a fresh temp dir between cases.
 */
export function dataDir(): string {
  const dir =
    process.env.FLEET_DATA_DIR ??
    path.win32.join(localAppData(), 'agent-fleet');
  mkdirSync(dir, { recursive: true });
  return dir;
}

function localAppData(): string {
  return (
    process.env.LOCALAPPDATA ??
    path.win32.join(process.env.USERPROFILE ?? homedir(), 'AppData', 'Local')
  );
}

export const files = {
  db(): string {
    return path.win32.join(dataDir(), 'fleet.db');
  },
  log(runId: string): string {
    return ensureParent(path.win32.join(dataDir(), 'logs', `${runId}.jsonl`));
  },
  logReadOnly(runId: string): string {
    return path.win32.join(dataDir(), 'logs', `${runId}.jsonl`);
  },
  brief(runId: string): string {
    return ensureParent(path.win32.join(dataDir(), 'briefs', `${runId}.md`));
  },
  worktree(repoName: string, taskId: string, root?: string): string {
    if (root && root.trim()) {
      return path.win32.join(path.win32.resolve(root.trim()), repoName, taskId);
    }
    return path.win32.join(dataDir(), 'worktrees', repoName, taskId);
  },
  token(): string {
    return path.win32.join(dataDir(), 'token');
  },
  config(): string {
    return path.win32.join(dataDir(), 'fleet.config.json');
  },
  connectionHistory(): string {
    return path.win32.join(dataDir(), 'connection-history.json');
  },
};

function ensureParent(file: string): string {
  mkdirSync(path.win32.dirname(file), { recursive: true });
  return file;
}

function normalizeWin32Path(p: string): string {
  const resolved = path.win32.resolve(p);
  const root = path.win32.parse(resolved).root;
  if (resolved.length > root.length && resolved.endsWith('\\')) {
    return resolved.slice(0, -1);
  }
  return resolved;
}

/**
 * Return true if `candidate` equals `parent` or is located inside `parent`
 * (case-insensitive Win32 path comparison).
 */
export function isPathInsideOrEqual(candidate: string, parent: string): boolean {
  const candLower = normalizeWin32Path(candidate).toLowerCase();
  const parentLower = normalizeWin32Path(parent).toLowerCase();
  if (candLower === parentLower) return true;
  const prefix = parentLower.endsWith('\\') ? parentLower : `${parentLower}\\`;
  return candLower.startsWith(prefix);
}
