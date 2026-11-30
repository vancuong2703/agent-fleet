using System.Diagnostics;
using System.Text;
using System.Text.RegularExpressions;

namespace AgyAccountManager;

public sealed record OAuthSessionSnapshot(
    string AccountId,
    string Phase,
    string Tone,
    string Message,
    string? Url,
    bool Submitting,
    bool Succeeded);

/// <summary>
/// Manages AGY's headless ConPTY OAuth flow, emits snapshots to any UI host, and polls `/usage` until sign-in is stored.
/// </summary>
public sealed class OAuthLoginSession : IDisposable
{
    private static readonly Regex CsiRegex = new(@"\x1b\[[0-9;?<>]*[A-Za-z@]", RegexOptions.Compiled);
    private static readonly Regex OscRegex = new(@"\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)", RegexOptions.Compiled);
    private static readonly Regex OAuthUrlRegex = new(
        @"https://accounts\.google\.com/o/oauth2/[A-Za-z0-9\-._~:/?#\[\]@!$&'()*+,;=%]+",
        RegexOptions.Compiled);

    private readonly StringBuilder _cleanBuffer = new();
    private AgyManagedAccountRecord? _account;
    private Process? _proc;
    private int _generation;
    private bool _sentOAuthEnter;
    private volatile bool _awaitingSignIn;
    private int _scanOffset;
    private string? _currentOAuthUrl;
    private bool _disposed;

    public event Action<OAuthSessionSnapshot>? StateChanged;

    public OAuthSessionSnapshot? Current { get; private set; }

    public void Start(AgyManagedAccountRecord account)
    {
        ObjectDisposedException.ThrowIf(_disposed, this);
        _account = account;

        if (!File.Exists(account.BinPath))
        {
            Emit(new OAuthSessionSnapshot(
                account.Id,
                "error",
                "danger",
                $"Chưa cài shim tại {account.BinPath}. Hãy chạy bước '2. Cài AGY' trước.",
                null,
                false,
                false));
            return;
        }

        int gen = Interlocked.Increment(ref _generation);
        KillActiveProcess();

        lock (_cleanBuffer)
            _cleanBuffer.Clear();

        _sentOAuthEnter = false;
        _awaitingSignIn = false;
        _scanOffset = 0;
        _currentOAuthUrl = null;

        Emit(new OAuthSessionSnapshot(
            account.Id,
            "waiting",
            "info",
            $"Đang khởi chạy AGY ({account.Id}) và lấy link đăng nhập Google OAuth…",
            null,
            false,
            false));

        string workDir = Directory.Exists(AccountProvisioner.SharedWorkspaceDir)
            ? AccountProvisioner.SharedWorkspaceDir
            : Path.GetTempPath();

        var psi = new ProcessStartInfo
        {
            FileName = account.BinPath,
            Arguments = "--force-conpty --ssh-login --auto-vt-replies --cols 1000",
            WorkingDirectory = workDir,
            UseShellExecute = false,
            CreateNoWindow = true,
            RedirectStandardInput = true,
            RedirectStandardOutput = true,
            RedirectStandardError = true,
            StandardInputEncoding = new UTF8Encoding(false),
            StandardOutputEncoding = Encoding.UTF8,
            StandardErrorEncoding = Encoding.UTF8,
        };

        Process? started;
        try
        {
            started = Process.Start(psi);
        }
        catch (Exception ex)
        {
            Emit(new OAuthSessionSnapshot(
                account.Id,
                "error",
                "danger",
                $"Không khởi chạy được {account.Id}: {ex.Message}",
                null,
                false,
                false));
            return;
        }

        if (started == null)
        {
            Emit(new OAuthSessionSnapshot(
                account.Id,
                "error",
                "danger",
                $"Không khởi chạy được tiến trình đăng nhập cho {account.Id}.",
                null,
                false,
                false));
            return;
        }

        _proc = started;
        _ = Task.Run(() => PumpProcessStreamAsync(started, started.StandardOutput.BaseStream, gen));
        _ = Task.Run(() => PumpProcessStreamAsync(started, started.StandardError.BaseStream, gen));
    }

    public void SubmitCode(string rawCode)
    {
        AgyManagedAccountRecord? account = _account;
        if (account == null)
            return;

        string code = (rawCode ?? string.Empty).Trim();
        if (string.IsNullOrWhiteSpace(code))
        {
            Emit(new OAuthSessionSnapshot(
                account.Id,
                _currentOAuthUrl != null ? "link" : "waiting",
                "warning",
                "Hãy dán mã xác thực từ trình duyệt vào ô bên dưới trước khi xác nhận.",
                _currentOAuthUrl,
                false,
                false));
            return;
        }

        Process? proc = _proc;
        if (proc == null || proc.HasExited)
        {
            Emit(new OAuthSessionSnapshot(
                account.Id,
                "waiting",
                "warning",
                "Phiên lấy link đã đóng. Đang tạo lại link OAuth mới…",
                null,
                false,
                false));
            Start(account);
            return;
        }

        lock (_cleanBuffer)
            _scanOffset = _cleanBuffer.Length;

        _awaitingSignIn = true;
        int gen = Volatile.Read(ref _generation);
        Emit(new OAuthSessionSnapshot(
            account.Id,
            "verifying",
            "info",
            "Đang gửi mã xác thực cho AGY và chờ xác nhận tài khoản Google…",
            _currentOAuthUrl,
            true,
            false));

        try
        {
            proc.StandardInput.Write(code + "\r");
            proc.StandardInput.Flush();
        }
        catch (Exception ex)
        {
            _awaitingSignIn = false;
            Emit(new OAuthSessionSnapshot(
                account.Id,
                "error",
                "danger",
                $"Không gửi được mã xác thực ({ex.Message}). Bấm 'Lấy link mới'.",
                _currentOAuthUrl,
                false,
                false));
            return;
        }

        _ = VerifyLoginByQuotaAsync(account, gen);
    }

    public void Stop()
    {
        Interlocked.Increment(ref _generation);
        _awaitingSignIn = false;
        KillActiveProcess();
    }

    public void Dispose()
    {
        if (_disposed)
            return;
        _disposed = true;
        Stop();
    }

    private void Emit(OAuthSessionSnapshot snapshot)
    {
        Current = snapshot;
        StateChanged?.Invoke(snapshot);
    }

    private async Task PumpProcessStreamAsync(Process proc, Stream stream, int gen)
    {
        byte[] buffer = new byte[4096];
        Decoder decoder = Encoding.UTF8.GetDecoder();
        char[] chars = new char[4096];

        try
        {
            while (Volatile.Read(ref _generation) == gen)
            {
                int read = await stream.ReadAsync(buffer, 0, buffer.Length).ConfigureAwait(false);
                if (read <= 0)
                    break;

                int charCount = decoder.GetChars(buffer, 0, read, chars, 0, flush: false);
                if (charCount <= 0)
                    continue;

                string rawChunk = new(chars, 0, charCount);
                string cleanChunk = StripAnsi(rawChunk);
                string snapshot;
                lock (_cleanBuffer)
                {
                    _cleanBuffer.Append(cleanChunk);
                    snapshot = _cleanBuffer.ToString();
                }

                HandleCleanOutputSnapshot(proc, snapshot, gen);
            }
        }
        catch
        {
            // Process exited or session stopped.
        }
    }

    private void HandleCleanOutputSnapshot(Process proc, string snapshot, int gen)
    {
        AgyManagedAccountRecord? account = _account;
        if (account == null || Volatile.Read(ref _generation) != gen)
            return;

        if (!_sentOAuthEnter && snapshot.Contains("Google OAuth", StringComparison.Ordinal))
        {
            _sentOAuthEnter = true;
            _ = Task.Run(async () =>
            {
                await Task.Delay(250).ConfigureAwait(false);
                if (Volatile.Read(ref _generation) != gen)
                    return;
                try
                {
                    await proc.StandardInput.WriteAsync("\r").ConfigureAwait(false);
                    await proc.StandardInput.FlushAsync().ConfigureAwait(false);
                }
                catch
                {
                    // Process already closed.
                }
            });
        }

        if (_currentOAuthUrl == null)
        {
            Match match = OAuthUrlRegex.Match(snapshot);
            if (match.Success &&
                match.Value.Contains("state=", StringComparison.Ordinal) &&
                Uri.TryCreate(match.Value, UriKind.Absolute, out _))
            {
                _currentOAuthUrl = match.Value;
                Emit(new OAuthSessionSnapshot(
                    account.Id,
                    "link",
                    "success",
                    "Đã có link đăng nhập. Mở trong trình duyệt ẩn danh rồi dán mã xác thực.",
                    _currentOAuthUrl,
                    false,
                    false));
            }
        }

        if (_awaitingSignIn && _scanOffset >= 0 && _scanOffset <= snapshot.Length)
        {
            string afterSubmit = snapshot.Substring(_scanOffset);
            if (afterSubmit.Contains("Got an error:", StringComparison.OrdinalIgnoreCase) ||
                afterSubmit.Contains("token exchange failed", StringComparison.OrdinalIgnoreCase) ||
                afterSubmit.Contains("invalid_grant", StringComparison.OrdinalIgnoreCase))
            {
                _awaitingSignIn = false;
                Emit(new OAuthSessionSnapshot(
                    account.Id,
                    "error",
                    "danger",
                    "Mã xác thực không đúng hoặc đã hết hạn. Đang tạo lại link OAuth mới…",
                    null,
                    false,
                    false));
                Start(account);
                return;
            }

            if (afterSubmit.Contains("? for shortcuts", StringComparison.OrdinalIgnoreCase) ||
                afterSubmit.Contains("Auto mode", StringComparison.OrdinalIgnoreCase) ||
                afterSubmit.Contains("Signed in", StringComparison.OrdinalIgnoreCase) ||
                afterSubmit.Contains("Authentication successful", StringComparison.OrdinalIgnoreCase))
            {
                _awaitingSignIn = false;
                KillActiveProcess();
                Emit(new OAuthSessionSnapshot(
                    account.Id,
                    "succeeded",
                    "success",
                    $"Đăng nhập thành công cho {account.Id}.",
                    _currentOAuthUrl,
                    false,
                    true));
            }
        }
    }

    private async Task VerifyLoginByQuotaAsync(AgyManagedAccountRecord account, int gen)
    {
        DateTime deadline = DateTime.UtcNow.AddSeconds(90);
        int attempt = 0;
        await Task.Delay(TimeSpan.FromSeconds(3)).ConfigureAwait(false);

        while (DateTime.UtcNow < deadline && Volatile.Read(ref _generation) == gen && _awaitingSignIn)
        {
            attempt++;
            Emit(new OAuthSessionSnapshot(
                account.Id,
                "verifying",
                "info",
                $"Đã gửi mã. Đang xác minh tài khoản Google (lần {attempt})…",
                _currentOAuthUrl,
                true,
                false));

            QuotaCheckResult result;
            try
            {
                result = await AccountProvisioner.CheckQuotaAsync(account.BinPath).ConfigureAwait(false);
            }
            catch
            {
                result = new QuotaCheckResult(false, false, null, null, string.Empty);
            }

            if (result.Success)
            {
                if (Volatile.Read(ref _generation) != gen || !_awaitingSignIn)
                    return;

                _awaitingSignIn = false;
                KillActiveProcess();
                Emit(new OAuthSessionSnapshot(
                    account.Id,
                    "succeeded",
                    "success",
                    $"Đăng nhập thành công cho {account.Id}.",
                    _currentOAuthUrl,
                    false,
                    true));
                return;
            }

            await Task.Delay(TimeSpan.FromSeconds(4)).ConfigureAwait(false);
        }

        if (Volatile.Read(ref _generation) == gen && _awaitingSignIn)
        {
            _awaitingSignIn = false;
            Emit(new OAuthSessionSnapshot(
                account.Id,
                "error",
                "danger",
                "Chưa xác nhận được sau 90 giây. Mã có thể hết hạn: bấm 'Lấy link mới'.",
                _currentOAuthUrl,
                false,
                false));
        }
    }

    private void KillActiveProcess()
    {
        Process? p = Interlocked.Exchange(ref _proc, null);
        if (p == null)
            return;

        try
        {
            if (!p.HasExited)
                p.Kill(entireProcessTree: true);
        }
        catch
        {
            // Best-effort cleanup.
        }
        finally
        {
            p.Dispose();
        }
    }

    private static string StripAnsi(string input)
    {
        string noOsc = OscRegex.Replace(input, string.Empty);
        return CsiRegex.Replace(noOsc, string.Empty);
    }
}
