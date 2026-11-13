// Deterministic adapter for native integration tests. No HTTP or real credentials.
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { appendFile } from 'node:fs/promises';
export const name = 'dsh-chat-test-provider';
export const inject = ['llm'];
export async function apply(ctx) {
  const { LlmAdapter, LlmError } = await import(pathToFileURL(path.join(process.env.DSH_TEST_MODULES, '@deepseek-ai', 'dsh-llm', 'lib', 'index.js')).href);
  class MockProvider extends LlmAdapter {
    providerInfo(provider) { return { id: provider, name: 'Local Test Models' }; }
    async listModels(provider) { return ['fast', 'code'].map(id => ({ provider, id, name: id === 'fast' ? 'DeepSeek Test Fast' : 'DeepSeek Test Code', description: 'Local deterministic test adapter' })); }
    async resolveModel(provider, model) {
      if (!['fast', 'code'].includes(model)) throw new Error('Unknown local test model');
      return { provider, id: model, name: model === 'fast' ? 'DeepSeek Test Fast' : 'DeepSeek Test Code', context: { contextWindow: 128000 }, defaultMaxTokens: 4096, reasoning: { efforts: [{ id: 'off', name: 'Off' }, { id: 'high', name: 'High' }] } };
    }
    async *stream(options) {
      const messages = options.messages.filter(m => m.role === 'user' && m.source?.kind === 'user');
      const user = messages.at(-1)?.content?.filter(b => b.type === 'text').map(b => b.text).join('') ?? '';
      if (process.env.DSH_TEST_REQUESTS) await appendFile(process.env.DSH_TEST_REQUESTS, JSON.stringify({ model: options.model, prompt: user }) + '\n');
      if (user.includes('FAIL_LOCAL_TEST')) throw new LlmError('Expected local test failure', 'TEST_FAILURE');
      const text = `LOCAL ${options.model}: ${user}`;
      yield { type: 'block-start', index: 0, blockType: 'text' };
      yield { type: 'text-delta', index: 0, text: text.slice(0, 8) };
      yield { type: 'text-delta', index: 0, text: text.slice(8) };
      yield { type: 'block-end', index: 0, block: { type: 'text', text } };
      yield { type: 'usage', usage: { inputTokens: 64, outputTokens: 12 } };
      yield { type: 'finish', reason: { kind: 'completed' } };
    }
  }
  ctx.llm.registerAdapter(['local-test'], new MockProvider());
}
