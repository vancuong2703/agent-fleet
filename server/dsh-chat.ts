import { existsSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

/** Source checkout and portable layout share the same standalone frontend. */
export function dshChatEntry(moduleUrl = import.meta.url): string {
  const candidates = ['../plugins/dsh-chat/bin/dsh-chat.mjs', '../../plugins/dsh-chat/bin/dsh-chat.mjs']
    .map(relative => fileURLToPath(new URL(relative, moduleUrl)));
  const entry = candidates.find(file => existsSync(file));
  if (!entry) throw new Error('DSH Chat frontend is missing. Reinstall the complete Agent Fleet package.');
  return entry;
}

/** `bin` remains the native DSH installation setting; never execute a .cmd shim. */
export function dshChatLaunch(bin: string): { cmd: string; args: string[] } {
  return { cmd: process.execPath, args: [dshChatEntry(), '--install', path.win32.dirname(bin)] };
}
