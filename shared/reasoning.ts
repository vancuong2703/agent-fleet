export const REASONING_LEVELS = ['off', 'none', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max', 'ultra'] as const;
export interface ReasoningOptions { levels: string[]; current: string | null; source: string; }
export function isReasoningLevel(value: unknown): value is string {
  return typeof value === 'string' && (REASONING_LEVELS as readonly string[]).includes(value);
}
