/** Record source identity and shipped artifact sizes, without reading user profiles. */
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync } from 'node:fs';
import { mkdir, mkdtemp, readFile, readdir, stat, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';

const root = path.resolve(import.meta.dirname, '..');
const referenceVersion = '2.7.39';
const sources = ['shared/types.ts', 'shared/reasoning.ts', 'shared/model-data.ts', 'server/api.ts', 'server/service.ts', 'server/store.ts', 'server/runner.ts', 'server/process.ts', 'server/pty.ts', 'server/reasoning.ts', 'cli/client.ts', 'cli/fleet.ts', 'plugins/dsh-chat/src/core.mjs', 'plugins/dsh-chat/bin/dsh-chat.mjs', 'native-slint/Cargo.toml', 'native-slint/Cargo.lock', 'native-slint/src/backend.rs', 'native-slint/src/protocol.rs', 'test/fixtures/renew/contract-v1.json'];
const digest = async (file: string) => createHash('sha256').update(await readFile(file)).digest('hex');
const git = (args: string[]) => execFileSync('git', args, { cwd: root, encoding: 'utf8', windowsHide: true, timeout: 10_000 }).trim();
async function size(directory: string): Promise<number> {
  let bytes = 0;
  for (const entry of await readdir(directory, { withFileTypes: true })) {
    const file = path.join(directory, entry.name);
    if (entry.isSymbolicLink()) throw new Error('Artifact sizes must not follow links outside the package');
    bytes += entry.isDirectory() ? await size(file) : (await stat(file)).size;
  }
  return bytes;
}
const artifacts = [];
for (const name of [`AgentFleet-${referenceVersion}`, 'AgentFleetSlint-0.1.0']) {
  const directory = path.join(root, 'dist', name);
  if (!existsSync(directory)) continue;
  const exe = name.startsWith('AgentFleetSlint') ? 'AgentFleetSlint.exe' : 'AgentFleet.exe';
  const zip = `${directory}-win-x64.zip`;
  artifacts.push({ name, unpackedBytes: await size(directory), exeBytes: (await stat(path.join(directory, exe))).size, exeSha256: await digest(path.join(directory, exe)), zipBytes: existsSync(zip) ? (await stat(zip)).size : null });
}
const manifest = {
  formatVersion: 1, referenceVersion, capturedAt: new Date().toISOString(),
  head: git(['rev-parse', 'HEAD']), branch: git(['branch', '--show-current']),
  workingTree: git(['status', '--short', '--untracked-files=all']).split(/\r?\n/),
  sourceIdentity: Object.fromEntries(await Promise.all(sources.map(async file => [file, await digest(path.join(root, file))]))),
  machine: { platform: process.platform, arch: process.arch, release: os.release(), cpu: os.cpus()[0]?.model ?? null, logicalCpus: os.availableParallelism(), totalRamBytes: os.totalmem(), node: process.versions.node },
  artifacts,
  performance: { status: 'not_measured', startup: null, idlePrivateBytes: null, idleCpuPct: null, uiLatency: null, note: 'Artifact/source inventory only. P0-B must measure whole owned trees and UI readiness on controlled profiles; fresh profile does not mean cold OS cache.' },
};
await mkdir(path.join(root, '.tmp'), { recursive: true });
const directory = await mkdtemp(path.join(root, '.tmp', 'renew baseline '));
const output = path.join(directory, 'baseline.json');
await writeFile(output, JSON.stringify(manifest, null, 2) + '\n');
console.log(`RENEW BASELINE OK: ${sources.length} source hashes; ${artifacts.length} artifact inventories; performance pending; ${path.relative(root, output)}`);
