import { mkdir, readFile, writeFile, rename, rm } from 'node:fs/promises';
import path from 'node:path';
import { homedir } from 'node:os';
import { randomUUID } from 'node:crypto';

function clean(value) {
  const route = s => typeof s === 'string' && s.length <= 400 && /^[^\s/]+\/[^\s]+$/.test(s);
  return {
    ...route(value?.model) ? { model: value.model } : {},
    ...['dark', 'light'].includes(value?.theme) ? { theme: value.theme } : {},
    favorites: [...new Set((Array.isArray(value?.favorites) ? value.favorites : []).filter(route))].slice(0, 50),
    recentModels: [...new Set((Array.isArray(value?.recentModels) ? value.recentModels : []).filter(route))].slice(0, 10),
    efforts: Object.fromEntries(Object.entries(value?.efforts && typeof value.efforts === 'object' ? value.efforts : {}).filter(([key, effort]) => route(key) && typeof effort === 'string' && /^[a-zA-Z0-9_-]{1,64}$/.test(effort)).slice(0, 50)),
  };
}
/** Only non-secret frontend preferences; runtime credentials stay in DSH's own store. */
export class Preferences {
  constructor({ home = process.env.DSH_HOME ?? path.join(homedir(), '.dsh'), profile = 'headless' } = {}) {
    if (!/^[a-zA-Z0-9_-]+$/.test(profile)) throw new Error('Invalid preference profile');
    this.file = path.join(home, 'dsh-chat', `${profile}.json`); this.pending = Promise.resolve();
  }
  async load() {
    try { return clean(JSON.parse(await readFile(this.file, 'utf8'))); }
    catch (error) { if (error.code === 'ENOENT' || error instanceof SyntaxError) return clean({}); throw error; }
  }
  async save(value) {
    const snapshot = clean(value);
    const write = async () => {
      await mkdir(path.dirname(this.file), { recursive: true });
      const temp = `${this.file}.${randomUUID()}.tmp`;
      try { await writeFile(temp, JSON.stringify(snapshot, null, 2) + '\n', { mode: 0o600 }); await rename(temp, this.file); }
      finally { await rm(temp, { force: true }).catch(() => {}); }
    };
    this.pending = this.pending.catch(() => {}).then(write); await this.pending;
  }
}
