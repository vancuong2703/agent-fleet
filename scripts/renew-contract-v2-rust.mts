/** Native CLI & fake-agent fixture helpers for Rust contract-v2 verification. */
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, readdirSync } from 'node:fs';
import { copyFile, mkdir, readFile, writeFile } from 'node:fs/promises';
import path from 'node:path';

const SHIM_RUST_SOURCE = `use std::env;
use std::fs::OpenOptions;
use std::io::{self, Read, Write};
use std::process::{Command, Stdio};

fn escape_json(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\\\\""),
            '\\\\' => out.push_str("\\\\\\\\"),
            '\\n' => out.push_str("\\\\n"),
            '\\r' => out.push_str("\\\\r"),
            '\\t' => out.push_str("\\\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let rest = if args.len() > 1 { &args[1..] } else { &[] };
    if rest.iter().any(|a| a == "--version" || a == "-V") {
        let ver = env::var("FLEET_V2_SHIM_VERSION").unwrap_or_else(|_| "fixture-1.0".into());
        println!("{ver}");
        return;
    }
    let stem = args
        .first()
        .and_then(|p| std::path::Path::new(p).file_stem())
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if stem.contains("agy") {
        let mut stdin_buf = Vec::new();
        let _ = io::stdin().read_to_end(&mut stdin_buf);
        if rest.iter().any(|a| a == "/usage") {
            return;
        }
        if let Ok(log_path) = env::var("FLEET_V2_AGY_ARGS_LOG") {
            let encoded: Vec<String> = rest.iter().map(|s| escape_json(s)).collect();
            if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(log_path) {
                let _ = writeln!(file, "[{}]", encoded.join(","));
            }
        }
        let _ = std::fs::write("renew.txt", "Renew fixture\\n");
        let _ = std::fs::write("ảnh.bin", [0u8, 1, 2, 255]);
        println!(r#"{{"type":"message","text":"Hoàn tất · tiếng Việt"}}"#);
        return;
    }
    let node_bin = env::var("FLEET_NODE_BIN").unwrap_or_else(|_| "node".into());
    let pty_script = env::var("FLEET_V2_PTY_ECHO_SCRIPT").expect("FLEET_V2_PTY_ECHO_SCRIPT");
    let status = Command::new(node_bin)
        .arg(pty_script)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
        .expect("spawn pty-echo");
    std::process::exit(status.code().unwrap_or(1));
}
`;

const FAKE_AGENT_V2_SOURCE = `// Local renewal contract-v2 fixture for Rust core (handles [[hang]], [[fail]], normal output).
import { writeFileSync } from 'node:fs';
let brief = '';
for await (const chunk of process.stdin) brief += chunk;
if (brief.startsWith('[[hang]]')) {
  setInterval(() => {}, 1000);
  await new Promise(() => {});
}
if (brief.startsWith('[[fail]]')) process.exit(3);
const emit = value => process.stdout.write(JSON.stringify(value) + '\\n');
emit({ type: 'session', id: 'renew-fixture-session' });
emit({ type: 'usage', inputTokens: 0, outputTokens: 0, costUsd: 0 });
emit({ type: 'message', text: 'Hoàn tất · tiếng Việt' });
writeFileSync('renew.txt', 'Renew fixture\\n', 'utf8');
writeFileSync('ảnh.bin', Buffer.from([0, 1, 2, 255]));
`;

function findFileNamed(dir: string, filename: string, matchParentName?: string): string | null {
  if (!existsSync(dir)) return null;
  const entries = readdirSync(dir, { withFileTypes: true });
  for (const entry of entries) {
    const full = path.join(dir, entry.name);
    if (entry.isFile() && entry.name.toLowerCase() === filename.toLowerCase()) {
      if (!matchParentName || path.basename(dir).toLowerCase() === matchParentName.toLowerCase()) {
        return full;
      }
    } else if (entry.isDirectory()) {
      const hit = findFileNamed(full, filename, matchParentName);
      if (hit) return hit;
    }
  }
  return null;
}

function resolveWindowsLibEnv(): string | undefined {
  if (process.env.LIB) return process.env.LIB;
  const vsRoot = path.join(process.env.ProgramFiles || 'C:\\Program Files', 'Microsoft Visual Studio');
  const msvcrt = findFileNamed(vsRoot, 'msvcrt.lib', 'x64');
  const sdkBase = path.join(process.env['ProgramFiles(x86)'] || 'C:\\Program Files (x86)', 'Windows Kits', '10', 'Lib');
  let sdkDir: string | null = null;
  if (existsSync(sdkBase)) {
    const versions = readdirSync(sdkBase, { withFileTypes: true })
      .filter((e) => e.isDirectory())
      .map((e) => e.name)
      .sort()
      .reverse();
    if (versions.length > 0) sdkDir = path.join(sdkBase, versions[0]!);
  }
  if (!msvcrt || !sdkDir) return undefined;
  return `${path.dirname(msvcrt)};${path.join(sdkDir, 'ucrt', 'x64')};${path.join(sdkDir, 'um', 'x64')}`;
}

export async function prepareRustV2Fixtures(root: string, profileDir: string): Promise<{
  codexBin: string;
  agyBin: string;
  fakeScript: string;
  agyArgsLog: string;
}> {
  const cacheDir = path.join(root, '.tmp', 'renew-v2-shims');
  await mkdir(cacheDir, { recursive: true });
  const hash = createHash('sha256').update(SHIM_RUST_SOURCE).digest('hex').slice(0, 12);
  const srcPath = path.join(cacheDir, `cli-shim-${hash}.rs`);
  const exePath = path.join(cacheDir, `cli-shim-${hash}.exe`);
  if (!existsSync(exePath)) {
    await writeFile(srcPath, SHIM_RUST_SOURCE, 'utf8');
    const portableBin = path.join(root, '.tmp', 'rust-portable', 'toolchain', 'bin');
    const rustc = existsSync(path.join(portableBin, 'rustc.exe'))
      ? path.join(portableBin, 'rustc.exe')
      : 'rustc';
    const lib = resolveWindowsLibEnv();
    const res = spawnSync(rustc, ['--edition', '2021', '-O', srcPath, '-o', exePath], {
      cwd: cacheDir,
      env: {
        ...process.env,
        ...(existsSync(portableBin) ? { PATH: `${portableBin};${process.env.PATH ?? ''}` } : {}),
        ...(lib ? { LIB: lib } : {}),
      },
      encoding: 'utf8',
      windowsHide: true,
    });
    if (res.status !== 0) {
      throw new Error(`Failed compiling Rust CLI shim (${res.status}):\n${res.stdout}\n${res.stderr}`);
    }
  }

  const shimsDir = path.join(profileDir, 'shims');
  await mkdir(shimsDir, { recursive: true });
  const codexBin = path.join(shimsDir, 'codex.exe');
  const agyBin = path.join(shimsDir, 'agy.exe');
  await copyFile(exePath, codexBin);
  await copyFile(exePath, agyBin);

  const fakeScript = path.join(profileDir, 'fake-agent-v2.mjs');
  await writeFile(fakeScript, FAKE_AGENT_V2_SOURCE, 'utf8');
  const agyArgsLog = path.join(profileDir, 'agy-args.jsonl');

  return { codexBin, agyBin, fakeScript, agyArgsLog };
}

export async function readAgySeenArgs(logPath: string): Promise<string[][]> {
  if (!existsSync(logPath)) return [];
  const raw = await readFile(logPath, 'utf8');
  return raw
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter(Boolean)
    .map((line) => JSON.parse(line) as string[]);
}
