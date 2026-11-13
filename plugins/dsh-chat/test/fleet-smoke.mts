// Optional native integration: npx tsx plugins/dsh-chat/test/fleet-smoke.mts
// Isolated homes, real Fleet scheduler/runner + DSH runtime, local adapter only.
import assert from 'node:assert/strict';
import { mkdtemp, mkdir, writeFile, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { TaskService } from '../../../server/service.js';
import { Bus } from '../../../server/bus.js';
import { Store } from '../../../server/store.js';
import { files } from '../../../server/paths.js';
import { listAgentModels } from '../../../server/model-list.js';
import { makeTempRepo } from '../../../test/helpers/repo.js';
import { resolveLaunch } from '../src/core.mjs';

const root = await mkdtemp(path.join(tmpdir(), 'fleet dsh bridge-'));
const launch = resolveLaunch();
const dshHome = path.join(root, 'dsh'), fleetHome = path.join(root, 'fleet');
process.env.DSH_HOME = dshHome; process.env.FLEET_DATA_DIR = fleetHome;
process.env.DSH_TEST_MODULES = launch.modules;
process.env.DSH_TEST_REQUESTS = path.join(root, 'requests.jsonl');
process.env.DSH_TELEMETRY_DISABLED = '1';
const profile = path.join(dshHome, 'profiles', 'headless');
await mkdir(profile, { recursive: true });
await writeFile(path.join(profile, 'package.json'), JSON.stringify({ name: 'dsh-profile-headless', private: true, dsh: { profile: { bundles: ['@deepseek-ai/dsh-base', '@deepseek-ai/dsh-headless'] } } }));
const provider = fileURLToPath(new URL('./mock-provider.mjs', import.meta.url));
await writeFile(path.join(profile, 'cordis.patch.yml'), `- insert:\n    - id: chat-test-provider\n      name: ${JSON.stringify(provider.replaceAll('\\', '/'))}\n- id: agent-default-model\n  config:\n    provider: local-test\n    model: fast\n- id: session-title-llm\n  disabled: true\n`);
// Fleet automation must not inherit a manually selected terminal preference.
await mkdir(path.join(dshHome, 'dsh-chat'), { recursive: true });
const pref = path.join(dshHome, 'dsh-chat', 'headless.json');
await writeFile(pref, JSON.stringify({ model: 'local-test/fast' }));
const beforePref = await readFile(pref, 'utf8');
const repo = await makeTempRepo();
const store = new Store(files.db()), bus = new Bus();
const agent = { bin: launch.bin, maxParallel: 2, extraArgs: [] as string[] };
const service = new TaskService({ store, bus, config: {
  port: 4500, agents: { codex: agent, qodercli: agent, agy: agent, opencode: agent, dsh: agent },
  maxParallelTotal: 2, timeouts: { totalMin: 2, idleMin: 1, networkMin: 1 },
} });
try {
  const models = await listAgentModels('dsh', launch.bin, { refresh: true });
  assert.ok(models.ids.some(m => m.id === 'local-test/code'));
  const plan = await service.createPlan({ name: 'DSH bridge local smoke', repoPath: repo });
  const task = await service.run({ planId: plan.id, agent: 'dsh', title: 'Explicit code model', model: 'local-test/code#high', brief: 'FIRST_LOCAL_TASK' });
  const first = (await service.wait([task.id], 60000))[0]!;
  assert.equal(first.run!.status, 'done', JSON.stringify(first));
  assert.match(first.run!.finalMessage!, /LOCAL code:.*FIRST_LOCAL_TASK/s);
  assert.equal(first.run!.inputTokens, 64); assert.equal(first.run!.outputTokens, 12);
  assert.match(first.run!.sessionId!, /^session-/);
  console.log('Fleet scheduler -> DSH Chat -> code model, session and tokens OK');
  // `fleet continue` and `fleet retry` both use TaskService.retry.
  await service.retry(task.id, { note: 'SECOND_LOCAL_TASK', model: 'local-test/fast' });
  const second = (await service.wait([task.id], 60000))[0]!;
  assert.equal(second.run!.status, 'done', JSON.stringify(second));
  assert.equal(second.run!.sessionId, first.run!.sessionId);
  assert.equal(second.run!.inputTokens, 64); assert.equal(second.run!.outputTokens, 12);
  assert.match(second.run!.finalMessage!, /LOCAL fast:.*SECOND_LOCAL_TASK/s);
  assert.equal(await readFile(pref, 'utf8'), beforePref);
  const failedTask = await service.run({ planId: plan.id, agent: 'dsh', title: 'Expected local failure', model: 'local-test/code', brief: 'FAIL_LOCAL_TEST' });
  const failed = (await service.wait([failedTask.id], 60000))[0]!;
  assert.equal(failed.run!.status, 'failed', JSON.stringify(failed));
  assert.equal(failed.run!.errorCategory, 'agent');
  const calls = (await readFile(process.env.DSH_TEST_REQUESTS!, 'utf8')).trim().split('\n').map(line => JSON.parse(line));
  assert.deepEqual(calls.map(c => c.model), ['code', 'fast', 'code']);
  console.log('Fleet continue with a different model, replay isolation, unchanged preferences and failed job status OK; three local calls, zero upstream calls.');
} finally {
  await service.close(); store.close();
  // Only remove roots created by this script after all processes/SQLite close.
  await rm(root, { recursive: true, force: true });
  await rm(path.dirname(repo), { recursive: true, force: true });
}
