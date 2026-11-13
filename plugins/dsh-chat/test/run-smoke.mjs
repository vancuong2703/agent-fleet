// Runs real DSH agents against a local adapter. Never calls an upstream model.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { mkdtemp, writeFile, readFile, readdir } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { resolveLaunch } from '../src/core.mjs';

const home = await mkdtemp(path.join(tmpdir(), 'dsh-chat-run-'));
const launcher = fileURLToPath(new URL('../bin/dsh.mjs', import.meta.url));
const fixture = fileURLToPath(new URL('./mock-provider.mjs', import.meta.url));
const patch = path.join(home, 'mock.patch.yml'), requests = path.join(home, 'requests.jsonl');
await writeFile(patch, `- insert:\n    - id: chat-test-provider\n      name: ${JSON.stringify(fixture.replaceAll('\\', '/'))}\n- id: agent-default-model\n  config:\n    provider: local-test\n    model: fast\n- id: session-title-llm\n  disabled: true\n`);
const env = { ...process.env, DSH_HOME: home, DSH_TEST_MODULES: resolveLaunch().modules, DSH_TEST_REQUESTS: requests, DSH_TELEMETRY_DISABLED: '1' };
async function cli(args, input = '', expectedCode = 0) {
  const child = spawn(process.execPath, [launcher, ...args, '--patch', patch, '--cwd', home], { env, stdio: ['pipe', 'pipe', 'pipe'], windowsHide: true });
  let stdout = '', stderr = '';
  child.stdout.on('data', s => stdout += s); child.stderr.on('data', s => stderr += s); child.stdin.end(input);
  const timer = setTimeout(() => child.kill(), 40000);
  const code = await new Promise((resolve, reject) => { child.once('exit', resolve); child.once('error', reject); }); clearTimeout(timer);
  assert.equal(code, expectedCode, stderr || stdout);
  return stdout;
}
const models = JSON.parse(await cli(['models', '--json']));
assert.ok(models.items.some(m => m.id === 'local-test/code'));
const direct = await cli(['run', '-p', 'Xin chào trực tiếp', '-m', 'local-test/code']);
assert.match(direct, /LOCAL code: Xin chào trực tiếp/);
process.stdout.write('Direct prompt + model selection OK\n');
await writeFile(path.join(home, 'task.md'), 'Nội dung từ file\nDòng thứ hai', 'utf8');
await writeFile(path.join(home, 'reference.txt'), 'Attachment reference');
const records = (await cli(['run', '--prompt-file', 'task.md', '-f', 'reference.txt', '--json'], 'Dữ liệu stdin')).trim().split('\n').map(s => JSON.parse(s));
const final = records.find(r => r.type === 'final');
assert.equal(final.finishReason, 'completed'); assert.match(final.text, /Nội dung từ file/); assert.match(final.text, /Dữ liệu stdin/);
assert.ok(records.some(r => r.type === 'text_delta'));
assert.equal(records.filter(r => r.type === 'step_end').length, 1);
assert.equal(records.find(r => r.type === 'step_end').usage.inputTokens, 64);
assert.ok(records.some(r => r.type === 'session' && r.sessionId === final.sessionId));
assert.ok(records.some(r => r.type === 'model' && r.model === 'local-test/fast'));
process.stdout.write('Prompt file + stdin + attachment + JSONL OK\n');
const continued = await cli(['run', '--continue', 'Tiếp tục phiên']);
assert.match(continued, /LOCAL fast: Tiếp tục phiên/);
const sessions = JSON.parse(await cli(['sessions', '--json']));
assert.ok(sessions.items.length >= 2);
const failed = (await cli(['run', '--json', 'FAIL_LOCAL_TEST'], '', 1)).trim().split('\n').map(s => JSON.parse(s)).find(r => r.type === 'final');
assert.equal(failed.finishReason, 'error'); assert.match(failed.error, /Expected local test failure/);
const calls = (await readFile(requests, 'utf8')).trim().split('\n');
assert.equal(calls.length, 4);
process.stdout.write('Continue + metadata + nonzero error exit OK; exactly four local adapter calls, zero upstream calls.\n');
