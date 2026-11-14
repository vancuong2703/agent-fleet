// Local deterministic PTY echo fixture for renew contract-v2 (never invokes external shells/CLIs).
process.stdout.write('PTY-READY\r\n');
process.stdin.setEncoding('utf8');
let buffer = '';
process.stdin.on('data', (chunk) => {
  buffer += chunk;
  const parts = buffer.split(/\r\n|\r|\n/);
  buffer = parts.pop() ?? '';
  for (const line of parts) {
    const trimmed = line.replace(/[\x00-\x1f]/g, '').trim();
    if (!trimmed) continue;
    process.stdout.write(`ECHO:${trimmed}\r\n`);
    if (trimmed === 'exit-now') process.exit(0);
  }
});
const keepAlive = setInterval(() => {}, 1000);
process.on('SIGTERM', () => { clearInterval(keepAlive); process.exit(0); });
