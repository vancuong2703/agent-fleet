/**
 * Contract for the Jobs list "Files" column: a cheap per-task summary of the
 * changed files, served by `GET /api/tasks/file-counts` for every task at once,
 * so each row can show its count without opening the task.
 */
export interface TaskFileCount {
  /** Changed files (text + binary). */
  files: number;
  /** Of `files`, how many are binary (numstat `-`). */
  binary: number;
  /** Lines added / removed across text files. */
  added: number;
  removed: number;
  /** When this summary was computed (ms epoch). */
  at: number;
  /**
   * `live`: computed from the worktree (running / review / failed… tasks);
   * `snapshot`: the list saved before merge/discard (2.7.12+).
   */
  source: 'live' | 'snapshot';
}

/** Response of `GET /api/tasks/file-counts`. A task with no data (worktree gone, no snapshot, or diff failed) is omitted. */
export interface TaskFileCountsResponse {
  counts: Record<string, TaskFileCount>;
}

/** Summarize a diff file list into a {@link TaskFileCount}. Pure; shared by server and tests. */
export function summarizeFiles(
  files: ReadonlyArray<{ added: number; removed: number; binary?: boolean }>,
  source: TaskFileCount['source'],
  at: number,
): TaskFileCount {
  let binary = 0;
  let added = 0;
  let removed = 0;
  for (const file of files) {
    if (file.binary === true) binary += 1;
    else { added += file.added; removed += file.removed; }
  }
  return { files: files.length, binary, added, removed, at, source };
}
