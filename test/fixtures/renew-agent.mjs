// Local renewal contract fixture. Never starts an installed coding agent.
import { writeFileSync } from 'node:fs';
let brief = '';
for await (const chunk of process.stdin) brief += chunk;
const emit = value => process.stdout.write(JSON.stringify(value) + '\n');
if (brief.startsWith('[[fail]]')) process.exit(3);
emit({ type: 'session', id: 'renew-fixture-session' });
emit({ type: 'usage', inputTokens: 0, outputTokens: 0, costUsd: 0 });
emit({ type: 'message', text: 'Hoàn tất · tiếng Việt' });
writeFileSync('renew.txt', 'Renew fixture\n', 'utf8');
writeFileSync('ảnh.bin', Buffer.from([0, 1, 2, 255]));
