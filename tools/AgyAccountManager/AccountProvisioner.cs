using System.ComponentModel;
using System.Diagnostics;
using System.Globalization;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using AgyBridge;

namespace AgyAccountManager;

public sealed record QuotaBucketDetail(
    string Group,
    string Window,
    double RemainingPercent,
    DateTimeOffset? ResetAtUtc);

public sealed record QuotaCheckResult(
    bool Success,
    bool AuthRequired,
    double? Remaining5hPercent,
    double? RemainingWeeklyPercent,
    string SummaryText,
    DateTimeOffset? Reset5hAtUtc = null,
    DateTimeOffset? ResetWeeklyAtUtc = null,
    IReadOnlyList<QuotaBucketDetail>? Buckets = null,
    DateTimeOffset? CheckedAtUtc = null,
    string? DetectedPlanTier = null);

/// <summary>
/// Provisions isolated Windows users, installs AgyBridge shims, launches interactive login, and checks AGY quota.
/// </summary>
public static class AccountProvisioner
{
    public const string SharedBinDir = @"C:\ProgramData\FleetAgy\bin";
    public const string SharedWorkspaceDir = @"C:\ProgramData\FleetAgy\workspace";
    public const string SharedAgyBin = @"C:\ProgramData\FleetAgy\bin\agy.exe";
    public const string SharedBridgeBin = @"C:\ProgramData\FleetAgy\bin\AgyBridge.exe";

    public static string GetPrimaryAgyBinPath() =>
        Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
            "agy",
            "bin",
            "agy.exe");

    public static void CreateWindowsUserElevated(
        AgyManagedAccountRecord account,
        string accountsDir,
        RegistryStore store)
    {
        string password = GenerateRandomPassword(24);
        string secretPath = Path.Combine(accountsDir, "secrets", $"{account.Id}.dpapi");
        // The secret is committed only after the elevated script has set this password on the
        // Windows user. Writing it earlier left a mismatched secret whenever UAC was cancelled or
        // the script failed, and every later logon then failed with error 1326.
        string pendingSecretPath = secretPath + ".pending";
        DpapiSecret.ProtectToFile(pendingSecretPath, password, account.Id);

        string tempScript = Path.Combine(
            Path.GetTempPath(),
            $"fleet-agy-user-{account.Id}-{Guid.NewGuid():N}.ps1");
        string errorLog = Path.ChangeExtension(tempScript, ".err.txt");

        try
        {
            string scriptContent = BuildProvisionUserScript(account.Id, account.WindowsUser, password, errorLog);
            File.WriteAllText(tempScript, scriptContent, new UTF8Encoding(encoderShouldEmitUTF8Identifier: false));

            var psi = new ProcessStartInfo
            {
                FileName = "powershell.exe",
                Arguments = $"-NoProfile -ExecutionPolicy Bypass -File \"{tempScript}\"",
                UseShellExecute = true,
                Verb = "runas",
                WindowStyle = ProcessWindowStyle.Hidden,
            };

            using var proc = Process.Start(psi)
                ?? throw new InvalidOperationException("Không thể khởi chạy PowerShell với quyền quản trị.");

            proc.WaitForExit();
            // Exit 3 means the password was already applied but a later step (registry/ACL) failed:
            // keep the new secret so it still matches the Windows user.
            if (proc.ExitCode == 3)
                File.Move(pendingSecretPath, secretPath, overwrite: true);
            if (proc.ExitCode != 0)
            {
                string reason = string.Empty;
                try
                {
                    if (File.Exists(errorLog))
                        reason = File.ReadAllText(errorLog).Trim();
                }
                catch
                {
                    // The log is diagnostic only.
                }
                string stage = proc.ExitCode == 3
                    ? " Mật khẩu đã được đặt, nhưng bước cấp quyền thư mục bị lỗi."
                    : string.Empty;
                throw new InvalidOperationException(
                    $"Tạo tài khoản Windows thất bại (mã lỗi {proc.ExitCode}).{stage}" +
                    (reason.Length > 0 ? $"\n\nChi tiết: {reason}" : string.Empty));
            }

            File.Move(pendingSecretPath, secretPath, overwrite: true);
            account.UserCreated = true;
            store.UpdateAccount(account);
        }
        catch (Win32Exception ex) when (ex.NativeErrorCode == 1223)
        {
            throw new OperationCanceledException("Đã hủy hộp thoại cấp quyền quản trị (UAC).", ex);
        }
        finally
        {
            try
            {
                if (File.Exists(tempScript))
                    File.Delete(tempScript);
            }
            catch
            {
                // Best-effort cleanup of temporary script.
            }
            try
            {
                if (File.Exists(pendingSecretPath))
                    File.Delete(pendingSecretPath);
                if (File.Exists(errorLog))
                    File.Delete(errorLog);
            }
            catch
            {
                // Best-effort cleanup of temporary files.
            }
        }
    }

    public static void InstallAgyShim(
        AgyManagedAccountRecord account,
        string accountsDir,
        RegistryStore store)
    {
        string sourceAgy = GetPrimaryAgyBinPath();
        if (!File.Exists(sourceAgy))
            throw new FileNotFoundException($"Không tìm thấy AGY chính tại: {sourceAgy}", sourceAgy);

        if (!Directory.Exists(SharedBinDir))
            throw new DirectoryNotFoundException($"Thư mục {SharedBinDir} chưa tồn tại. Hãy chạy bước '1. Tạo User' trước.");

        CopyFileIfDistinct(sourceAgy, SharedAgyBin);

        string sourceBinDir = Path.GetDirectoryName(sourceAgy)!;
        foreach (string dll in Directory.GetFiles(sourceBinDir, "*.dll"))
        {
            string destDll = Path.Combine(SharedBinDir, Path.GetFileName(dll));
            CopyFileIfDistinct(dll, destDll);
        }

        string? sourceBridge = LocateAgyBridgeBinary(accountsDir);
        if (sourceBridge == null)
            throw new FileNotFoundException("Không tìm thấy AgyBridge.exe đi kèm cạnh AgyAccountManager.exe.");

        CopyFileIfDistinct(sourceBridge, SharedBridgeBin);

        string? shimDir = Path.GetDirectoryName(account.BinPath);
        if (!string.IsNullOrEmpty(shimDir))
            Directory.CreateDirectory(shimDir);

        CopyFileIfDistinct(sourceBridge, account.BinPath);

        // Save registry first so AgyBridge finds agyInstalled=true during the verification launch.
        account.TargetAgyBin = SharedAgyBin;
        account.AgyInstalled = true;
        store.UpdateAccount(account);
        try
        {
            VerifyShimWithVersionCheck(account.BinPath);
        }
        catch
        {
            account.AgyInstalled = false;
            store.UpdateAccount(account);
            throw;
        }
    }

    public static void LaunchInteractiveLogin(AgyManagedAccountRecord account)
    {
        if (!File.Exists(account.BinPath))
            throw new FileNotFoundException($"Chưa cài shim tại {account.BinPath}. Hãy bấm '2. Cài AGY' trước.", account.BinPath);

        string cmdArgs =
            $"/k title Dang nhap AGY ({account.Id}) && " +
            "echo Hay copy link OAuth ben duoi va dan vao trinh duyet An danh (InPrivate/Incognito), sau do dan ma xac thuc vao day: && " +
            $"\"{account.BinPath}\" --ssh-login";

        Process.Start(new ProcessStartInfo
        {
            FileName = "cmd.exe",
            Arguments = cmdArgs,
            UseShellExecute = true,
        });
    }

    public static void OpenInPrivateBrowser(string? targetUrl = null)
    {
        string safeUrl = !string.IsNullOrWhiteSpace(targetUrl) &&
                         targetUrl.TrimStart().StartsWith("https://", StringComparison.OrdinalIgnoreCase)
            ? targetUrl.Trim().Replace("\"", "%22")
            : "https://accounts.google.com";

        try
        {
            Process.Start(new ProcessStartInfo
            {
                FileName = "msedge.exe",
                Arguments = $"--inprivate \"{safeUrl}\"",
                UseShellExecute = true,
            });
            return;
        }
        catch
        {
            // Fallback to Chrome Incognito if Edge is unavailable.
        }

        Process.Start(new ProcessStartInfo
        {
            FileName = "chrome.exe",
            Arguments = $"--incognito \"{safeUrl}\"",
            UseShellExecute = true,
        });
    }

    public static void SyncInstalledShimsBestEffort(RegistryStore store, string accountsDir)
    {
        string? sourceBridge = LocateAgyBridgeBinary(accountsDir);
        if (sourceBridge == null || !File.Exists(sourceBridge))
            return;

        if (Directory.Exists(SharedBinDir))
            CopyFileIfStaleBestEffort(sourceBridge, SharedBridgeBin);

        AgyAccountsRegistryFile registry = store.Load();
        foreach (AgyManagedAccountRecord account in registry.Accounts)
        {
            if (account.AgyInstalled && !string.IsNullOrWhiteSpace(account.BinPath))
                CopyFileIfStaleBestEffort(sourceBridge, account.BinPath);
        }
    }

    private static void CopyFileIfStaleBestEffort(string src, string dst)
    {
        try
        {
            string fullSrc = Path.GetFullPath(src);
            string fullDst = Path.GetFullPath(dst);
            if (string.Equals(fullSrc, fullDst, StringComparison.OrdinalIgnoreCase))
                return;

            if (File.Exists(fullDst))
            {
                var srcInfo = new FileInfo(fullSrc);
                var dstInfo = new FileInfo(fullDst);
                if (srcInfo.Length == dstInfo.Length && srcInfo.LastWriteTimeUtc == dstInfo.LastWriteTimeUtc)
                    return;
            }

            CopyFileIfDistinct(fullSrc, fullDst);
        }
        catch
        {
            // Ignore shims currently locked by an active AGY process.
        }
    }

    public static async Task<QuotaCheckResult> CheckQuotaAsync(string binPath, CancellationToken ct = default)
    {
        if (string.IsNullOrWhiteSpace(binPath) || !File.Exists(binPath))
        {
            return new QuotaCheckResult(
                Success: false,
                AuthRequired: false,
                Remaining5hPercent: null,
                RemainingWeeklyPercent: null,
                SummaryText: "Chưa cài đặt AGY");
        }

        var psi = new ProcessStartInfo
        {
            FileName = binPath,
            Arguments = "-p /usage --output-format json --print-timeout 5s",
            UseShellExecute = false,
            CreateNoWindow = true,
            RedirectStandardInput = true,
            RedirectStandardOutput = true,
            RedirectStandardError = true,
            StandardOutputEncoding = Encoding.UTF8,
            StandardErrorEncoding = Encoding.UTF8,
        };

        using var proc = Process.Start(psi);
        if (proc == null)
            return new QuotaCheckResult(false, false, null, null, "Không chạy được lệnh kiểm tra");

        try { proc.StandardInput.Close(); } catch { }

        int authDetected = 0;
        var stdoutSb = new StringBuilder();
        var stderrSb = new StringBuilder();

        using var timeoutCts = CancellationTokenSource.CreateLinkedTokenSource(ct);
        timeoutCts.CancelAfter(TimeSpan.FromSeconds(20));

        async Task ReadStreamAsync(StreamReader reader, StringBuilder sb)
        {
            while (true)
            {
                string? line = await reader.ReadLineAsync(timeoutCts.Token).ConfigureAwait(false);
                if (line == null)
                    break;
                sb.AppendLine(line);
                if (IsAuthRequiredText(line) && Interlocked.Exchange(ref authDetected, 1) == 0)
                {
                    try { proc.Kill(entireProcessTree: true); } catch { }
                }
            }
        }

        Task stdoutTask = ReadStreamAsync(proc.StandardOutput, stdoutSb);
        Task stderrTask = ReadStreamAsync(proc.StandardError, stderrSb);

        try
        {
            await proc.WaitForExitAsync(timeoutCts.Token).ConfigureAwait(false);
            await Task.WhenAll(stdoutTask, stderrTask).ConfigureAwait(false);
        }
        catch (OperationCanceledException)
        {
            try { proc.Kill(entireProcessTree: true); } catch { }
            if (Volatile.Read(ref authDetected) == 1 ||
                IsAuthRequiredText($"{stdoutSb}\n{stderrSb}"))
            {
                return new QuotaCheckResult(false, true, null, null, "Cần đăng nhập");
            }
            return new QuotaCheckResult(false, false, null, null, "Hết thời gian kiểm tra (20s)");
        }

        if (Volatile.Read(ref authDetected) == 1)
            return new QuotaCheckResult(false, true, null, null, "Cần đăng nhập");

        string stdout = stdoutSb.ToString().Trim();
        string stderr = stderrSb.ToString().Trim();

        return ParseQuotaOutput(stdout, stderr, proc.ExitCode);
    }

    public static void OpenFolderWithTool(
        string folder,
        string binPath,
        string accountId,
        string? windowsUser,
        bool startAgy,
        RegistryStore store)
    {
        if (string.IsNullOrWhiteSpace(folder) || !Directory.Exists(folder))
            throw new DirectoryNotFoundException("Thư mục không tồn tại.");

        string fullFolder = Path.GetFullPath(folder);
        if (!AclGrant.IsSafeTargetDirectory(fullFolder))
            throw new InvalidOperationException("Không cho phép chạy trên thư mục gốc ổ đĩa, thư mục hệ thống hoặc thư mục USERPROFILE gốc.");

        if (!string.IsNullOrWhiteSpace(windowsUser))
            AclGrant.EnsureWorkspaceAccess(fullFolder, windowsUser);

        store.AddRecentDir(fullFolder);

        string binDir = Path.GetDirectoryName(binPath) ?? string.Empty;
        string pathPrefix = !string.IsNullOrEmpty(binDir) ? $"set \"PATH={binDir};%PATH%\" && " : string.Empty;
        string cmdArgs = startAgy
            ? $"/k {pathPrefix}cd /d \"{fullFolder}\" && title AGY ({accountId}) && \"{binPath}\""
            : $"/k {pathPrefix}cd /d \"{fullFolder}\" && title CMD ({accountId}) && echo San sang! Go {accountId} de chay AGY tai thu muc nay.";

        Process.Start(new ProcessStartInfo
        {
            FileName = "cmd.exe",
            Arguments = cmdArgs,
            UseShellExecute = true,
        });
    }

    public static void RemoveAccount(
        AgyManagedAccountRecord account,
        RegistryStore store,
        string accountsDir)
    {
        store.RemoveAccount(account.Id);

        TryDeleteFile(account.BinPath);
        TryDeleteFile(Path.Combine(accountsDir, "secrets", $"{account.Id}.dpapi"));
    }

    internal static QuotaCheckResult ParseQuotaOutput(string stdout, string stderr, int exitCode)
    {
        string allText = string.Concat(stdout ?? string.Empty, "\n", stderr ?? string.Empty);
        if (allText.Contains("AUTH_REQUIRED", StringComparison.OrdinalIgnoreCase))
            return new QuotaCheckResult(false, true, null, null, "Cần đăng nhập (AUTH_REQUIRED)");

        string? jsonSlice = ExtractJsonObject(stdout ?? string.Empty);
        if (jsonSlice == null)
        {
            if (IsAuthRequiredText(allText))
                return new QuotaCheckResult(false, true, null, null, "Cần đăng nhập");

            string msg = exitCode == 0 ? "Không đọc được JSON quota" : $"Lỗi kiểm tra (mã {exitCode})";
            return new QuotaCheckResult(false, false, null, null, msg);
        }

        try
        {
            using JsonDocument doc = JsonDocument.Parse(jsonSlice);
            JsonElement root = doc.RootElement;

            string? status = TryGetString(root, "status");
            if (string.Equals(status, "AUTH_REQUIRED", StringComparison.OrdinalIgnoreCase))
                return new QuotaCheckResult(false, true, null, null, "Cần đăng nhập");

            double? pct5h = null;
            DateTimeOffset? reset5h = null;
            double? pctWeekly = null;
            DateTimeOffset? resetWeekly = null;
            var parsedBuckets = new List<QuotaBucketDetail>();

            string? detectedTier = null;

            if (root.TryGetProperty("command", out JsonElement cmd) &&
                cmd.TryGetProperty("data", out JsonElement data) &&
                data.TryGetProperty("groups", out JsonElement groups) &&
                groups.ValueKind == JsonValueKind.Array)
            {
                detectedTier = DetectPlanTierFromUsageData(root, data, groups);

                foreach (JsonElement g in groups.EnumerateArray())
                {
                    string groupName = TryGetString(g, "name") ?? TryGetString(g, "id") ?? "AGY";

                    if (g.TryGetProperty("buckets", out JsonElement buckets) && buckets.ValueKind == JsonValueKind.Array)
                    {
                        foreach (JsonElement bucket in buckets.EnumerateArray())
                        {
                            string windowName = (TryGetString(bucket, "window")
                                ?? TryGetString(bucket, "name")
                                ?? TryGetString(bucket, "id")
                                ?? TryGetString(g, "name")
                                ?? TryGetString(g, "id")
                                ?? string.Empty).ToLowerInvariant();
                            double? bFrac = TryGetDouble(bucket, "remaining_fraction") ?? TryGetDouble(bucket, "remainingFraction");
                            if (bFrac == null)
                                continue;

                            DateTimeOffset? bReset = TryGetResetTime(bucket);
                            string? normalizedWindow = RecordQuotaBucket(
                                windowName, bFrac.Value, bReset,
                                ref pct5h, ref reset5h, ref pctWeekly, ref resetWeekly);
                            parsedBuckets.Add(new QuotaBucketDetail(
                                groupName,
                                normalizedWindow ?? windowName,
                                Math.Clamp(bFrac.Value * 100.0, 0.0, 100.0),
                                bReset));
                        }
                    }

                    string name = (TryGetString(g, "window") ?? TryGetString(g, "name") ?? TryGetString(g, "id") ?? string.Empty).ToLowerInvariant();
                    double? frac = TryGetDouble(g, "remaining_fraction") ?? TryGetDouble(g, "remainingFraction");
                    if (frac == null)
                        continue;

                    DateTimeOffset? gReset = TryGetResetTime(g);
                    string? flatWindow = RecordQuotaBucket(
                        name, frac.Value, gReset,
                        ref pct5h, ref reset5h, ref pctWeekly, ref resetWeekly);
                    parsedBuckets.Add(new QuotaBucketDetail(
                        groupName,
                        flatWindow ?? name,
                        Math.Clamp(frac.Value * 100.0, 0.0, 100.0),
                        gReset));
                }
            }

            if (pct5h != null || pctWeekly != null)
            {
                DateTimeOffset nowUtc = DateTimeOffset.UtcNow;
                string p5 = FormatSummaryWindow("5h", pct5h, reset5h, nowUtc);
                string pw = FormatSummaryWindow("Tuần", pctWeekly, resetWeekly, nowUtc);
                return new QuotaCheckResult(
                    true,
                    false,
                    pct5h,
                    pctWeekly,
                    $"{p5} | {pw}",
                    reset5h,
                    resetWeekly,
                    parsedBuckets,
                    DetectedPlanTier: detectedTier);
            }

            if (IsAuthRequiredText(allText) || IsAuthRequiredText(TryGetString(root, "error") ?? string.Empty))
                return new QuotaCheckResult(false, true, null, null, "Cần đăng nhập");

            bool ok = string.Equals(status, "ok", StringComparison.OrdinalIgnoreCase)
                || string.Equals(status, "SUCCESS", StringComparison.OrdinalIgnoreCase)
                || exitCode == 0;
            return new QuotaCheckResult(ok, false, null, null, ok ? "Sẵn sàng" : $"Trạng thái: {status ?? exitCode.ToString(CultureInfo.InvariantCulture)}");
        }
        catch
        {
            return IsAuthRequiredText(allText)
                ? new QuotaCheckResult(false, true, null, null, "Cần đăng nhập")
                : new QuotaCheckResult(false, false, null, null, "Dữ liệu quota không hợp lệ");
        }
    }

    internal static string? DetectPlanTierFromUsageData(JsonElement root, JsonElement data, JsonElement groups)
    {
        string? explicitRaw = TryGetString(data, "plan")
            ?? TryGetString(data, "tier")
            ?? TryGetString(data, "plan_name")
            ?? TryGetString(root, "plan")
            ?? TryGetString(root, "tier")
            ?? TryGetString(root, "plan_name");

        if (!string.IsNullOrWhiteSpace(explicitRaw))
        {
            string lower = explicitRaw.Trim().ToLowerInvariant();
            if (lower.Contains("x20", StringComparison.Ordinal) || lower.Contains("20x", StringComparison.Ordinal))
                return "ultra-x20";
            if (lower.Contains("x5", StringComparison.Ordinal) || lower.Contains("5x", StringComparison.Ordinal))
                return "ultra-x5";
            if (lower.Contains("ultra", StringComparison.Ordinal))
                return "ultra";
            if (lower.Contains("pro", StringComparison.Ordinal))
                return "pro";
            if (lower.Contains("plus", StringComparison.Ordinal))
                return "plus";
            if (lower.Contains("free", StringComparison.Ordinal))
                return "free";
        }

        if (groups.ValueKind != JsonValueKind.Array)
            return null;

        bool geminiMentionsArgon = false;
        foreach (JsonElement g in groups.EnumerateArray())
        {
            string groupName = TryGetString(g, "name") ?? TryGetString(g, "id") ?? string.Empty;
            if (groupName.Contains("argon", StringComparison.OrdinalIgnoreCase))
                return "pro";

            if (groupName.Contains("gemini", StringComparison.OrdinalIgnoreCase))
            {
                string desc = TryGetString(g, "description") ?? string.Empty;
                if (desc.Contains("argon", StringComparison.OrdinalIgnoreCase))
                    geminiMentionsArgon = true;
            }
        }

        return geminiMentionsArgon ? "ultra" : null;
    }

    internal static DateTimeOffset? TryParseResetTime(string? raw)
    {
        if (string.IsNullOrWhiteSpace(raw))
            return null;

        if (DateTimeOffset.TryParse(
                raw.Trim(),
                CultureInfo.InvariantCulture,
                DateTimeStyles.AssumeUniversal | DateTimeStyles.AdjustToUniversal,
                out DateTimeOffset dto))
        {
            return dto;
        }

        return null;
    }

    internal static string FormatResetShort(
        double percent,
        DateTimeOffset? resetAtUtc,
        DateTimeOffset nowUtc,
        TimeZoneInfo? localTz = null)
    {
        if (percent >= 99.99)
            return "Đầy";

        if (!resetAtUtc.HasValue)
            return string.Empty;

        TimeSpan delta = resetAtUtc.Value - nowUtc;
        if (delta <= TimeSpan.Zero)
            return "Đã đến giờ hồi";

        TimeZoneInfo tz = localTz ?? TimeZoneInfo.Local;
        string rel = FormatDurationPart(delta);
        string clock = FormatLocalClock(resetAtUtc.Value, nowUtc, tz, withNgayWord: false);
        return $"Hồi {rel} · {clock}";
    }

    internal static string FormatResetTooltip(
        string windowTitle,
        string windowKey,
        double summaryPercent,
        DateTimeOffset? summaryResetUtc,
        IReadOnlyList<QuotaBucketDetail>? buckets,
        DateTimeOffset nowUtc,
        TimeZoneInfo? localTz = null)
    {
        TimeZoneInfo tz = localTz ?? TimeZoneInfo.Local;
        var sb = new StringBuilder();
        sb.AppendLine($"{windowTitle} — còn {summaryPercent:0}%");

        List<QuotaBucketDetail>? matched = buckets?
            .Where(b => string.Equals(b.Window, windowKey, StringComparison.OrdinalIgnoreCase))
            .ToList();

        if (matched != null && matched.Count > 0)
        {
            foreach (QuotaBucketDetail b in matched)
                sb.AppendLine(FormatTooltipLine(b.Group, b.RemainingPercent, b.ResetAtUtc, nowUtc, tz));
        }
        else
        {
            sb.AppendLine(FormatTooltipLine("Tổng hợp", summaryPercent, summaryResetUtc, nowUtc, tz));
        }

        return sb.ToString().TrimEnd();
    }

    private static string FormatSummaryWindow(string label, double? pct, DateTimeOffset? resetUtc, DateTimeOffset nowUtc)
    {
        if (!pct.HasValue)
            return $"{label}: -";

        if (pct.Value >= 99.99 || !resetUtc.HasValue)
            return $"{label}: {pct.Value:0}%";

        TimeSpan delta = resetUtc.Value - nowUtc;
        if (delta <= TimeSpan.Zero)
            return $"{label}: {pct.Value:0}% (đã đến giờ hồi)";

        string rel = FormatDurationPart(delta);
        string clock = FormatLocalClock(resetUtc.Value, nowUtc, TimeZoneInfo.Local, withNgayWord: false);
        return $"{label}: {pct.Value:0}% (hồi {rel} · {clock})";
    }

    private static string FormatTooltipLine(
        string label,
        double pct,
        DateTimeOffset? resetAtUtc,
        DateTimeOffset nowUtc,
        TimeZoneInfo tz)
    {
        if (pct >= 99.99)
            return $"• {label}: 100% — đầy";

        if (!resetAtUtc.HasValue)
            return $"• {label}: {pct:0}%";

        TimeSpan delta = resetAtUtc.Value - nowUtc;
        if (delta <= TimeSpan.Zero)
            return $"• {label}: {pct:0}% — đã đến giờ hồi (bấm Kiểm tra quota để làm mới)";

        string rel = FormatDurationPart(delta);
        string clock = FormatLocalClock(resetAtUtc.Value, nowUtc, tz, withNgayWord: true);
        return $"• {label}: {pct:0}% — hồi lúc {clock} (còn {rel})";
    }

    private static string FormatDurationPart(TimeSpan delta)
    {
        int totalMins = Math.Max(1, (int)Math.Round(delta.TotalMinutes, MidpointRounding.AwayFromZero));
        int days = totalMins / 1440;
        int hours = (totalMins % 1440) / 60;
        int mins = totalMins % 60;

        if (days > 0)
            return hours > 0 ? $"{days}n {hours}g" : $"{days}n";

        if (hours > 0)
            return mins > 0 ? $"{hours}g {mins}p" : $"{hours}g";

        return $"{mins}p";
    }

    private static string FormatLocalClock(DateTimeOffset resetAtUtc, DateTimeOffset nowUtc, TimeZoneInfo tz, bool withNgayWord)
    {
        DateTimeOffset resetLocal = TimeZoneInfo.ConvertTime(resetAtUtc, tz);
        DateTimeOffset nowLocal = TimeZoneInfo.ConvertTime(nowUtc, tz);
        string hm = resetLocal.ToString("HH:mm", CultureInfo.InvariantCulture);
        if (resetLocal.Date == nowLocal.Date)
            return hm;

        string dm = resetLocal.ToString("dd/MM", CultureInfo.InvariantCulture);
        return withNgayWord ? $"{hm} ngày {dm}" : $"{dm} {hm}";
    }

    private static DateTimeOffset? TryGetResetTime(JsonElement el) =>
        TryParseResetTime(
            TryGetString(el, "reset_time")
            ?? TryGetString(el, "reset_at")
            ?? TryGetString(el, "resetTime")
            ?? TryGetString(el, "resetAt"));

    private static string? RecordQuotaBucket(
        string windowName,
        double fraction,
        DateTimeOffset? resetAtUtc,
        ref double? pct5h,
        ref DateTimeOffset? reset5h,
        ref double? pctWeekly,
        ref DateTimeOffset? resetWeekly)
    {
        double pct = Math.Clamp(fraction * 100.0, 0.0, 100.0);
        if (windowName.Contains("5h") ||
            windowName.Contains("five hour") ||
            windowName.Contains("five_hour") ||
            windowName.Contains("5-hour") ||
            windowName.Contains("session") ||
            windowName.Contains("short"))
        {
            UpdateWindowBest(pct, resetAtUtc, ref pct5h, ref reset5h);
            return "5h";
        }

        if (windowName.Contains("week") || windowName.Contains("7d"))
        {
            UpdateWindowBest(pct, resetAtUtc, ref pctWeekly, ref resetWeekly);
            return "weekly";
        }

        return null;
    }

    private static void UpdateWindowBest(
        double pct,
        DateTimeOffset? resetAtUtc,
        ref double? currentPct,
        ref DateTimeOffset? currentReset)
    {
        if (!currentPct.HasValue || pct < currentPct.Value - 1e-6)
        {
            currentPct = pct;
            currentReset = resetAtUtc;
            return;
        }

        if (Math.Abs(pct - currentPct.Value) <= 1e-6 && resetAtUtc.HasValue)
        {
            if (!currentReset.HasValue || resetAtUtc.Value < currentReset.Value)
                currentReset = resetAtUtc;
        }
    }

    private static bool IsAuthRequiredText(string text)
    {
        if (string.IsNullOrWhiteSpace(text))
            return false;

        return text.Contains("AUTH_REQUIRED", StringComparison.OrdinalIgnoreCase)
            || text.Contains("authentication required", StringComparison.OrdinalIgnoreCase)
            || text.Contains("waiting for authentication", StringComparison.OrdinalIgnoreCase)
            || text.Contains("not logged in", StringComparison.OrdinalIgnoreCase)
            || text.Contains("please log in", StringComparison.OrdinalIgnoreCase)
            || text.Contains("login required", StringComparison.OrdinalIgnoreCase);
    }

    private static string? ExtractJsonObject(string text)
    {
        if (string.IsNullOrWhiteSpace(text))
            return null;

        int start = text.IndexOf('{');
        int end = text.LastIndexOf('}');
        if (start < 0 || end <= start)
            return null;

        return text.Substring(start, end - start + 1);
    }

    private static string? TryGetString(JsonElement el, string prop)
    {
        if (el.ValueKind == JsonValueKind.Object &&
            el.TryGetProperty(prop, out JsonElement val) &&
            val.ValueKind == JsonValueKind.String)
        {
            return val.GetString();
        }
        return null;
    }

    private static double? TryGetDouble(JsonElement el, string prop)
    {
        if (el.ValueKind == JsonValueKind.Object &&
            el.TryGetProperty(prop, out JsonElement val) &&
            val.ValueKind == JsonValueKind.Number &&
            val.TryGetDouble(out double d))
        {
            return d;
        }
        return null;
    }

    private static void VerifyShimWithVersionCheck(string binPath)
    {
        var psi = new ProcessStartInfo
        {
            FileName = binPath,
            Arguments = "--version",
            UseShellExecute = false,
            CreateNoWindow = true,
            RedirectStandardOutput = true,
            RedirectStandardError = true,
            StandardOutputEncoding = Encoding.UTF8,
            StandardErrorEncoding = Encoding.UTF8,
        };

        using var proc = Process.Start(psi)
            ?? throw new InvalidOperationException($"Không chạy thử được {binPath} --version.");

        string stdout = proc.StandardOutput.ReadToEnd();
        string stderr = proc.StandardError.ReadToEnd();
        if (!proc.WaitForExit(20000))
        {
            try { proc.Kill(entireProcessTree: true); } catch { }
            throw new TimeoutException($"Kiểm tra {binPath} --version vượt quá 20 giây.");
        }

        if (proc.ExitCode != 0)
        {
            string details = string.IsNullOrWhiteSpace(stderr) ? stdout : stderr;
            throw new InvalidOperationException($"Kiểm tra đăng nhập Windows user thất bại (mã {proc.ExitCode}): {details.Trim()}");
        }
    }

    private static string? LocateAgyBridgeBinary(string accountsDir)
    {
        string besideExe = Path.Combine(AppContext.BaseDirectory, "AgyBridge.exe");
        if (File.Exists(besideExe))
            return besideExe;

        string inAccountsBin = Path.Combine(accountsDir, "bin", "AgyBridge.exe");
        if (File.Exists(inAccountsBin))
            return inAccountsBin;

        return null;
    }

    private static void CopyFileIfDistinct(string src, string dst)
    {
        string fullSrc = Path.GetFullPath(src);
        string fullDst = Path.GetFullPath(dst);
        if (string.Equals(fullSrc, fullDst, StringComparison.OrdinalIgnoreCase))
            return;

        string? dir = Path.GetDirectoryName(fullDst);
        if (!string.IsNullOrEmpty(dir))
            Directory.CreateDirectory(dir);

        File.Copy(fullSrc, fullDst, overwrite: true);
    }

    private static void TryDeleteFile(string? path)
    {
        if (string.IsNullOrWhiteSpace(path))
            return;
        try
        {
            if (File.Exists(path))
                File.Delete(path);
        }
        catch
        {
            // Ignore locked or already deleted files.
        }
    }

    private static string GenerateRandomPassword(int length)
    {
        const string upper = "ABCDEFGHJKLMNPQRSTUVWXYZ";
        const string lower = "abcdefghijkmnopqrstuvwxyz";
        const string digits = "23456789";
        const string symbols = "@#%+=-_!";
        const string all = upper + lower + digits + symbols;

        char[] chars = new char[length];
        chars[0] = upper[RandomNumberGenerator.GetInt32(upper.Length)];
        chars[1] = lower[RandomNumberGenerator.GetInt32(lower.Length)];
        chars[2] = digits[RandomNumberGenerator.GetInt32(digits.Length)];
        chars[3] = symbols[RandomNumberGenerator.GetInt32(symbols.Length)];

        for (int i = 4; i < length; i++)
            chars[i] = all[RandomNumberGenerator.GetInt32(all.Length)];

        for (int i = length - 1; i > 0; i--)
        {
            int j = RandomNumberGenerator.GetInt32(i + 1);
            (chars[i], chars[j]) = (chars[j], chars[i]);
        }

        return new string(chars);
    }

    internal static string BuildProvisionUserScript(string accountId, string windowsUser, string password, string logPath)
    {
        string escapedUser = EscapePsSingleQuoted(windowsUser);
        string escapedId = EscapePsSingleQuoted(accountId);
        string escapedPwd = EscapePsSingleQuoted(password);
        string escapedCurrentUser = EscapePsSingleQuoted(Environment.UserName);

        string escapedLog = EscapePsSingleQuoted(logPath);

        // Only exception messages go to the log: PositionMessage would echo the script line that
        // holds the plaintext password.
        return $@"$ErrorActionPreference = 'Stop'
$stage = 1
trap {{
  try {{ $_.Exception.Message | Set-Content -LiteralPath '{escapedLog}' -Encoding UTF8 }} catch {{ }}
  if ($stage -ge 2) {{ exit 3 }} else {{ exit 1 }}
}}
$user = '{escapedUser}'
$acctId = '{escapedId}'
$currentUser = '{escapedCurrentUser}'
$sec = ConvertTo-SecureString '{escapedPwd}' -AsPlainText -Force
$existing = Get-LocalUser -Name $user -ErrorAction SilentlyContinue
if ($null -eq $existing) {{
  New-LocalUser -Name $user -Password $sec -FullName ""Fleet AGY ($acctId)"" -Description ""Agent Fleet AGY secondary account"" -PasswordNeverExpires -AccountNeverExpires | Out-Null
}} else {{
  # -AccountNeverExpires is a switch; passing $true to it is a positional-argument error.
  Set-LocalUser -Name $user -Password $sec -PasswordNeverExpires $true -AccountNeverExpires
}}
Enable-LocalUser -Name $user
$stage = 2

$regPath = 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon\SpecialAccounts\UserList'
if (!(Test-Path -LiteralPath $regPath)) {{
  New-Item -Path $regPath -Force | Out-Null
}}
New-ItemProperty -Path $regPath -Name $user -Value 0 -PropertyType DWord -Force | Out-Null

$binDir = 'C:\ProgramData\FleetAgy\bin'
$wsDir = 'C:\ProgramData\FleetAgy\workspace'
$acctWs = Join-Path $wsDir $acctId
New-Item -ItemType Directory -Path $binDir -Force | Out-Null
New-Item -ItemType Directory -Path $wsDir -Force | Out-Null
New-Item -ItemType Directory -Path $acctWs -Force | Out-Null

& icacls.exe $binDir /grant ""${{currentUser}}:(OI)(CI)F"" /grant ""*S-1-5-32-545:(OI)(CI)RX"" /grant ""${{user}}:(OI)(CI)RX"" /Q
if ($LASTEXITCODE -ne 0) {{ throw ""icacls binDir failed ($LASTEXITCODE)"" }}

& icacls.exe $wsDir /grant ""${{currentUser}}:(OI)(CI)F"" /grant ""*S-1-5-32-545:(OI)(CI)RX"" /Q
if ($LASTEXITCODE -ne 0) {{ throw ""icacls wsDir failed ($LASTEXITCODE)"" }}

& icacls.exe $acctWs /grant ""${{currentUser}}:(OI)(CI)F"" /grant ""${{user}}:(OI)(CI)M"" /Q
if ($LASTEXITCODE -ne 0) {{ throw ""icacls acctWs failed ($LASTEXITCODE)"" }}
";
    }

    private static string EscapePsSingleQuoted(string value) => value.Replace("'", "''");
}
