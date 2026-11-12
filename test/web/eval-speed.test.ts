import { describe, expect, test } from 'vitest';
import { DASH, formatTps, speedConfidence } from '../../web/src/ui/eval-format.js';

describe('tok/s stays readable and honest about sample count', () => {
  test('whole numbers from 10, one decimal below that', () => {
    expect(formatTps(63.04)).toBe('63');
    expect(formatTps(6.14)).toBe('6.1');
    expect(formatTps(null)).toBe(DASH);
    expect(formatTps(undefined)).toBe(DASH);
    expect(formatTps(NaN)).toBe(DASH);
  });
  test('a measured zero is a value, not the unknown dash', () => {
    expect(formatTps(0)).toBe('0.0');
  });
  test('fewer than three samples read as low confidence', () => {
    expect(speedConfidence(1)).toBe('low');
    expect(speedConfidence(2)).toBe('low');
    expect(speedConfidence(3)).toBe('ok');
    expect(speedConfidence(0)).toBe('low');
  });
});
