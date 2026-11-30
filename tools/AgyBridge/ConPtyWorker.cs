using System.ComponentModel;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text;
using Microsoft.Win32.SafeHandles;

namespace AgyBridge;

/// <summary>
/// Executes the target AGY binary inside a clean secondary-user profile via raw pipes or a Win32 ConPTY pseudo-console.
/// </summary>
internal static class ConPtyWorker
{
    private const uint EXTENDED_STARTUPINFO_PRESENT = 0x00080000;
    private const int PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE = 0x00020016;
    private const int STARTF_USESTDHANDLES = 0x00000100;
    private const int JobObjectExtendedLimitInformation = 9;
    private const uint JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE = 0x00002000;
    private const uint INFINITE = 0xFFFFFFFF;

    [StructLayout(LayoutKind.Sequential)]
    private struct COORD
    {
        public short X;
        public short Y;
    }

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct STARTUPINFO
    {
        public int cb;
        public string? lpReserved;
        public string? lpDesktop;
        public string? lpTitle;
        public int dwX;
        public int dwY;
        public int dwXSize;
        public int dwYSize;
        public int dwXCountChars;
        public int dwYCountChars;
        public int dwFillAttribute;
        public int dwFlags;
        public short wShowWindow;
        public short cbReserved2;
        public IntPtr lpReserved2;
        public IntPtr hStdInput;
        public IntPtr hStdOutput;
        public IntPtr hStdError;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct STARTUPINFOEX
    {
        public STARTUPINFO StartupInfo;
        public IntPtr lpAttributeList;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct PROCESS_INFORMATION
    {
        public IntPtr hProcess;
        public IntPtr hThread;
        public int dwProcessId;
        public int dwThreadId;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct JOBOBJECT_BASIC_LIMIT_INFORMATION
    {
        public long PerProcessUserTimeLimit;
        public long PerJobUserTimeLimit;
        public uint LimitFlags;
        public UIntPtr MinimumWorkingSetSize;
        public UIntPtr MaximumWorkingSetSize;
        public uint ActiveProcessLimit;
        public UIntPtr Affinity;
        public uint PriorityClass;
        public uint SchedulingClass;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct IO_COUNTERS
    {
        public ulong ReadOperationCount;
        public ulong WriteOperationCount;
        public ulong OtherOperationCount;
        public ulong ReadTransferCount;
        public ulong WriteTransferCount;
        public ulong OtherTransferCount;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct JOBOBJECT_EXTENDED_LIMIT_INFORMATION
    {
        public JOBOBJECT_BASIC_LIMIT_INFORMATION BasicLimitInformation;
        public IO_COUNTERS IoInfo;
        public UIntPtr ProcessMemoryLimit;
        public UIntPtr JobMemoryLimit;
        public UIntPtr PeakProcessMemoryUsed;
        public UIntPtr PeakJobMemoryUsed;
    }

    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool CreatePipe(
        out SafeFileHandle hReadPipe,
        out SafeFileHandle hWritePipe,
        IntPtr lpPipeAttributes,
        int nSize);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern int CreatePseudoConsole(
        COORD size,
        SafeFileHandle hInput,
        SafeFileHandle hOutput,
        uint dwFlags,
        out IntPtr phPC);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern int ResizePseudoConsole(IntPtr hPC, COORD size);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern void ClosePseudoConsole(IntPtr hPC);

    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool InitializeProcThreadAttributeList(
        IntPtr lpAttributeList,
        int dwAttributeCount,
        int dwFlags,
        ref IntPtr lpSize);

    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool UpdateProcThreadAttribute(
        IntPtr lpAttributeList,
        uint dwFlags,
        IntPtr Attribute,
        IntPtr lpValue,
        IntPtr cbSize,
        IntPtr lpPreviousValue,
        IntPtr lpReturnSize);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern void DeleteProcThreadAttributeList(IntPtr lpAttributeList);

    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool CreateProcessW(
        string? lpApplicationName,
        string lpCommandLine,
        IntPtr lpProcessAttributes,
        IntPtr lpThreadAttributes,
        [MarshalAs(UnmanagedType.Bool)] bool bInheritHandles,
        uint dwCreationFlags,
        IntPtr lpEnvironment,
        string? lpCurrentDirectory,
        [In] ref STARTUPINFOEX lpStartupInfo,
        out PROCESS_INFORMATION lpProcessInformation);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern uint WaitForSingleObject(IntPtr hHandle, uint dwMilliseconds);

    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool GetExitCodeProcess(IntPtr hProcess, out uint lpExitCode);

    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool CloseHandle(IntPtr hObject);

    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool TerminateProcess(IntPtr hProcess, uint uExitCode);

    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    private static extern IntPtr CreateJobObjectW(IntPtr lpJobAttributes, string? lpName);

    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool SetInformationJobObject(
        IntPtr hJob,
        int JobObjectInfoClass,
        ref JOBOBJECT_EXTENDED_LIMIT_INFORMATION lpJobObjectInfo,
        int cbJobObjectInfoLength);

    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool AssignProcessToJobObject(IntPtr hJob, IntPtr hProcess);

    public static IntPtr CreateKillOnCloseJob()
    {
        IntPtr job = CreateJobObjectW(IntPtr.Zero, null);
        if (job == IntPtr.Zero)
            return IntPtr.Zero;

        var info = new JOBOBJECT_EXTENDED_LIMIT_INFORMATION
        {
            BasicLimitInformation = new JOBOBJECT_BASIC_LIMIT_INFORMATION
            {
                LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            },
        };

        if (!SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                ref info,
                Marshal.SizeOf<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>()))
        {
            CloseHandle(job);
            return IntPtr.Zero;
        }

        return job;
    }

    public static void TryAssignProcessToJob(IntPtr jobHandle, IntPtr processHandle)
    {
        if (jobHandle == IntPtr.Zero || processHandle == IntPtr.Zero)
            return;
        try
        {
            AssignProcessToJobObject(jobHandle, processHandle);
        }
        catch
        {
            // Ignore nested job assignment failures on older host restrictions.
        }
    }

    public static void TryCloseHandle(IntPtr handle)
    {
        if (handle != IntPtr.Zero)
            CloseHandle(handle);
    }

    public static int RunWorker(bool useConPty, string[] agyArgs, Stream stdIn)
    {
        string targetExe = Environment.GetEnvironmentVariable("FLEET_BRIDGE_TARGET") ?? string.Empty;
        if (string.IsNullOrWhiteSpace(targetExe) || !File.Exists(targetExe))
        {
            Console.Error.WriteLine($"AgyBridge worker error: target AGY binary not found ({targetExe}).");
            return 1;
        }

        if (!TryValidateTargetCommandLine(targetExe, agyArgs, out _, out string? cmdErr))
        {
            Console.Error.WriteLine(cmdErr);
            return 1;
        }

        bool sshLogin = string.Equals(
            Environment.GetEnvironmentVariable("FLEET_BRIDGE_SSH_LOGIN"),
            "1",
            StringComparison.Ordinal);

        bool autoVtReplies = string.Equals(
            Environment.GetEnvironmentVariable("FLEET_BRIDGE_AUTO_VT_REPLIES"),
            "1",
            StringComparison.Ordinal);

        short cols = ParseShortEnv("FLEET_BRIDGE_COLS", 120, 20, 2000);
        short rows = ParseShortEnv("FLEET_BRIDGE_ROWS", 35, 10, 200);

        PrepareWorkerProfileEnvironment(sshLogin);

        if (!TryEnterRequestedDirectory(out string? cwdError))
        {
            Console.Error.WriteLine(cwdError);
            return 1;
        }

        return useConPty
            ? RunConPty(targetExe, agyArgs, cols, rows, autoVtReplies, stdIn)
            : RunPipe(targetExe, agyArgs, stdIn);
    }

    /// <summary>Env var carrying the caller's real working directory to the worker.</summary>
    public const string CwdEnvVar = "FLEET_BRIDGE_CWD";

    /// <summary>
    /// The outer bridge starts the worker in a shared directory; enter the caller's real cwd
    /// here so agy.exe (and every shell it spawns for run_command) starts in the worktree.
    /// </summary>
    internal static bool TryEnterRequestedDirectory(out string? error)
    {
        error = null;
        string? requested = Environment.GetEnvironmentVariable(CwdEnvVar);
        Environment.SetEnvironmentVariable(CwdEnvVar, null);
        if (string.IsNullOrWhiteSpace(requested))
            return true;
        try
        {
            string full = Path.GetFullPath(requested);
            Directory.SetCurrentDirectory(full);
            Environment.SetEnvironmentVariable("PWD", full);
            return true;
        }
        catch (Exception ex)
        {
            error = $"AgyBridge worker error: cannot enter working directory '{requested}' ({ex.Message}).";
            return false;
        }
    }

    private static void PrepareWorkerProfileEnvironment(bool sshLogin)
    {
        bool hasProfileMarker = !string.IsNullOrWhiteSpace(Environment.GetEnvironmentVariable("FLEET_BRIDGE_PROFILE_MARKER"));
        if (hasProfileMarker)
        {
            string profileDir = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
            if (string.IsNullOrWhiteSpace(profileDir))
                profileDir = Environment.GetEnvironmentVariable("USERPROFILE") ?? @"C:\ProgramData\FleetAgy";

            string localAppData = Path.Combine(profileDir, "AppData", "Local");
            string appData = Path.Combine(profileDir, "AppData", "Roaming");
            string tempDir = Path.Combine(localAppData, "Temp");
            string geminiDir = Path.Combine(profileDir, ".gemini");

            Directory.CreateDirectory(tempDir);
            Directory.CreateDirectory(appData);
            Directory.CreateDirectory(geminiDir);

            string gitConfigPath = Path.Combine(profileDir, ".gitconfig");
            EnsureSafeGitConfig(gitConfigPath);

            Environment.SetEnvironmentVariable("USERPROFILE", profileDir);
            Environment.SetEnvironmentVariable("HOME", profileDir);
            Environment.SetEnvironmentVariable("LOCALAPPDATA", localAppData);
            Environment.SetEnvironmentVariable("APPDATA", appData);
            Environment.SetEnvironmentVariable("TEMP", tempDir);
            Environment.SetEnvironmentVariable("TMP", tempDir);
            Environment.SetEnvironmentVariable("AGY_CLI_DISABLE_AUTO_UPDATE", "true");

            if (sshLogin)
            {
                Environment.SetEnvironmentVariable("NO_BROWSER", "true");
                Environment.SetEnvironmentVariable("SSH_CONNECTION", "127.0.0.1 50000 127.0.0.1 22");
            }
        }

        Environment.SetEnvironmentVariable("FLEET_BRIDGE_TARGET", null);
        Environment.SetEnvironmentVariable("FLEET_BRIDGE_SSH_LOGIN", null);
        Environment.SetEnvironmentVariable("FLEET_BRIDGE_AUTO_VT_REPLIES", null);
        Environment.SetEnvironmentVariable("FLEET_BRIDGE_COLS", null);
        Environment.SetEnvironmentVariable("FLEET_BRIDGE_ROWS", null);
        Environment.SetEnvironmentVariable("FLEET_BRIDGE_PROFILE_MARKER", null);
        Environment.SetEnvironmentVariable("FLEET_BRIDGE_FRAME_TIMEOUT_MS", null);
    }

    private static void EnsureSafeGitConfig(string gitConfigPath)
    {
        const string safeSnippet = "[safe]\n\tdirectory = *\n";
        var utf8NoBom = new UTF8Encoding(false);
        try
        {
            if (!File.Exists(gitConfigPath))
            {
                File.WriteAllText(gitConfigPath, safeSnippet, utf8NoBom);
                return;
            }

            string existing = File.ReadAllText(gitConfigPath, utf8NoBom);
            if (!existing.Contains("directory = *", StringComparison.Ordinal))
            {
                string separator = existing.EndsWith('\n') || existing.Length == 0 ? string.Empty : "\n";
                File.AppendAllText(gitConfigPath, separator + safeSnippet, utf8NoBom);
            }
        }
        catch
        {
            // Non-fatal if .gitconfig is locked by concurrent initialization.
        }
    }

    private static int RunPipe(string targetExe, string[] agyArgs, Stream stdIn)
    {
        var psi = new ProcessStartInfo
        {
            FileName = targetExe,
            WorkingDirectory = Environment.CurrentDirectory,
            UseShellExecute = false,
            RedirectStandardInput = true,
            RedirectStandardOutput = true,
            RedirectStandardError = true,
            CreateNoWindow = true,
        };
        foreach (string arg in agyArgs)
            psi.ArgumentList.Add(arg);

        IntPtr job = CreateKillOnCloseJob();
        try
        {
            using var proc = Process.Start(psi);
            if (proc == null)
            {
                Console.Error.WriteLine("AgyBridge worker error: failed to start target process.");
                return 1;
            }

            TryAssignProcessToJob(job, proc.Handle);

            using Stream outDst = Console.OpenStandardOutput();
            using Stream errDst = Console.OpenStandardError();

            Task inPump = PumpStreamAsync(stdIn, proc.StandardInput.BaseStream, closeDstOnEnd: true);
            Task outPump = PumpStreamAsync(proc.StandardOutput.BaseStream, outDst, closeDstOnEnd: false);
            Task errPump = PumpStreamAsync(proc.StandardError.BaseStream, errDst, closeDstOnEnd: false);

            proc.WaitForExit();
            Task.WaitAll(new[] { outPump, errPump }, TimeSpan.FromSeconds(3));
            _ = inPump;
            return proc.ExitCode;
        }
        finally
        {
            TryCloseHandle(job);
        }
    }

    private static int RunConPty(string targetExe, string[] agyArgs, short cols, short rows, bool autoVtReplies, Stream stdIn)
    {
        if (!CreatePipe(out SafeFileHandle conPtyInRead, out SafeFileHandle conPtyInWrite, IntPtr.Zero, 0))
            throw new Win32Exception(Marshal.GetLastWin32Error(), "CreatePipe (input) failed.");
        if (!CreatePipe(out SafeFileHandle conPtyOutRead, out SafeFileHandle conPtyOutWrite, IntPtr.Zero, 0))
        {
            conPtyInRead.Dispose();
            conPtyInWrite.Dispose();
            throw new Win32Exception(Marshal.GetLastWin32Error(), "CreatePipe (output) failed.");
        }

        IntPtr hPC = IntPtr.Zero;
        IntPtr attrList = IntPtr.Zero;
        IntPtr job = IntPtr.Zero;
        var pi = default(PROCESS_INFORMATION);

        try
        {
            int hr = CreatePseudoConsole(
                new COORD { X = cols, Y = rows },
                conPtyInRead,
                conPtyOutWrite,
                0,
                out hPC);
            if (hr != 0)
                throw new Win32Exception(hr, $"CreatePseudoConsole failed (HRESULT 0x{hr:X8}).");

            // Close the pseudo-console side handles so EOF propagates when ConPTY closes.
            conPtyInRead.Dispose();
            conPtyOutWrite.Dispose();

            IntPtr attrSize = IntPtr.Zero;
            InitializeProcThreadAttributeList(IntPtr.Zero, 1, 0, ref attrSize);
            attrList = Marshal.AllocHGlobal(attrSize);
            if (!InitializeProcThreadAttributeList(attrList, 1, 0, ref attrSize))
                throw new Win32Exception(Marshal.GetLastWin32Error(), "InitializeProcThreadAttributeList failed.");

            if (!UpdateProcThreadAttribute(
                    attrList,
                    0,
                    (IntPtr)PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE,
                    hPC,
                    (IntPtr)IntPtr.Size,
                    IntPtr.Zero,
                    IntPtr.Zero))
            {
                throw new Win32Exception(Marshal.GetLastWin32Error(), "UpdateProcThreadAttribute failed.");
            }

            var siEx = new STARTUPINFOEX
            {
                StartupInfo = new STARTUPINFO
                {
                    cb = Marshal.SizeOf<STARTUPINFOEX>(),
                    dwFlags = STARTF_USESTDHANDLES,
                },
                lpAttributeList = attrList,
            };

            string cmdLine = BuildCommandLine(targetExe, agyArgs);
            if (!CreateProcessW(
                    null,
                    cmdLine,
                    IntPtr.Zero,
                    IntPtr.Zero,
                    false,
                    EXTENDED_STARTUPINFO_PRESENT,
                    IntPtr.Zero,
                    Environment.CurrentDirectory,
                    ref siEx,
                    out pi))
            {
                int err = Marshal.GetLastWin32Error();
                throw new Win32Exception(err, $"CreateProcessW failed for '{targetExe}' (error {err}).");
            }

            job = CreateKillOnCloseJob();
            TryAssignProcessToJob(job, pi.hProcess);

            using var conOutStream = new FileStream(conPtyOutRead, FileAccess.Read, 4096, isAsync: false);
            using var conInStream = new FileStream(conPtyInWrite, FileAccess.Write, 4096, isAsync: false);
            using Stream stdOut = Console.OpenStandardOutput();
            using var inLock = new SemaphoreSlim(1, 1);

            Task outPump = PumpConPtyOutAsync(conOutStream, stdOut, conInStream, inLock, autoVtReplies);
            Task inPump = PumpStreamWithLockAsync(stdIn, conInStream, inLock, closeDstOnEnd: false);

            Task procWaitTask = Task.Run(() => WaitForSingleObject(pi.hProcess, INFINITE));
            int completed = Task.WaitAny(new[] { procWaitTask, inPump });
            if (completed == 1 && WaitForSingleObject(pi.hProcess, 400) != 0)
            {
                TerminateProcess(pi.hProcess, 1);
                WaitForSingleObject(pi.hProcess, 2000);
            }

            uint exitCode = 1;
            GetExitCodeProcess(pi.hProcess, out exitCode);

            // Closing the pseudo-console flushes remaining output and signals EOF on conOutStream.
            ClosePseudoConsole(hPC);
            hPC = IntPtr.Zero;

            outPump.Wait(TimeSpan.FromMilliseconds(1500));
            _ = inPump;
            return unchecked((int)exitCode);
        }
        finally
        {
            if (hPC != IntPtr.Zero)
                ClosePseudoConsole(hPC);
            if (attrList != IntPtr.Zero)
            {
                DeleteProcThreadAttributeList(attrList);
                Marshal.FreeHGlobal(attrList);
            }
            TryCloseHandle(pi.hThread);
            TryCloseHandle(pi.hProcess);
            TryCloseHandle(job);
            conPtyInRead.Dispose();
            conPtyInWrite.Dispose();
            conPtyOutRead.Dispose();
            conPtyOutWrite.Dispose();
        }
    }

    private static async Task PumpStreamAsync(Stream src, Stream dst, bool closeDstOnEnd)
    {
        byte[] buffer = new byte[4096];
        try
        {
            while (true)
            {
                int read = await src.ReadAsync(buffer, 0, buffer.Length).ConfigureAwait(false);
                if (read <= 0)
                    break;
                await dst.WriteAsync(buffer, 0, read).ConfigureAwait(false);
                await dst.FlushAsync().ConfigureAwait(false);
            }
        }
        catch
        {
            // Expected when pipes close during shutdown.
        }
        finally
        {
            if (closeDstOnEnd)
            {
                try { dst.Close(); } catch { }
            }
        }
    }

    private static async Task PumpStreamWithLockAsync(Stream src, Stream dst, SemaphoreSlim dstLock, bool closeDstOnEnd)
    {
        byte[] buffer = new byte[4096];
        try
        {
            while (true)
            {
                int read = await src.ReadAsync(buffer, 0, buffer.Length).ConfigureAwait(false);
                if (read <= 0)
                    break;
                await dstLock.WaitAsync().ConfigureAwait(false);
                try
                {
                    await dst.WriteAsync(buffer, 0, read).ConfigureAwait(false);
                    await dst.FlushAsync().ConfigureAwait(false);
                }
                finally
                {
                    dstLock.Release();
                }
            }
        }
        catch
        {
            // Expected when pipes close during shutdown.
        }
        finally
        {
            if (closeDstOnEnd)
            {
                try { dst.Close(); } catch { }
            }
        }
    }

    private static async Task PumpConPtyOutAsync(
        Stream src,
        Stream dst,
        Stream conIn,
        SemaphoreSlim inLock,
        bool autoVtReplies)
    {
        byte[] buffer = new byte[4096];
        try
        {
            while (true)
            {
                int read = await src.ReadAsync(buffer, 0, buffer.Length).ConfigureAwait(false);
                if (read <= 0)
                    break;

                await dst.WriteAsync(buffer, 0, read).ConfigureAwait(false);
                await dst.FlushAsync().ConfigureAwait(false);

                if (autoVtReplies)
                {
                    string chunk = Encoding.UTF8.GetString(buffer, 0, read);
                    if (chunk.Contains("\x1b[6n", StringComparison.Ordinal))
                        await WriteAsciiLockedAsync(conIn, inLock, "\x1b[1;1R").ConfigureAwait(false);
                    if (chunk.Contains("\x1b]11;?", StringComparison.Ordinal))
                        await WriteAsciiLockedAsync(conIn, inLock, "\x1b]11;rgb:1e1e/1e1e/1e1e\x07").ConfigureAwait(false);
                    if (chunk.Contains("\x1b[c", StringComparison.Ordinal))
                        await WriteAsciiLockedAsync(conIn, inLock, "\x1b[?1;2c").ConfigureAwait(false);
                }
            }
        }
        catch
        {
            // Expected when pipes close during shutdown.
        }
    }

    private static async Task WriteAsciiLockedAsync(Stream dst, SemaphoreSlim dstLock, string ascii)
    {
        byte[] bytes = Encoding.ASCII.GetBytes(ascii);
        await dstLock.WaitAsync().ConfigureAwait(false);
        try
        {
            await dst.WriteAsync(bytes, 0, bytes.Length).ConfigureAwait(false);
            await dst.FlushAsync().ConfigureAwait(false);
        }
        finally
        {
            dstLock.Release();
        }
    }

    public const int MaxTargetCommandLineChars = 32_512;

    internal static bool TryValidateTargetCommandLine(
        string targetExe,
        string[] agyArgs,
        out int actualLength,
        out string? errorMessage)
    {
        actualLength = BuildCommandLine(targetExe, agyArgs).Length;
        if (actualLength > MaxTargetCommandLineChars)
        {
            errorMessage = $"Độ dài dòng lệnh tới AGY vượt giới hạn Windows ({actualLength} > {MaxTargetCommandLineChars} ký tự). Hãy rút ngắn brief hoặc truyền qua stdin.";
            return false;
        }

        errorMessage = null;
        return true;
    }

    private static string BuildCommandLine(string executable, string[] args)
    {
        var sb = new StringBuilder();
        AppendQuotedArg(sb, executable);
        foreach (string arg in args)
        {
            sb.Append(' ');
            AppendQuotedArg(sb, arg);
        }
        return sb.ToString();
    }

    private static void AppendQuotedArg(StringBuilder sb, string arg)
    {
        if (arg.Length > 0 && !arg.Any(c => char.IsWhiteSpace(c) || c == '"'))
        {
            sb.Append(arg);
            return;
        }

        sb.Append('"');
        int backslashes = 0;
        foreach (char c in arg)
        {
            if (c == '\\')
            {
                backslashes++;
            }
            else if (c == '"')
            {
                sb.Append('\\', backslashes * 2 + 1);
                sb.Append('"');
                backslashes = 0;
            }
            else
            {
                if (backslashes > 0)
                {
                    sb.Append('\\', backslashes);
                    backslashes = 0;
                }
                sb.Append(c);
            }
        }
        if (backslashes > 0)
            sb.Append('\\', backslashes * 2);
        sb.Append('"');
    }

    private static short ParseShortEnv(string name, short fallback, short min, short max)
    {
        string? raw = Environment.GetEnvironmentVariable(name);
        if (short.TryParse(raw, out short parsed))
            return Math.Clamp(parsed, min, max);
        return fallback;
    }
}
