import { describe, expect, test } from 'vitest';
import type { FleetEvent } from '../../shared/types.js';
import { configuredModel, isAutoModel, parseFallbackModelNotice, reportedConcreteModel, withMetadata } from '../../server/adapters/metadata.js';
import { getAdapter } from '../../server/adapters/index.js';

const usage = (events: FleetEvent[]) => events.filter((event) => event.kind === 'usage');

describe('explicit model and provider usage metadata', () => {
  test('records configuration without guessing and last flag wins', () => {
    expect(configuredModel([])).toBeNull();
    expect(configuredModel(['--model', 'small', '-c', 'model="larger"'])).toBe('larger');
    expect(configuredModel(['-m', 'one', '--model=two'])).toBe('two');
    expect(configuredModel(['--model', '--json'])).toBeNull();
  });

  test('reported model changes are emitted once while normal parser output survives', () => {
    const parse = withMetadata(getAdapter('qodercli').createParser(), 'qodercli');
    const line = (model: string, text: string) => JSON.stringify({ type: 'assistant', message: { model, content: [{ type: 'text', text }] } });
    expect(parse(line('qwen-small', 'hello'), 'stdout')).toEqual([
      { kind: 'model', model: 'qwen-small', source: 'reported' }, { kind: 'message', text: 'hello' },
    ]);
    expect(parse(line('qwen-small', 'next'), 'stdout')).toEqual([{ kind: 'message', text: 'next' }]);
    expect(parse(line('qwen-large', 'last'), 'stdout')[0]).toMatchObject({ kind: 'model', model: 'qwen-large' });
  });

  test('an init model and a runtime model are both retained without aliasing', () => {
    const parse = withMetadata(getAdapter('qodercli').createParser(), 'qodercli');
    const init = JSON.stringify({ type: 'system', subtype: 'init', model: 'Qwen3.8-Flash', session_id: 's1' });
    expect(parse(init, 'stdout')).toEqual([
      { kind: 'model', model: 'Qwen3.8-Flash', source: 'reported' }, { kind: 'session', id: 's1' },
    ]);
    const message = JSON.stringify({ type: 'assistant', message: { id: 'm1', model: 'qfmodel', usage: { credits: 0, billable: false }, content: [] } });
    const events = parse(message, 'stdout');
    expect(events[0]).toEqual({ kind: 'model', model: 'qfmodel', source: 'reported' });
    expect(events[1]).toMatchObject({ kind: 'usage', credits: 0, reportedCredits: 0, billable: false, usageId: 'm1', model: 'qfmodel' });
  });

  test('Qoder credits are deduplicated by message ID; zero counts and negatives are dropped', () => {
    const parse = withMetadata(getAdapter('qodercli').createParser(), 'qodercli');
    const line = (id: string, credits?: number, extra: Record<string, unknown> = {}) =>
      JSON.stringify({ type: 'assistant', message: { id, model: 'qfmodel', usage: { credits, ...extra }, content: [] } });
    expect(usage(parse(line('one'), 'stdout'))).toHaveLength(0);
    expect(usage(parse(line('one', 0.25), 'stdout'))[0]).toMatchObject({ kind: 'usage', credits: 0.25, reportedCredits: 0.25, usageId: 'one', model: 'qfmodel' });
    expect(usage(parse(line('one', 0.25), 'stdout'))).toHaveLength(0);
    expect(usage(parse(line('zero', 0), 'stdout'))).toHaveLength(1);
    expect(usage(parse(line('negative', -1), 'stdout'))).toHaveLength(0);
    expect(usage(parse(line('nonbillable', 0.17, { billable: false, original_credits: 0.17 }), 'stdout'))[0])
      .toMatchObject({ credits: 0, reportedCredits: 0.17, billable: false });
  });

  test('Qoder per-message tokens are attributionOnly and the result total overrides charged credits', () => {
    const parse = withMetadata(getAdapter('qodercli').createParser(), 'qodercli');
    const message = parse(JSON.stringify({ type: 'assistant', message: { id: 'm1', model: 'qfmodel', usage: { credits: 2, billable: true, input_tokens: 7, output_tokens: 3 }, content: [] } }), 'stdout');
    expect(message).toEqual(expect.arrayContaining([
      expect.objectContaining({ kind: 'usage', credits: 2, reportedCredits: 2, model: 'qfmodel' }),
      expect.objectContaining({ kind: 'usage', inputTokens: 7, outputTokens: 3, attributionOnly: true, model: 'qfmodel' }),
    ]));
    const result = parse(JSON.stringify({ type: 'result', total_credits: 0, usage: { input_tokens: 5, output_tokens: 1 } }), 'stdout');
    expect(result).toEqual(expect.arrayContaining([
      { kind: 'usage', credits: 0, usageScope: 'cumulative', usageId: 'result' },
      { kind: 'usage', inputTokens: 5, outputTokens: 1 },
    ]));
  });

  test('usage events inherit the current model and provider without inventing fields', () => {
    const parse = withMetadata(getAdapter('opencode').createParser(), 'opencode');
    expect(parse(JSON.stringify({ type: 'step_start', part: { model: { modelID: 'small', providerID: 'vendor' } } }), 'stdout'))
      .toEqual(expect.arrayContaining([{ kind: 'model', model: 'small', provider: 'vendor', source: 'reported' }]));
    expect(usage(parse(JSON.stringify({ type: 'step_finish', part: { cost: 0.5, tokens: { input: 10, output: 2 } } }), 'stdout'))[0])
      .toEqual({ kind: 'usage', inputIncludesCache: true, inputTokens: 10, outputTokens: 2, tokenSource: 'reported', costUsd: 0.5, model: 'small', provider: 'vendor' });
  });

  test('Codex usage without model metadata stays unknown and keeps unparsed lines raw', () => {
    const parse = withMetadata(getAdapter('codex').createParser(), 'codex');
    expect(parse(JSON.stringify({ type: 'turn.completed', usage: { input_tokens: 5, output_tokens: 1 } }), 'stdout'))
      .toEqual([{ kind: 'usage', inputTokens: 5, outputTokens: 1, tokenSource: 'reported' }]);
    expect(parse('unstructured text', 'stderr')).toEqual([{ kind: 'raw', stream: 'stderr', text: 'unstructured text' }]);
  });

  test('OpenCode provider/model object is preserved and never guessed', () => {
    const parse = withMetadata(getAdapter('opencode').createParser(), 'opencode');
    expect(parse('{"type":"step_start","part":{"model":{"modelID":"small","providerID":"vendor"}}}', 'stdout')[0])
      .toEqual({ kind: 'model', model: 'small', provider: 'vendor', source: 'reported' });
  });
});

describe('Qoder auto must not mask the concrete reported model (#11)', () => {
  const qoder = () => withMetadata(getAdapter('qodercli').createParser(), 'qodercli');
  const init = (model: string) => JSON.stringify({ type: 'system', subtype: 'init', model, session_id: 's1' });
  const assistant = (id: string, model: string, credits = 0.5) =>
    JSON.stringify({ type: 'assistant', message: { id, model, usage: { credits, billable: true }, content: [] } });

  test('a later auto label keeps the concrete model for attribution and emits no auto event', () => {
    const parse = qoder();
    parse(init('Qwen3.8-Flash'), 'stdout');
    const events = parse(assistant('m1', 'Auto'), 'stdout');
    expect(events.some(event => event.kind === 'model')).toBe(false);
    expect(usage(events)[0]).toMatchObject({ kind: 'usage', credits: 0.5, model: 'Qwen3.8-Flash' });
  });

  test('auto reported before any concrete model is still surfaced, then the concrete model wins', () => {
    const parse = qoder();
    const first = parse(assistant('m1', 'auto', 0.2), 'stdout');
    expect(first[0]).toEqual({ kind: 'model', model: 'auto', source: 'reported' });
    const second = parse(assistant('m2', 'qfmodel', 0.3), 'stdout');
    expect(second[0]).toEqual({ kind: 'model', model: 'qfmodel', source: 'reported' });
    expect(usage(second)[0]).toMatchObject({ model: 'qfmodel', credits: 0.3 });
  });

  test('result.modelUsage drops the auto key when a concrete model is known', () => {
    const parse = qoder();
    parse(init('Qwen3.8-Flash'), 'stdout');
    const events = parse(JSON.stringify({ type: 'result', total_credits: 1, modelUsage: { auto: { credits: 1 }, qfmodel: { credits: 1 } } }), 'stdout');
    const models = events.filter(event => event.kind === 'model').map(event => (event as { model: string }).model);
    expect(models).toContain('qfmodel');
    expect(models).not.toContain('auto');
  });

  test('result.modelUsage with only auto and no concrete model still reports auto', () => {
    const parse = qoder();
    const events = parse(JSON.stringify({ type: 'result', total_credits: 1, modelUsage: { auto: { credits: 1 } } }), 'stdout');
    expect(events.filter(event => event.kind === 'model')).toEqual([{ kind: 'model', model: 'auto', source: 'reported' }]);
  });

  test('the real fixture stream attributes credits to qfmodel, never auto', () => {
    const parse = qoder();
    const lines = [
      { type: 'assistant', message: { id: 'flash-1', model: 'qfmodel', content: [{ type: 'text', text: 'Checking.' }] } },
      { type: 'assistant', message: { id: 'flash-2', model: 'auto', usage: { credits: 0.1247, billable: true }, content: [{ type: 'text', text: 'Ready.' }] } },
      { type: 'result', total_credits: 0.1247, result: 'OK' },
    ];
    const events = lines.flatMap(line => parse(JSON.stringify(line), 'stdout'));
    expect(events.filter(event => event.kind === 'model').map(event => (event as { model: string }).model)).toEqual(['qfmodel']);
    expect(usage(events).find(event => event.credits === 0.1247 && event.usageScope !== 'cumulative')).toMatchObject({ model: 'qfmodel' });
  });
});

describe('reportedConcreteModel extracts the real CLI model (#11)', () => {
  const reported = (model: string): FleetEvent => ({ kind: 'model', model, source: 'reported' });

  test('prefers a concrete display name over auto/unknown and internal aliases', () => {
    expect(reportedConcreteModel([reported('auto'), reported('Qwen3.8-Flash'), { kind: 'usage', model: 'qfmodel' }])).toBe('Qwen3.8-Flash');
  });

  test('falls back to the internal reported id when only aliases were reported', () => {
    expect(reportedConcreteModel([reported('auto'), reported('dfmodel')])).toBe('dfmodel');
    expect(reportedConcreteModel([reported('qfmodel')])).toBe('qfmodel');
  });

  test('surfaces a report that differs from the explicitly selected model', () => {
    expect(reportedConcreteModel([reported('dfmodel')], 'Qwen4-Max-Preview')).toBe('dfmodel');
  });

  test('ignores selected/configured echoes and returns null when nothing concrete was reported', () => {
    expect(reportedConcreteModel([{ kind: 'model', model: 'Qwen4-Max-Preview', source: 'selected' }, reported('dfmodel')])).toBe('dfmodel');
    expect(reportedConcreteModel([reported('auto'), { kind: 'usage', model: 'unknown' }])).toBeNull();
    expect(reportedConcreteModel([])).toBeNull();
  });

  test('uses the selection only to break ties between equally concrete reports', () => {
    expect(reportedConcreteModel([reported('DeepSeek-Flash'), reported('Qwen3.8-Flash')], 'Qwen3.8-Flash')).toBe('Qwen3.8-Flash');
    expect(reportedConcreteModel([reported('DeepSeek-Flash'), reported('Qwen3.8-Flash')], null)).toBe('DeepSeek-Flash');
  });

  test('returns "auto" when an explicit non-auto model fell back to CLI auto (#11)', () => {
    expect(reportedConcreteModel([reported('auto')], 'Qwen4-Max-Preview')).toBe('auto');
    expect(reportedConcreteModel([reported('auto')], 'auto')).toBeNull();
    expect(reportedConcreteModel([reported('auto')], null)).toBeNull();
  });

  test('captures Qoder stderr fallback-to-auto notices without duplicating later auto reports', () => {
    const parse = withMetadata(getAdapter('qodercli').createParser(), 'qodercli');
    const notice = 'Model "Qwen4-Max-Preview" is not available right now; using "auto" instead. Use /model to choose another model.';
    const first = parse(notice, 'stderr');
    expect(first).toContainEqual({ kind: 'model', model: 'auto', source: 'reported' });
    expect(first).toContainEqual({ kind: 'raw', stream: 'stderr', text: notice });
    const second = parse(JSON.stringify({ type: 'assistant', message: { id: 'a1', model: 'auto', content: [{ type: 'text', text: 'ok' }] } }), 'stdout');
    expect(second.filter((e) => e.kind === 'model')).toEqual([]);
    expect(reportedConcreteModel([...first, ...second], 'Qwen4-Max-Preview')).toBe('auto');
  });

  test('parseFallbackModelNotice and withMetadata catch "not in the listed models" notice', () => {
    const notice = 'Model "Qwen4-Max-Preview" is not in the listed models; falling back to auto for this session';
    expect(parseFallbackModelNotice(notice)).toBe('auto');

    const parse = withMetadata(getAdapter('qodercli').createParser(), 'qodercli', { selectedModel: 'Qwen4-Max-Preview' });
    const events = parse(notice, 'stderr');
    expect(events).toContainEqual({ kind: 'model', model: 'auto', source: 'reported' });
    expect(events).toContainEqual({ kind: 'raw', stream: 'stderr', text: notice });
    expect(reportedConcreteModel(events, 'Qwen4-Max-Preview')).toBe('auto');
  });

  test('resumed session scenario (r-0q3y2d): init auto with selectedModel blocks cumulative modelUsage and reports auto', () => {
    const parse = withMetadata(getAdapter('qodercli').createParser(), 'qodercli', { selectedModel: 'Qwen4-Max-Preview' });
    const initLine = JSON.stringify({ type: 'system', subtype: 'init', model: 'auto', session_id: 'r-0q3y2d' });
    const initEvents = parse(initLine, 'stdout');
    expect(initEvents).toContainEqual({ kind: 'model', model: 'auto', source: 'reported' });

    const resultLine = JSON.stringify({ type: 'result', total_credits: 1, modelUsage: { qmodel_latest: { credits: 1 } } });
    const resultEvents = parse(resultLine, 'stdout');
    expect(resultEvents.filter(e => e.kind === 'model')).toEqual([]);

    const stderrNotice = 'Model "Qwen4-Max-Preview" is not available right now; using "auto" instead. Use /model to choose another model.';
    const stderrEvents = parse(stderrNotice, 'stderr');

    const allEvents = [...initEvents, ...resultEvents, ...stderrEvents];
    expect(allEvents.filter(e => e.kind === 'model' && (e as { model: string }).model === 'qmodel_latest')).toHaveLength(0);
    expect(reportedConcreteModel(allEvents, 'Qwen4-Max-Preview')).toBe('auto');

    // ALSO verify even without { selectedModel }, reportedConcreteModel([...resultEvents, ...stderrRawEvent], 'Qwen4-Max-Preview') returns 'auto'
    const unconfiguredParse = withMetadata(getAdapter('qodercli').createParser(), 'qodercli');
    unconfiguredParse(initLine, 'stdout');
    const unconfiguredResult = unconfiguredParse(resultLine, 'stdout');
    const unconfiguredStderr = unconfiguredParse(stderrNotice, 'stderr');
    expect(reportedConcreteModel([...unconfiguredResult, ...unconfiguredStderr], 'Qwen4-Max-Preview')).toBe('auto');
  });

  test('control case: when selectedModel is auto or omitted and init reports auto, result.modelUsage is still emitted', () => {
    const parseWithAuto = withMetadata(getAdapter('qodercli').createParser(), 'qodercli', { selectedModel: 'auto' });
    parseWithAuto(JSON.stringify({ type: 'system', subtype: 'init', model: 'auto', session_id: 's2' }), 'stdout');
    const resultAuto = parseWithAuto(JSON.stringify({ type: 'result', total_credits: 1, modelUsage: { qfmodel: { credits: 1 } } }), 'stdout');
    expect(resultAuto.filter(e => e.kind === 'model' && (e as { model: string }).model === 'qfmodel')).toHaveLength(1);

    const parseOmitted = withMetadata(getAdapter('qodercli').createParser(), 'qodercli');
    parseOmitted(JSON.stringify({ type: 'system', subtype: 'init', model: 'auto', session_id: 's3' }), 'stdout');
    const resultOmitted = parseOmitted(JSON.stringify({ type: 'result', total_credits: 1, modelUsage: { qfmodel: { credits: 1 } } }), 'stdout');
    expect(resultOmitted.filter(e => e.kind === 'model' && (e as { model: string }).model === 'qfmodel')).toHaveLength(1);
  });
});
