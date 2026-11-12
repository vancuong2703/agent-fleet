import type { Plan, Task, TaskStatus } from '../../../shared/types.js';

export interface JobGroup {
  planId: string;
  name: string;
  color: string;
  tasks: Task[];
  latestAt: number;
  counts: Partial<Record<TaskStatus, number>>;
}

/** Jobs whose plan was deleted still belong to one visible batch. */
export const UNKNOWN_GROUP_ID = '__unknown-plan__';
export const UNKNOWN_GROUP_NAME = 'Không rõ đợt';
export const GROUP_COLOR_COUNT = 8;

/** Stable hash of the plan id into the eight `--group-N` colours. */
export function planColor(planId: string): string {
  let hash = 0x811c9dc5;
  for (let index = 0; index < planId.length; index += 1) {
    hash ^= planId.charCodeAt(index);
    hash = Math.imul(hash, 0x01000193);
  }
  return `var(--group-${((hash >>> 0) % GROUP_COLOR_COUNT) + 1})`;
}

/** One group per plan, newest batch first; task order inside a group is kept. */
export function groupJobs(tasks: Task[], planById: Map<string, Plan>): JobGroup[] {
  const groups = new Map<string, JobGroup>();
  for (const task of tasks) {
    const plan = planById.get(task.planId);
    const key = plan ? plan.id : UNKNOWN_GROUP_ID;
    let group = groups.get(key);
    if (!group) {
      group = { planId: key, name: plan?.name ?? UNKNOWN_GROUP_NAME, color: planColor(key), tasks: [], latestAt: task.createdAt, counts: {} };
      groups.set(key, group);
    }
    group.tasks.push(task);
    group.latestAt = Math.max(group.latestAt, task.createdAt);
    group.counts[task.status] = (group.counts[task.status] ?? 0) + 1;
  }
  return [...groups.values()].sort((a, b) => b.latestAt - a.latestAt);
}
