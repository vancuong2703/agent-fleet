import { countTokens as countO200k } from 'gpt-tokenizer/encoding/o200k_base';

import type { FleetEvent } from '../shared/types.js';
import { asRecord, asString, parseJsonRecord } from './adapters/util.js';

/** Guard against pathological input; above this the meter reports "unknown", never a guess. */
const MAX_TEXT_LENGTH = 2_000_000;

type UsageEvent = Extract<FleetEvent, { kind: 'usage' }>;

/**
 * Token count with the `o200k_base` encoding, or null when the text is too long
 * or the tokenizer throws. An empty string is a real zero.
 */
export function countTokens(text: string): number | null {
  if (text.length === 0) return 0;
  if (text.length > MAX_TEXT_LENGTH) return null;
  try {
    const tokens = countO200k(text);
    return Number.isFinite(tokens) ? tokens : null;
  } catch {
    return null;
  }
}

/** Flatten a tool_result `content` value (a string, or text blocks) into plain text. */
function textOfContent(value: unknown): string | null {
  if (typeof value === 'string') return value;
  if (Array.isArray(value)) {
    return value
      .map((item) => {
        const block = asRecord(item);
        return block ? (asString(block.text) ?? '') : '';
      })
      .join('');
  }
  return null;
}

/**
 * Qoder `qodercli -o stream-json` reports zero tokens, so Fleet measures the
 * new content it sees on the stream instead. Output is text + thinking + the
 * JSON input of every `tool_use`; input is the brief plus `tool_result` text.
 *
 * Each returned event is `attributionOnly`, so it assigns tokens to a model
 * without touching the run totals. Repeated snapshots of the same message are
 * counted once, and only the suffix that is new to the stream is metered.
 */
export function createQoderMeter(brief: string): (line: string) => UsageEvent[] {
  const countedBlocks = new Map<string, Map<string, string>>();
  const seenToolUse = new Set<string>();
  const seenToolResult = new Set<string>();
  let briefCounted = false;
  let lastModel: string | undefined;

  function freshText(messageId: string, blockKey: string, next: string): number {
    let blocks = countedBlocks.get(messageId);
    if (!blocks) {
      blocks = new Map();
      countedBlocks.set(messageId, blocks);
    }
    const previous = blocks.get(blockKey) ?? '';
    blocks.set(blockKey, next);

    const fresh =
      next === previous
        ? ''
        : previous.length > 0 && next.startsWith(previous)
          ? next.slice(previous.length)
          : next;
    if (fresh.length === 0) return 0;
    return countTokens(fresh) ?? 0;
  }

  function usageEvent(id: string, inputTokens: number, outputTokens: number): UsageEvent {
    const event: UsageEvent = {
      kind: 'usage',
      tokenSource: 'measured',
      attributionOnly: true,
      usageScope: 'delta',
      usageId: `${id}:measured`,
    };
    if (lastModel !== undefined) event.model = lastModel;
    if (inputTokens > 0) event.inputTokens = inputTokens;
    if (outputTokens > 0) event.outputTokens = outputTokens;
    return event;
  }

  function assistant(record: Record<string, unknown>): UsageEvent[] {
    const message = asRecord(record.message);
    if (!message) return [];
    const id = asString(message.id);
    if (id === undefined) return [];

    const model = asString(message.model);
    if (model !== undefined) lastModel = model;

    const content = Array.isArray(message.content) ? message.content : [];
    let output = 0;
    content.forEach((raw, index) => {
      const part = asRecord(raw);
      if (!part) return;
      switch (asString(part.type)) {
        case 'text':
          output += freshText(id, `${index}:text`, asString(part.text) ?? '');
          break;
        case 'thinking':
          output += freshText(id, `${index}:thinking`, asString(part.thinking) ?? '');
          break;
        case 'tool_use': {
          const toolId = asString(part.id);
          if (toolId === undefined) return;
          const key = `${id}\u0000${toolId}`;
          if (seenToolUse.has(key)) return;
          seenToolUse.add(key);
          if (part.input === undefined) return;
          output += countTokens(JSON.stringify(part.input)) ?? 0;
          break;
        }
        default:
          break;
      }
    });

    let input = 0;
    if (!briefCounted) {
      briefCounted = true;
      input += countTokens(brief) ?? 0;
    }

    return output === 0 && input === 0 ? [] : [usageEvent(id, input, output)];
  }

  function user(record: Record<string, unknown>): UsageEvent[] {
    const message = asRecord(record.message);
    const content = message && Array.isArray(message.content) ? message.content : [];

    let input = 0;
    let resultId: string | undefined;
    for (const raw of content) {
      const part = asRecord(raw);
      if (!part || asString(part.type) !== 'tool_result') continue;
      const toolUseId = asString(part.tool_use_id);
      const dedupeKey = toolUseId ?? `#${seenToolResult.size}`;
      if (seenToolResult.has(dedupeKey)) continue;
      seenToolResult.add(dedupeKey);
      const text = textOfContent(part.content);
      if (text === null) continue;
      input += countTokens(text) ?? 0;
      resultId ??= toolUseId;
    }

    if (input === 0) return [];
    const id = asString(message?.id) ?? resultId ?? 'tool_result';
    return [usageEvent(id, input, 0)];
  }

  return (line: string): UsageEvent[] => {
    const record = parseJsonRecord(line);
    if (!record) return [];
    switch (asString(record.type)) {
      case 'assistant':
        return assistant(record);
      case 'user':
        return user(record);
      default:
        return [];
    }
  };
}
