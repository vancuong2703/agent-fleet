using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Security;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using System.Text.Json.Serialization;
using Microsoft.Win32.SafeHandles;

namespace AgyBridge;

internal static class Program
{
    private const string SharedBinDir = @"C:\ProgramData\FleetAgy\bin";
    private const string SharedWorkspaceRoot = @"C:\ProgramData\FleetAgy\workspace";
    private const int STD_INPUT_HANDLE = -10;
    private const int STD_OUTPUT_HANDLE = -11;
    private const uint ENABLE_PROCESSED_INPUT = 0x0001;
    private const uint ENABLE_LINE_INPUT = 0x0002;
    private const uint ENABLE_ECHO_INPUT = 0x0004;
    private const uint ENABLE_VIRTUAL_TERMINAL_INPUT = 0x0200;
    private const uint ENABLE_VIRTUAL_TERMINAL_PROCESSING = 0x0004;

    private static readonly HashSet<string> HeadlessFlags = new(StringComparer.Ordinal)
    {
        "-p", "--print", "--prompt", "--version", "-V", "--help", "-h",
        "models", "mcp", "plugin", "plugins", "agent", "agents", "changelog", "acp",
    };

    private static readonly string[] ProfileEnvVarsToStrip =
    {
        "USERPROFILE", "HOME", "APPDATA", "LOCALAPPDATA", "HOMEDRIVE", "HOMEPATH", "TEMP", "TMP",
    };

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern IntPtr GetStdHandle(int nStdHandle);

    [DllImport("kernel32.dll")]
    private static extern uint GetConsoleOutputCP();

    [DllImport("kernel32.dll")]
    private static extern uint GetConsoleCP();

    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool SetConsoleOutputCP(uint wCodePageID);

    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool SetConsoleCP(uint wCodePageID);

    private const uint CP_UTF8 = 65001;

    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool GetConsoleMode(IntPtr hConsoleHandle, out uint lpMode);

    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool SetConsoleMode(IntPtr hConsoleHandle, uint dwMode);

    public static int Main(string[] args)
    {
        if (args.Length > 0 && (args[0] == "--pipe-worker" || args[0] == "--conpty-worker"))
        {
            if (args.Length != 1)
            {
                Console.Error.WriteLine($"AgyBridge worker error: unexpected extra arguments after '{args[0]}'.");
                return 2;
            }

            bool useConPty = args[0] == "--conpty-worker";
            TimeSpan frameTimeout = ArgFrameCodec.DefaultReadTimeout;
            string? rawTimeoutMs = Environment.GetEnvironmentVariable("FLEET_BRIDGE_FRAME_TIMEOUT_MS");
            if (int.TryParse(rawTimeoutMs, out int timeoutMs) && timeoutMs > 0)
                frameTimeout = TimeSpan.FromMilliseconds(timeoutMs);

            Console.InputEncoding = new UTF8Encoding(false);
            Console.OutputEncoding = new UTF8Encoding(false);

            using Stream rawStdIn = Console.OpenStandardInput();
            string[] agyArgs;
            try
            {
                agyArgs = ArgFrameCodec.ReadFrame(rawStdIn, frameTimeout);
            }
            catch (Exception ex)
            {
                Console.Error.WriteLine($"AgyBridge worker error: failed to read argument frame ({ex.Message}).");
                return 1;
            }

            return ConPtyWorker.RunWorker(useConPty, agyArgs, rawStdIn);
        }

        return RunOuter(args);
    }

    private static int RunOuter(string[] args)
    {
        // Callers that capture our output (Fleet, AgyAccountManager, shells) decode it as UTF-8;
        // without this, Vietnamese error messages arrive as mojibake in the OEM code page.
        if (Console.IsErrorRedirected || Console.IsOutputRedirected)
            Console.OutputEncoding = new UTF8Encoding(false);

        string? explicitAccountId = null;
        bool sshLogin = false;
        bool forceConpty = false;
        bool autoVtReplies = false;
        short? explicitCols = null;
        int idx = 0;

        while (idx < args.Length)
        {
            string arg = args[idx];
            if (arg == "--fleet-account")
            {
                if (idx + 1 >= args.Length)
                {
                    Console.Error.WriteLine("Missing account id after --fleet-account.");
                    return 1;
                }
                explicitAccountId = args[idx + 1].Trim().ToLowerInvariant();
                idx += 2;
                continue;
            }
            if (arg == "--cols")
            {
                if (idx + 1 >= args.Length || !short.TryParse(args[idx + 1], out short parsedCols))
                {
                    Console.Error.WriteLine("Missing or invalid width after --cols.");
                    return 1;
                }
                explicitCols = Math.Clamp(parsedCols, (short)20, (short)2000);
                idx += 2;
                continue;
            }
            if (arg == "--ssh-login")
            {
                sshLogin = true;
                idx++;
                continue;
            }
            if (arg == "--force-conpty")
            {
                forceConpty = true;
                idx++;
                continue;
            }
            if (arg == "--auto-vt-replies")
            {
                autoVtReplies = true;
                idx++;
                continue;
            }
            break;
        }

        string exeStem = Path.GetFileNameWithoutExtension(Environment.ProcessPath ?? string.Empty).ToLowerInvariant();
        string accountId = !string.IsNullOrWhiteSpace(explicitAccountId) ? explicitAccountId : exeStem;

        if (string.IsNullOrWhiteSpace(accountId) || accountId == "agybridge")
        {
            PrintUsage();
            return 0;
        }

        string[] agyArgs = args[idx..];
        string accountsDir = GetAccountsDir();
        AccountRecord? account = LoadAccount(accountsDir, accountId);
        if (account == null)
        {
            Console.Error.WriteLine($"Không tìm thấy tài khoản '{accountId}' trong accounts.json ({accountsDir}).");
            return 1;
        }
        if (!account.Enabled)
        {
            Console.Error.WriteLine($"Tài khoản '{accountId}' đang bị tắt (disabled).");
            return 1;
        }
        if (!account.AgyInstalled)
        {
            Console.Error.WriteLine($"Tài khoản '{accountId}' chưa cài AGY shim (agyInstalled=false). Hãy bấm '2. Cài AGY' trong AgyAccountManager.");
            return 1;
        }

        string secretPath = Path.Combine(accountsDir, "secrets", $"{account.Id}.dpapi");
        string password;
        try
        {
            password = DpapiSecret.UnprotectFromFile(secretPath, account.Id);
        }
        catch (Exception ex)
        {
            Console.Error.WriteLine($"Không giải mã được thông tin đăng nhập cho '{account.Id}': {ex.Message}");
            return 1;
        }

        string cwd = Environment.CurrentDirectory;
        if (!AclGrant.IsSafeTargetDirectory(cwd))
        {
            cwd = Path.Combine(SharedWorkspaceRoot, account.Id);
            Directory.CreateDirectory(cwd);
        }

        AclGrant.EnsureWorkspaceAccess(cwd, account.WindowsUser, ExtractAddDirs(agyArgs));

        // CreateProcessWithLogonW does not reliably honour a working directory inside another
        // user's profile (error 267, or the child silently starting in C:\). Launch the worker
        // in a shared directory the account can always open and let it enter the real cwd itself.
        string launchDir = Path.Combine(SharedWorkspaceRoot, account.Id);
        try
        {
            Directory.CreateDirectory(launchDir);
            if (!string.Equals(Path.GetFullPath(launchDir), Path.GetFullPath(cwd), StringComparison.OrdinalIgnoreCase))
                AclGrant.EnsureWorkspaceAccess(launchDir, account.WindowsUser);
        }
        catch (Exception ex)
        {
            Console.Error.WriteLine($"Không chuẩn bị được thư mục khởi chạy '{launchDir}': {ex.Message}");
            return 1;
        }

        string selfExe = Environment.ProcessPath ?? string.Empty;
        string sharedBridge = Path.Combine(SharedBinDir, "AgyBridge.exe");
        string workerExe;
        if (Directory.Exists(SharedBinDir) && !string.IsNullOrEmpty(selfExe) && File.Exists(selfExe))
        {
            if (!TrySyncSharedWorkerBinary(selfExe, sharedBridge, out workerExe, out string? syncError))
            {
                Console.Error.WriteLine(syncError);
                return 1;
            }
        }
        else
        {
            workerExe = File.Exists(sharedBridge) ? sharedBridge : selfExe;
        }

        string targetAgyBin = !string.IsNullOrWhiteSpace(account.TargetAgyBin) && File.Exists(account.TargetAgyBin)
            ? account.TargetAgyBin
            : Path.Combine(SharedBinDir, "agy.exe");

        if (!ConPtyWorker.TryValidateTargetCommandLine(targetAgyBin, agyArgs, out _, out string? cmdErr))
        {
            Console.Error.WriteLine(cmdErr);
            return 1;
        }

        byte[] frameBytes;
        try
        {
            frameBytes = ArgFrameCodec.BuildFrame(agyArgs);
        }
        catch (Exception ex)
        {
            Console.Error.WriteLine($"Không thể đóng gói tham số cho worker: {ex.Message}");
            return 1;
        }

        bool isHeadless = !forceConpty && (HasHeadlessArg(agyArgs) || (Console.IsInputRedirected && Console.IsOutputRedirected));
        (short cols, short rows) = ReadConsoleSize();
        if (explicitCols.HasValue)
            cols = explicitCols.Value;

        var psi = new ProcessStartInfo
        {
            FileName = workerExe,
            WorkingDirectory = launchDir,
            UserName = account.WindowsUser,
            Password = ToSecureString(password),
            Domain = ".",
            LoadUserProfile = true,
            UseShellExecute = false,
            RedirectStandardInput = true,
            RedirectStandardOutput = true,
            RedirectStandardError = true,
            StandardInputEncoding = new UTF8Encoding(false),
            CreateNoWindow = true,
        };

        foreach (string key in ProfileEnvVarsToStrip)
            psi.Environment.Remove(key);

        psi.Environment["FLEET_BRIDGE_TARGET"] = targetAgyBin;
        psi.Environment["FLEET_BRIDGE_SSH_LOGIN"] = sshLogin ? "1" : "0";
        psi.Environment["FLEET_BRIDGE_AUTO_VT_REPLIES"] = autoVtReplies ? "1" : "0";
        psi.Environment["FLEET_BRIDGE_COLS"] = cols.ToString();
        psi.Environment["FLEET_BRIDGE_ROWS"] = rows.ToString();
        psi.Environment["FLEET_BRIDGE_PROFILE_MARKER"] = account.Id;
        psi.Environment[ConPtyWorker.CwdEnvVar] = cwd;

        psi.ArgumentList.Add(isHeadless ? "--pipe-worker" : "--conpty-worker");

        IntPtr job = ConPtyWorker.CreateKillOnCloseJob();
        using var consoleModeGuard = isHeadless ? null : new ConsoleVtScope();
        if (isHeadless || Console.IsInputRedirected || Console.IsOutputRedirected)
        {
            Console.InputEncoding = new UTF8Encoding(false);
            Console.OutputEncoding = new UTF8Encoding(false);
        }

        try
        {
            Process? started;
            try
            {
                started = Process.Start(psi);
            }
            catch (System.ComponentModel.Win32Exception ex)
            {
                Console.Error.WriteLine(DescribeLogonFailure(account, ex));
                return 1;
            }
            using var proc = started;
            if (proc == null)
            {
                Console.Error.WriteLine($"Không khởi chạy được worker cho '{account.Id}'.");
                return 1;
            }

            ConPtyWorker.TryAssignProcessToJob(job, proc.Handle);

            try
            {
                proc.StandardInput.BaseStream.Write(frameBytes, 0, frameBytes.Length);
                proc.StandardInput.BaseStream.Flush();
            }
            catch (IOException)
            {
                // Worker exited before consuming the frame; pumps below will still surface stderr/exit code.
            }

            using Stream stdIn = OpenRawStdInStream();
            using Stream stdOut = OpenRawStdOutStream();
            using Stream stdErr = Console.OpenStandardError();

            Task inPump = PumpStreamAsync(stdIn, proc.StandardInput.BaseStream, closeDstOnEnd: isHeadless);
            Task outPump = PumpStreamAsync(proc.StandardOutput.BaseStream, stdOut, closeDstOnEnd: false);
            Task errPump = PumpStreamAsync(proc.StandardError.BaseStream, stdErr, closeDstOnEnd: false);

            proc.WaitForExit();
            Task.WaitAll(new[] { outPump, errPump }, TimeSpan.FromSeconds(3));
            _ = inPump;
            return proc.ExitCode;
        }
        finally
        {
            ConPtyWorker.TryCloseHandle(job);
        }
    }

    internal static string BuildWorkerCommandLine(string workerExe, bool isHeadless) =>
        $"\"{workerExe}\" {(isHeadless ? "--pipe-worker" : "--conpty-worker")}";

    internal static bool TrySyncSharedWorkerBinary(
        string selfExe,
        string sharedBridge,
        out string workerExe,
        out string? errorMessage)
    {
        workerExe = sharedBridge;
        errorMessage = null;

        try
        {
            if (string.Equals(Path.GetFullPath(selfExe), Path.GetFullPath(sharedBridge), StringComparison.OrdinalIgnoreCase))
                return true;

            byte[] selfHash = ComputeFileSha256(selfExe);
            if (File.Exists(sharedBridge))
            {
                byte[] sharedHash = ComputeFileSha256(sharedBridge);
                if (selfHash.AsSpan().SequenceEqual(sharedHash))
                    return true;
            }

            File.Copy(selfExe, sharedBridge, overwrite: true);
            byte[] copiedHash = ComputeFileSha256(sharedBridge);
            if (selfHash.AsSpan().SequenceEqual(copiedHash))
                return true;

            errorMessage = $"Bản worker dùng chung '{sharedBridge}' không khớp sau khi sao chép. Hãy đóng các phiên agy phụ rồi thử lại.";
            return false;
        }
        catch (Exception ex)
        {
            errorMessage = $"Không thể đồng bộ worker binary tới '{sharedBridge}' ({ex.Message}). Hãy đóng các phiên agy phụ rồi thử lại.";
            return false;
        }
    }

    private static byte[] ComputeFileSha256(string path)
    {
        using var fs = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete);
        return SHA256.HashData(fs);
    }

    internal static string DescribeLogonFailure(string accountId, string user, int nativeErrorCode, string message)
    {
        string hint = nativeErrorCode switch
        {
            // ERROR_LOGON_FAILURE: stored secret and Windows password differ. Each attempt counts
            // toward the lockout policy, so tell the user to resync instead of retrying.
            1326 => $"Mật khẩu đã lưu không khớp với user Windows '{user}'. Mở AgyAccountManager và bấm lại '1. Tạo User' để đặt lại mật khẩu (đừng chạy lại lệnh này nhiều lần, Windows sẽ khoá user).",
            1909 => $"User Windows '{user}' đang bị khoá do nhập sai mật khẩu nhiều lần. Chờ hết thời gian khoá (xem 'net accounts') rồi bấm lại '1. Tạo User' trong AgyAccountManager.",
            1331 => $"User Windows '{user}' đang bị tắt. Bật lại hoặc bấm '1. Tạo User' trong AgyAccountManager.",
            1385 or 1069 => $"User Windows '{user}' không được phép đăng nhập kiểu này (chính sách Local Security Policy).",
            1317 => $"Không tìm thấy user Windows '{user}'. Bấm '1. Tạo User' trong AgyAccountManager.",
            87 or -2147024809 => $"Tham số khởi chạy cho user Windows '{user}' không hợp lệ (có thể do dòng lệnh hoặc đường dẫn quá dài): {message}.",
            206 or -2147024690 => $"Đường dẫn hoặc dòng lệnh cho user Windows '{user}' vượt quá giới hạn độ dài của Windows: {message}.",
            _ => $"Không khởi chạy được AGY dưới user Windows '{user}': {message} (mã {nativeErrorCode}).",
        };
        return $"[{accountId}] {hint}";
    }

    private static string DescribeLogonFailure(AccountRecord account, System.ComponentModel.Win32Exception ex) =>
        DescribeLogonFailure(account.Id, account.WindowsUser, ex.NativeErrorCode, ex.Message);

    private static bool HasHeadlessArg(string[] args)
    {
        foreach (string arg in args)
        {
            if (HeadlessFlags.Contains(arg))
                return true;
            if (arg.StartsWith("--prompt=", StringComparison.Ordinal) ||
                arg.StartsWith("-p=", StringComparison.Ordinal))
                return true;
        }
        return false;
    }

    private static IEnumerable<string> ExtractAddDirs(string[] args)
    {
        for (int i = 0; i < args.Length; i++)
        {
            string arg = args[i];
            if ((arg == "--add-dir" || arg == "-C" || arg == "--cwd") && i + 1 < args.Length)
            {
                yield return args[i + 1];
                i++;
            }
            else if (arg.StartsWith("--add-dir=", StringComparison.Ordinal))
            {
                yield return arg["--add-dir=".Length..];
            }
        }
    }

    private static (short cols, short rows) ReadConsoleSize()
    {
        try
        {
            if (!Console.IsOutputRedirected)
            {
                short w = (short)Math.Clamp(Console.WindowWidth, 20, 500);
                short h = (short)Math.Clamp(Console.WindowHeight, 10, 200);
                if (w > 0 && h > 0)
                    return (w, h);
            }
        }
        catch
        {
            // Fallback when no console handle is attached.
        }
        return (120, 35);
    }

    private static string GetAccountsDir()
    {
        string? env = Environment.GetEnvironmentVariable("FLEET_AGY_ACCOUNTS_DIR");
        if (!string.IsNullOrWhiteSpace(env))
            return Path.GetFullPath(env.Trim());
        return Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
            "agy-accounts");
    }

    private static AccountRecord? LoadAccount(string accountsDir, string accountId)
    {
        string registryPath = Path.Combine(accountsDir, "accounts.json");
        if (!File.Exists(registryPath))
            return null;

        try
        {
            string json = File.ReadAllText(registryPath, new UTF8Encoding(false));
            var registry = JsonSerializer.Deserialize<AccountsRegistry>(json);
            return registry?.Accounts?.FirstOrDefault(a =>
                string.Equals(a.Id, accountId, StringComparison.OrdinalIgnoreCase));
        }
        catch
        {
            return null;
        }
    }

    private static Stream OpenRawStdInStream()
    {
        if (!Console.IsInputRedirected)
        {
            IntPtr hIn = GetStdHandle(STD_INPUT_HANDLE);
            if (hIn != IntPtr.Zero && hIn != new IntPtr(-1))
                return new FileStream(new SafeFileHandle(hIn, ownsHandle: false), FileAccess.Read, 4096, isAsync: false);
        }
        return Console.OpenStandardInput();
    }

    private static Stream OpenRawStdOutStream()
    {
        if (!Console.IsOutputRedirected)
        {
            IntPtr hOut = GetStdHandle(STD_OUTPUT_HANDLE);
            if (hOut != IntPtr.Zero && hOut != new IntPtr(-1))
                return new FileStream(new SafeFileHandle(hOut, ownsHandle: false), FileAccess.Write, 4096, isAsync: false);
        }
        return Console.OpenStandardOutput();
    }

    private static SecureString ToSecureString(string value)
    {
        var ss = new SecureString();
        foreach (char c in value)
            ss.AppendChar(c);
        ss.MakeReadOnly();
        return ss;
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
            // Expected when worker exits.
        }
        finally
        {
            if (closeDstOnEnd)
            {
                try { dst.Close(); } catch { }
            }
        }
    }

    private static void PrintUsage()
    {
        Console.WriteLine("AgyBridge — Multi-account Windows logon & ConPTY bridge for AGY CLI.");
        Console.WriteLine("Cau noi dang nhap Windows rieng va ConPTY cho AGY nhieu tai khoan.");
        Console.WriteLine();
        Console.WriteLine("Usage / Cach dung:");
        Console.WriteLine("  agy2.exe [agy args...]                       Run using shim filename as account ID (agy2)");
        Console.WriteLine("  AgyBridge.exe --fleet-account agy2 [args...] Specify account ID explicitly");
        Console.WriteLine("  Options: --ssh-login   Disable browser auto-launch for OAuth login");
        Console.WriteLine("           --force-conpty Force interactive ConPTY mode");
    }

    private sealed class ConsoleVtScope : IDisposable
    {
        private readonly IntPtr _hIn;
        private readonly IntPtr _hOut;
        private readonly uint _origInMode;
        private readonly uint _origOutMode;
        private readonly bool _hasIn;
        private readonly bool _hasOut;
        private readonly uint _origOutCp;
        private readonly uint _origInCp;

        public ConsoleVtScope()
        {
            // ConPTY emits UTF-8, and the bridge copies those bytes straight to the console with
            // WriteFile. A console left on the OEM code page (437/850/1258) renders box-drawing
            // and Vietnamese text as mojibake (â”€), so switch to UTF-8 for the session and
            // restore the caller's code pages on exit. Input is switched too so typed non-ASCII
            // text reaches AGY as UTF-8.
            _origOutCp = GetConsoleOutputCP();
            _origInCp = GetConsoleCP();
            if (_origOutCp != 0 && _origOutCp != CP_UTF8)
                SetConsoleOutputCP(CP_UTF8);
            if (_origInCp != 0 && _origInCp != CP_UTF8)
                SetConsoleCP(CP_UTF8);

            _hIn = GetStdHandle(STD_INPUT_HANDLE);
            _hOut = GetStdHandle(STD_OUTPUT_HANDLE);

            if (!Console.IsInputRedirected && _hIn != IntPtr.Zero && GetConsoleMode(_hIn, out _origInMode))
            {
                _hasIn = true;
                uint newMode = (_origInMode & ~(ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT | ENABLE_PROCESSED_INPUT))
                               | ENABLE_VIRTUAL_TERMINAL_INPUT;
                SetConsoleMode(_hIn, newMode);
            }

            if (!Console.IsOutputRedirected && _hOut != IntPtr.Zero && GetConsoleMode(_hOut, out _origOutMode))
            {
                _hasOut = true;
                SetConsoleMode(_hOut, _origOutMode | ENABLE_VIRTUAL_TERMINAL_PROCESSING);
            }
        }

        public void Dispose()
        {
            if (_hasIn)
                SetConsoleMode(_hIn, _origInMode);
            if (_hasOut)
                SetConsoleMode(_hOut, _origOutMode);
            if (_origOutCp != 0 && _origOutCp != CP_UTF8)
                SetConsoleOutputCP(_origOutCp);
            if (_origInCp != 0 && _origInCp != CP_UTF8)
                SetConsoleCP(_origInCp);
        }
    }

    private sealed class AccountsRegistry
    {
        [JsonPropertyName("accounts")]
        public List<AccountRecord>? Accounts { get; set; }
    }

    private sealed class AccountRecord
    {
        [JsonPropertyName("id")]
        public string Id { get; set; } = string.Empty;

        [JsonPropertyName("windowsUser")]
        public string WindowsUser { get; set; } = string.Empty;

        [JsonPropertyName("targetAgyBin")]
        public string TargetAgyBin { get; set; } = string.Empty;

        [JsonPropertyName("agyInstalled")]
        public bool AgyInstalled { get; set; }

        [JsonPropertyName("enabled")]
        public bool Enabled { get; set; }
    }
}
