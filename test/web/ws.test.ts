import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import { busUrl, connectBus } from '../../web/src/ws.js';

class FakeSocket {
  static instances: FakeSocket[] = [];
  onopen: (()=>void) | null = null;
  onclose: (()=>void) | null = null;
  onerror: ((event: Event)=>void) | null = null;
  onmessage: ((event: {data:string})=>void) | null = null;
  close = vi.fn(() => this.onclose?.());
  constructor(public url: string) { FakeSocket.instances.push(this); }
}

beforeEach(() => {
  vi.useFakeTimers();
  FakeSocket.instances = [];
  vi.stubGlobal('window', { location:{protocol:'http:',host:'127.0.0.1:4500'},setTimeout,clearTimeout });
  vi.stubGlobal('WebSocket', FakeSocket);
});
afterEach(() => {vi.useRealTimers();vi.unstubAllGlobals();});

describe('live bus reconnection', () => {
  test('forwards model usage updates and ignores malformed usage rows', () => {
    const onMessage = vi.fn();
    const stop = connectBus({ onMessage });
    const socket = FakeSocket.instances[0]!;
    const message = { type: 'modelUsage', taskId: 't-live', row: {
      runId: 'r-live', taskId: 't-live', agent: 'opencode', model: 'route/free', provider: 'pool',
      day: '2026-11-13', inputTokens: 1000, cachedInputTokens: 800, outputTokens: 100,
      reasoningTokens: null, tokenSource: 'reported', credits: null, billable: false,
      creditSource: null, updatedAt: 1,
    } };
    socket.onmessage?.({ data: JSON.stringify(message) });
    socket.onmessage?.({ data: JSON.stringify({ ...message, row: { ...message.row, inputTokens: 2000 } }) });
    for (const row of [null, {}, { ...message.row, taskId: 'other' }, { ...message.row, model: null }, { ...message.row, inputTokens: -1 }]) {
      socket.onmessage?.({ data: JSON.stringify({ ...message, row }) });
    }
    expect(onMessage).toHaveBeenCalledTimes(2);
    expect(onMessage).toHaveBeenNthCalledWith(1, message);
    expect(onMessage.mock.calls[1]![0].row.inputTokens).toBe(2000);
    stop();
  });
  test('forwards dashboard refreshes for all tools or a specific tool', () => {
    const onMessage = vi.fn();
    const stop = connectBus({ onMessage });
    const socket = FakeSocket.instances[0]!;
    const all = { type: 'dashboardUpdated' };
    const agy = { ...all, agent: 'agy' };
    for (const frame of [all, agy, { ...all, agent: 'fake' }, { ...all, agent: null }]) {
      socket.onmessage?.({ data: JSON.stringify(frame) });
    }
    expect(onMessage.mock.calls).toEqual([[all], [agy]]);
    stop();
  });
  test('chooses secure websocket on HTTPS', () => {
    expect(busUrl({protocol:'https:',host:'example.test'})).toBe('wss://example.test/ws');
  });
  test('unmount cancels queued reconnect and stale callbacks cannot create sockets', () => {
    const stop = connectBus({onMessage:vi.fn()});
    const first = FakeSocket.instances[0]!;
    first.onclose?.();
    stop();
    vi.advanceTimersByTime(60_000);
    first.onclose?.();
    expect(FakeSocket.instances).toHaveLength(1);
    expect(vi.getTimerCount()).toBe(0);
  });
  test('reconnects, resets backoff after open and ignores malformed messages', () => {
    const onMessage = vi.fn();
    const onOpen = vi.fn();
    const stop = connectBus({onMessage,onOpen});
    FakeSocket.instances[0]!.onclose?.();
    vi.advanceTimersByTime(500);
    const second = FakeSocket.instances[1]!;
    second.onopen?.();
    second.onmessage?.({data:'invalid'});
    second.onmessage?.({data:'{}'});
    second.onmessage?.({data:'{"type":"future-message"}'});
    second.onmessage?.({data:'{"type":"event","taskId":"t","stored":{}}'});
    second.onmessage?.({data:'{"type":"plan","plan":{"id":"p"}}'});
    expect(onMessage).toHaveBeenCalledTimes(1);
    expect(onOpen).toHaveBeenCalledTimes(1);
    FakeSocket.instances[0]!.onmessage?.({data:'{"type":"plan"}'});
    expect(onMessage).toHaveBeenCalledTimes(1);
    second.onclose?.();
    vi.advanceTimersByTime(500);
    expect(FakeSocket.instances).toHaveLength(3);
    stop();
  });
});
