import { readFile } from 'node:fs/promises';
import path from 'node:path';
import { Command, InvalidArgumentError, Option } from 'commander';
import type { BenchInput, BenchScore, ReviewInput, TaskReview } from '../shared/eval.js';
import { apiRequest, ensureServer } from './client.js';

function score(value: string): number {
  const n = Number(value);
  if (!value.trim() || !Number.isFinite(n)) throw new InvalidArgumentError('Expected a finite numeric score.');
  return n;
}
function reviewScore(value: string): number {
  const n = score(value);
  if (n < 0 || n > 10) throw new InvalidArgumentError('Review score must be between 0 and 10.');
  return n;
}
function defects(value: string): number {
  const n = Number(value);
  if (!/^\d+$/.test(value) || !Number.isSafeInteger(n)) throw new InvalidArgumentError('Defects must be a nonnegative integer.');
  return n;
}
function measuredAt(value: string): number {
  if (!/^\d{4}-\d{2}-\d{2}(?:T.*)?$/.test(value)) throw new InvalidArgumentError('Use an ISO date such as 2026-11-11.');
  const n = Date.parse(value);
  if (!Number.isFinite(n) || new Date(n).toISOString().slice(0, 10) !== value.slice(0, 10)) throw new InvalidArgumentError('Invalid measurement date.');
  return n;
}
export function registerEvalCommands(program: Command): void {
  const print = (value: unknown, lines: () => string[]) => {
    if (program.opts().json) console.log(JSON.stringify(value, null, 2));
    else for (const line of lines()) console.log(line);
  };
  const reviewLine = (r: TaskReview) => `${r.id}  ${r.taskId}  ${r.model ?? 'unknown'}  ${r.verdict}  score ${r.score ?? '—'}/10  defects ${r.defects}${r.note ? `  ${r.note}` : ''}`;
  program.command('review <taskId>').description('Add or replace your review of a task run')
    .option('--score <number>', 'Leader score (0–10)', reviewScore)
    .option('--defects <count>', 'Defects found by the leader', defects)
    .addOption(new Option('--verdict <verdict>', 'Review result').choices(['pass', 'partial', 'fail']).makeOptionMandatory())
    .option('--category <category>').option('--note <text>').option('--run <runId>')
    .action(async (taskId: string, opts: { score?: number; defects?: number; verdict: ReviewInput['verdict']; category?: string; note?: string; run?: string }) => {
      const { run: runId, ...input } = opts;
      const r = await apiRequest<TaskReview>(await ensureServer(), `/api/tasks/${encodeURIComponent(taskId)}/review`, { ...input, runId });
      print(r, () => [reviewLine(r)]);
    });
  program.command('reviews').description('List leader reviews').option('--model <id>')
    .action(async (opts: { model?: string }) => {
      const r = await apiRequest<TaskReview[]>(await ensureServer(), `/api/reviews${opts.model ? `?model=${encodeURIComponent(opts.model)}` : ''}`);
      print(r, () => r.map(reviewLine));
    });
  const bench = program.command('bench').description('Manage local and published model benchmarks');
  const benchLine = (r: BenchScore) => `${r.id}  ${r.model}  ${r.benchmark}  ${r.score} ${r.scale ?? ''}  ${r.source}  ${new Date(r.measuredAt).toISOString().slice(0, 10)}${r.url ? `  ${r.url}` : ''}`;
  bench.command('add').requiredOption('--model <id>').requiredOption('--benchmark <name>')
    .requiredOption('--score <number>', 'Benchmark score', score).option('--scale <scale>')
    .addOption(new Option('--source <source>').choices(['local', 'web']).makeOptionMandatory())
    .option('--url <url>').option('--at <date>', 'ISO measurement date', measuredAt)
    .option('--evaluator <name>').option('--task <id>').option('--note <text>')
    .option('--agent <id>').option('--provider <id>')
    .action(async (opts: BenchInput & { at?: number; task?: string }) => {
      const { at, task, ...input } = opts;
      const r = await apiRequest<BenchScore>(await ensureServer(), '/api/bench-scores', { ...input, measuredAt: at, taskId: task });
      print(r, () => [benchLine(r)]);
    });
  bench.command('import <file>').description('Atomically import a JSON array of benchmark records')
    .action(async (file: string) => {
      const input: unknown = JSON.parse(await readFile(path.resolve(file), 'utf8'));
      if (!Array.isArray(input)) throw new Error('Benchmark import must contain a JSON array.');
      const r = await apiRequest<BenchScore[]>(await ensureServer(), '/api/bench-scores/import', input);
      print(r, () => [`Imported ${r.length} benchmark scores.`, ...r.map(benchLine)]);
    });
  bench.command('list').option('--model <id>').action(async (opts: { model?: string }) => {
    const r = await apiRequest<BenchScore[]>(await ensureServer(), `/api/bench-scores${opts.model ? `?model=${encodeURIComponent(opts.model)}` : ''}`);
    print(r, () => r.map(benchLine));
  });
}
