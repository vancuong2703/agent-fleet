import { mkdtempSync, mkdirSync, writeFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { expect, test } from 'vitest';
import { dshChatEntry } from '../../server/dsh-chat.js';

test.each(['server/dsh-chat.ts', 'app/server/main.js', 'app/cli/fleet.js'])('resolves DSH Chat from source and bundled portable entry %s', entry => {
  const root = mkdtempSync(path.join(tmpdir(), 'fleet dsh layout-'));
  try {
    const frontend = path.join(root, 'plugins/dsh-chat/bin/dsh-chat.mjs');
    mkdirSync(path.dirname(frontend), { recursive: true }); writeFileSync(frontend, '// fixture');
    expect(dshChatEntry(pathToFileURL(path.join(root, entry)).href)).toBe(frontend);
  } finally { rmSync(root, { recursive: true, force: true }); }
});
