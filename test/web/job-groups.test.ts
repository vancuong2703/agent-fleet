import { describe, expect, test } from 'vitest';
import { UNKNOWN_GROUP_NAME, groupJobs, planColor } from '../../web/src/ui/job-groups.js';
import type { Plan, Task, TaskStatus } from '../../shared/types.js';

const plan = (id: string, name: string): Plan => ({ id, name, slug: id, repoPath: 'C:\\repo', baseBranch: 'main', createdAt: 0 });

const task = (id: string, planId: string, createdAt: number, status: TaskStatus = 'merged'): Task => ({
  id, planId, title: id, agent: 'fake', status, branch: `fleet/${id}`, worktreePath: `C:\\wt\\${id}`, checkCmd: null, createdAt, finishedAt: null,
});

describe('groupJobs', () => {
  test('one group per plan, the batch with the newest job first, input order kept inside', () => {
    const plans = new Map([['p1', plan('p1', 'alpha')], ['p2', plan('p2', 'beta')]]);
    const groups = groupJobs([task('t1', 'p1', 100), task('t2', 'p2', 300), task('t3', 'p1', 200)], plans);
    expect(groups.map(group => group.name)).toEqual(['beta', 'alpha']);
    expect(groups[0].latestAt).toBe(300);
    expect(groups[1].latestAt).toBe(200);
    expect(groups[1].tasks.map(entry => entry.id)).toEqual(['t1', 't3']);
    expect(groups[1].counts).toEqual({ merged: 2 });
    expect(groups[0].color).toBe(planColor('p2'));
  });

  test('a job whose plan is gone stays visible under the unknown batch', () => {
    const plans = new Map([['p1', plan('p1', 'alpha')]]);
    const groups = groupJobs([task('t1', 'gone', 100), task('t2', 'gone-too', 200, 'failed'), task('t3', 'p1', 300)], plans);
    expect(groups.map(group => group.name)).toEqual(['alpha', UNKNOWN_GROUP_NAME]);
    expect(groups[1].tasks.map(entry => entry.id)).toEqual(['t1', 't2']);
    expect(groups[1].counts).toEqual({ merged: 1, failed: 1 });
    expect(groups[1].planId).not.toBe('gone');
  });

  test('no jobs means no groups', () => {
    expect(groupJobs([], new Map())).toEqual([]);
  });
});

describe('planColor', () => {
  test('is stable for one plan id and picks one of the eight group variables', () => {
    expect(planColor('x')).toBe(planColor('x'));
    for (const id of ['p-reference', 'alpha', '', 'fleet/2-7-16']) expect(planColor(id)).toMatch(/^var\(--group-[1-8]\)$/);
  });

  test('neighbouring plan ids do not all land on one colour', () => {
    const colors = new Set(['plan-a', 'plan-b', 'plan-c', 'plan-d', 'plan-e'].map(planColor));
    expect(colors.size).toBeGreaterThan(1);
  });
});
