import path from 'node:path';
import { readFile } from 'node:fs/promises';

const values = new Map([
  ['-p', 'prompt'], ['--prompt', 'prompt'], ['--prompt-file', 'promptFile'],
  ['-m', 'model'], ['--model', 'model'], ['--effort', 'effort'],
  ['-f', 'file'], ['--file', 'file'], ['-s', 'resume'], ['--session', 'resume'], ['--resume', 'resume'],
  ['--profile', 'profile'], ['--install', 'install'], ['--theme', 'theme'], ['--patch', 'patch'],
  ['--cwd', 'cwd'], ['--mode', 'mode'], ['--format', 'format'], ['--permission', 'permission'], ['--timeout', 'timeout'],
  ['--approval-policy', 'approvalPolicy'],
]);
export function parseArgs(args) {
  const options = { operation: 'chat', profile: 'headless', patches: [], files: [], format: 'text' };
  const positional = [];
  let literal = false;
  for (let i = 0; i < args.length; i++) {
    const arg = args[i];
    if (literal) { positional.push(arg); continue; }
    if (arg === '--') { literal = true; continue; }
    if (i === 0 && ['run', 'models', 'sessions', 'commands'].includes(arg)) { options.operation = arg; continue; }
    if (i === 0 && arg === 'session') { options.operation = 'sessions'; if (args[i + 1] === 'list') i++; continue; }
    if (['--help', '-h'].includes(arg)) { options.help = true; continue; }
    if (['--doctor', '--version', '--check'].includes(arg)) { options[arg.slice(2)] = true; continue; }
    if (['--continue', '-c'].includes(arg)) { options.continue = true; continue; }
    if (arg === '--json') { options.format = 'json'; continue; }
    if (arg === '--plan') { options.mode = 'plan'; continue; }
    if (arg === '-') { options.stdin = true; continue; }
    const key = values.get(arg);
    if (key) {
      const value = args[++i];
      if (value === undefined || value.startsWith('--')) throw new Error(`${arg} requires a value`);
      if (key === 'patch') options.patches.push(path.resolve(value));
      else if (key === 'file') options.files.push(value);
      else if (key === 'prompt') positional.push(value);
      else options[key] = value;
    } else if (arg.startsWith('-')) throw new Error(`Unknown option: ${arg}. See dsh --help.`);
    else positional.push(arg);
  }
  options.prompt = positional.join(' ');
  if (options.continue && options.resume) throw new Error('Use either --continue or --resume, not both.');
  if (options.profile === 'desktop') throw new Error('The desktop profile is Electron-owned. Use headless or a custom base-backed profile; /desktop opens the app.');
  if (['web', 'sdk', 'sdk-minimal', 'acp'].includes(options.profile)) throw new Error('Use headless or a custom base-backed profile without another app frontend.');
  if (!/^[a-zA-Z0-9_-]+$/.test(options.profile)) throw new Error('Invalid profile name');
  if (options.theme && !['dark', 'light'].includes(options.theme)) throw new Error('Theme must be dark or light');
  if (options.mode && !['build', 'plan'].includes(options.mode)) throw new Error('Mode must be build or plan');
  if (!['text', 'json'].includes(options.format)) throw new Error('Format must be text or json');
  if (options.permission && !['read-only', 'workspace-write', 'danger-full-access'].includes(options.permission)) throw new Error('Unknown permission preset');
  if (options.approvalPolicy && !['ask', 'never'].includes(options.approvalPolicy)) throw new Error('Unknown approval policy');
  if (options.model) {
    const hash = options.model.lastIndexOf('#');
    if (hash >= 0) { options.effort ??= options.model.slice(hash + 1); options.model = options.model.slice(0, hash); }
    if (!/^[^/\s]+\/.+/.test(options.model)) throw new Error('Model must use provider/model. Run dsh models to list available models.');
  }
  if (options.files.length > 8) throw new Error('At most eight --file attachments can be submitted together.');
  if (options.timeout) {
    const match = /^(\d+(?:\.\d+)?)(s|m|h)?$/.exec(options.timeout);
    if (!match || Number(match[1]) <= 0) throw new Error('Timeout must be positive, e.g. 120s or 10m.');
    options.timeoutMs = Number(match[1]) * ({ s: 1000, m: 60000, h: 3600000 }[match[2] ?? 's']);
    if (options.timeoutMs > 86400000) throw new Error('Timeout may not exceed 24 hours.');
  }
  return options;
}

/** Resolve prompt sources in a stable order, without trimming user code indentation. */
export async function resolvePrompt(options, { read = readFile, stdin = process.stdin, stdinText } = {}) {
  const pieces = [];
  if (options.promptFile) pieces.push(String(await read(path.resolve(options.cwd ?? '.', options.promptFile), 'utf8')).replace(/^\uFEFF/, ''));
  if (options.stdin || stdin && !stdin.isTTY || stdinText !== undefined) {
    if (stdinText !== undefined) pieces.push(stdinText);
    else {
      const chunks = []; let size = 0;
      for await (const chunk of stdin) {
        size += Buffer.byteLength(chunk);
        if (size > 1024 * 1024) throw new Error('Stdin prompt exceeds 1 MiB. Use --file for larger reference documents.');
        chunks.push(Buffer.from(chunk));
      }
      pieces.push(Buffer.concat(chunks).toString('utf8'));
    }
  }
  if (options.prompt) pieces.push(options.prompt);
  const result = pieces.filter(s => s.trim()).join('\n\n');
  if (Buffer.byteLength(result) > 1024 * 1024) throw new Error('Prompt exceeds 1 MiB. Use --file for reference documents.');
  return result;
}
