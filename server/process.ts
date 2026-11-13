import { execFile, spawn, spawnSync } from 'node:child_process';

// Toolhelp works without WMI/CIM permissions. Parent PIDs remain available after
// a launcher exits, unlike taskkill /T against that now-missing launcher PID.
const descendantProbe = `
Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Runtime.InteropServices;
using Microsoft.Win32.SafeHandles;
public static class FleetProbeTree {
  [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
  public struct Entry {
    public uint Size, Usage, Pid;
    public UIntPtr Heap;
    public uint Module, Threads, Parent;
    public int Priority;
    public uint Flags;
    [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 260)] public string Name;
  }
  [DllImport("kernel32.dll")] static extern SafeFileHandle CreateToolhelp32Snapshot(uint flags, uint pid);
  [DllImport("kernel32.dll", CharSet = CharSet.Unicode)] static extern bool Process32FirstW(SafeFileHandle snapshot, ref Entry entry);
  [DllImport("kernel32.dll", CharSet = CharSet.Unicode)] static extern bool Process32NextW(SafeFileHandle snapshot, ref Entry entry);
  public static int[] Descendants(int root, long since) {
    var parents = new Dictionary<int, int>();
    using (var snapshot = CreateToolhelp32Snapshot(2, 0)) {
      if (snapshot.IsInvalid) throw new InvalidOperationException("Cannot snapshot probe descendants");
      var entry = new Entry { Size = (uint)Marshal.SizeOf(typeof(Entry)), Name = "" };
      if (!Process32FirstW(snapshot, ref entry)) throw new InvalidOperationException("Cannot read probe descendants");
      do { parents[(int)entry.Pid] = (int)entry.Parent; } while (Process32NextW(snapshot, ref entry));
    }
    var births = new Dictionary<int, long> { { root, since } };
    var found = new List<int>();
    bool added;
    do {
      added = false;
      foreach (var pair in parents) {
        if (births.ContainsKey(pair.Key) || !births.ContainsKey(pair.Value)) continue;
        try {
          using (var process = Process.GetProcessById(pair.Key)) {
            var started = new DateTimeOffset(process.StartTime.ToUniversalTime()).ToUnixTimeMilliseconds();
            if (started < births[pair.Value]) continue;
            births[pair.Key] = started;
            found.Add(pair.Key);
            added = true;
          }
        } catch (ArgumentException) { } catch (InvalidOperationException) { } catch (System.ComponentModel.Win32Exception) { }
      }
    } while (added);
    found.Reverse();
    return found.ToArray();
  }
}
'@
`;

/** Reap descendants of a finished short-lived probe, including orphan services.
 * Only descendants born during this invocation qualify; never scan/kill by name. */
export async function cleanupProcessTree(pid: number, startedAt: number): Promise<void> {
  if (!Number.isSafeInteger(pid) || pid <= 0 || !Number.isSafeInteger(startedAt) || startedAt < 0) return;
  const command = `${descendantProbe}\n[FleetProbeTree]::Descendants(${pid}, ${startedAt})`;
  const stdout = await new Promise<string>((resolve, reject) => {
    execFile('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', command], {
      shell: false, windowsHide: true, encoding: 'utf8', timeout: 10_000, maxBuffer: 1024 * 1024,
    }, (error, stdout) => error ? reject(error) : resolve(stdout));
  });
  for (const line of stdout.trim().split(/\r?\n/)) {
    if (/^\d+$/.test(line.trim())) await killTree(Number(line.trim()));
  }
}

/** Executable name of a running process (e.g. `codex.exe`), lowercased, or null if it is gone. */
export function processImage(pid: number): string | null {
  if (!Number.isInteger(pid) || pid <= 0) return null;
  const result = spawnSync('tasklist.exe', ['/FI', `PID eq ${pid}`, '/FO', 'CSV', '/NH'], {
    encoding: 'utf8', shell: false, windowsHide: true, timeout: 5000,
  });
  const match = /^"([^"]+)","(\d+)"/m.exec(result.stdout ?? '');
  return match && Number(match[2]) === pid ? match[1]!.toLowerCase() : null;
}

export function isAlive(pid: number): boolean {
  if (!Number.isInteger(pid) || pid <= 0) return false;
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return (error as NodeJS.ErrnoException).code === 'EPERM';
  }
}

/** Wait for taskkill to finish so descendants are gone before returning. */
export function killTree(pid: number): Promise<void> {
  if (!Number.isInteger(pid) || pid <= 0) return Promise.resolve();
  return new Promise((resolve, reject) => {
    const child = spawn('taskkill.exe', ['/PID', String(pid), '/T', '/F'], {
      shell: false,
      windowsHide: true,
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    let output = '';
    child.stdout.setEncoding('utf8');
    child.stderr.setEncoding('utf8');
    child.stdout.on('data', (chunk: string) => { output += chunk; });
    child.stderr.on('data', (chunk: string) => { output += chunk; });
    child.once('error', reject);
    child.once('close', (code) => {
      // Testing liveness also handles localized taskkill "not found" messages
      // and a process which exited between the request and taskkill starting.
      if (code === 0 || !isAlive(pid)) resolve();
      else reject(new Error(`taskkill failed (${code}): ${output.trim()}`));
    });
  });
}
