using System.Diagnostics;
using System.Drawing;
using System.IO.Pipes;
using System.Runtime.InteropServices;
using System.Text;
using AgyBridge;

namespace AgyAccountManager;

internal static class Program
{
    private const int ATTACH_PARENT_PROCESS = -1;
    private const string SingleInstanceMutexName = @"Local\AntiCliTool_SingleInstance_v1";
    private const string ActivationPipeName = "AntiCliTool_ActivatePipe_v1";

    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool AttachConsole(int dwProcessId);

    [STAThread]
    private static int Main(string[] args)
    {
        if (args.Length > 0 && args[0] == "--self-test")
        {
            if (!Console.IsOutputRedirected)
                AttachConsole(ATTACH_PARENT_PROCESS);

            string testRoot = args.Length > 1 && !string.IsNullOrWhiteSpace(args[1])
                ? Path.GetFullPath(args[1])
                : Path.Combine(Path.GetTempPath(), $"agy-mgr-self-test-{Guid.NewGuid():N}");

            return RunSelfTest(testRoot);
        }

        if (args.Length > 1 && args[0] is "--render-preview" or "--render-guide" or "--render-login")
            return RenderPreview(args);

        string? initialLoginAccountId = null;
        for (int i = 0; i < args.Length - 1; i++)
        {
            if (args[i] == "--open-login")
            {
                initialLoginAccountId = args[i + 1].Trim().ToLowerInvariant();
                break;
            }
        }

        using var instanceMutex = new Mutex(initiallyOwned: true, SingleInstanceMutexName, out bool createdNew);
        if (!createdNew && TrySignalExistingInstance(initialLoginAccountId))
            return 0;

        ApplicationConfiguration.Initialize();
        var mainForm = new MainForm(initialLoginAccountId);
        if (createdNew)
        {
            using var pipeCts = new CancellationTokenSource();
            mainForm.FormClosed += (_, _) => pipeCts.Cancel();
            Task listenerTask = RunActivationPipeListenerAsync(mainForm, pipeCts.Token);
            try
            {
                Application.Run(mainForm);
            }
            finally
            {
                pipeCts.Cancel();
                mainForm.Dispose();
                try
                {
                    listenerTask.Wait(TimeSpan.FromMilliseconds(500));
                }
                catch
                {
                    // Ignore cancellation or shutdown race.
                }
            }
        }
        else
        {
            using (mainForm)
            {
                Application.Run(mainForm);
            }
        }

        GC.KeepAlive(instanceMutex);
        return 0;
    }

    internal static string FormatActivationMessage(string? loginAccountId) =>
        string.IsNullOrWhiteSpace(loginAccountId)
            ? "ACTIVATE"
            : $"OPEN_LOGIN:{loginAccountId.Trim().ToLowerInvariant()}";

    internal static bool TryParseActivationMessage(string? raw, out string? loginAccountId)
    {
        string trimmed = (raw ?? string.Empty).Trim();
        if (trimmed.Length == 0)
        {
            loginAccountId = null;
            return false;
        }

        if (string.Equals(trimmed, "ACTIVATE", StringComparison.Ordinal))
        {
            loginAccountId = null;
            return true;
        }

        const string prefix = "OPEN_LOGIN:";
        if (trimmed.StartsWith(prefix, StringComparison.Ordinal))
        {
            string id = trimmed.Substring(prefix.Length).Trim().ToLowerInvariant();
            if (id.Length == 0)
            {
                loginAccountId = null;
                return false;
            }
            loginAccountId = id;
            return true;
        }

        loginAccountId = null;
        return false;
    }

    private static bool TrySignalExistingInstance(string? loginAccountId)
    {
        try
        {
            using var client = new NamedPipeClientStream(".", ActivationPipeName, PipeDirection.Out);
            client.Connect(1500);
            using var writer = new StreamWriter(client, new UTF8Encoding(false), leaveOpen: true);
            writer.WriteLine(FormatActivationMessage(loginAccountId));
            writer.Flush();
            return true;
        }
        catch (TimeoutException)
        {
            return false;
        }
        catch (IOException)
        {
            return false;
        }
    }

    private static async Task RunActivationPipeListenerAsync(MainForm mainForm, CancellationToken ct)
    {
        while (!ct.IsCancellationRequested)
        {
            try
            {
                using var server = new NamedPipeServerStream(
                    ActivationPipeName,
                    PipeDirection.In,
                    NamedPipeServerStream.MaxAllowedServerInstances,
                    PipeTransmissionMode.Byte,
                    PipeOptions.Asynchronous);

                await server.WaitForConnectionAsync(ct).ConfigureAwait(false);
                using var reader = new StreamReader(server, new UTF8Encoding(false), detectEncodingFromByteOrderMarks: true, leaveOpen: true);
                string? line = await reader.ReadLineAsync(ct).ConfigureAwait(false);
                if (TryParseActivationMessage(line, out string? loginAccountId) &&
                    !mainForm.IsDisposed &&
                    mainForm.IsHandleCreated)
                {
                    try
                    {
                        mainForm.BeginInvoke(() =>
                        {
                            if (!mainForm.IsDisposed)
                                mainForm.BringToFrontAndActivate(loginAccountId);
                        });
                    }
                    catch
                    {
                        // Ignore race if form is closing/disposing.
                    }
                }
            }
            catch (OperationCanceledException)
            {
                break;
            }
            catch
            {
                if (ct.IsCancellationRequested)
                    break;
                try
                {
                    await Task.Delay(150, ct).ConfigureAwait(false);
                }
                catch (OperationCanceledException)
                {
                    break;
                }
            }
        }
    }

    /// <summary>Renders the WebView2 UI with preview seed data to a PNG without calling live accounts or modifying disk.</summary>
    private static int RenderPreview(string[] args)
    {
        string pngPath = Path.GetFullPath(args[1]);
        int width = 1360;
        int height = 860;
        string? theme = null;
        string? viewMode = null;
        string? modal = args[0] == "--render-guide"
            ? "guide"
            : args[0] == "--render-login"
                ? "oauth"
                : null;

        int i = 2;
        if (i < args.Length && int.TryParse(args[i], out int parsedW))
        {
            width = parsedW;
            i++;
        }
        if (i < args.Length && int.TryParse(args[i], out int parsedH))
        {
            height = parsedH;
            i++;
        }
        for (; i < args.Length - 1; i++)
        {
            switch (args[i])
            {
                case "--theme":
                    theme = args[++i];
                    break;
                case "--view":
                    viewMode = args[++i];
                    break;
                case "--modal":
                    modal = args[++i];
                    break;
            }
        }

        string previewRoot = Path.Combine(Path.GetTempPath(), $"agy-mgr-preview-{Guid.NewGuid():N}");
        Directory.CreateDirectory(previewRoot);
        try
        {
            ApplicationConfiguration.Initialize();
            var tcs = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
            var opts = new PreviewOptions(pngPath, theme, viewMode, modal, width, height);
            using var form = new MainForm(
                initialLoginAccountId: null,
                accountsDirOverride: previewRoot,
                webViewUserDataOverride: Path.Combine(previewRoot, "wv2"),
                previewOptions: opts,
                selfTestMode: false,
                automationTcs: tcs);

            Application.Run(form);
            tcs.Task.GetAwaiter().GetResult();
            return 0;
        }
        finally
        {
            TryDeleteDir(previewRoot);
        }
    }

    private static int RunSelfTest(string testRoot)
    {
        Directory.CreateDirectory(testRoot);

        try
        {
            // 1. RegistryStore: add agy2 & agy3 and verify UTF-8 without BOM + JSON reload
            var store = new RegistryStore(testRoot);
            AgyManagedAccountRecord agy2 = store.AddNextAccount("Tài khoản thử 2");
            AgyManagedAccountRecord agy3 = store.AddNextAccount();

            if (agy2.Id != "agy2" || agy2.WindowsUser != "fleet_agy_2")
                throw new InvalidOperationException($"Unexpected agy2 record: {agy2.Id}/{agy2.WindowsUser}");
            if (agy3.Id != "agy3" || agy3.WindowsUser != "fleet_agy_3")
                throw new InvalidOperationException($"Unexpected agy3 record: {agy3.Id}/{agy3.WindowsUser}");

            byte[] rawBytes = File.ReadAllBytes(store.RegistryFilePath);
            if (rawBytes.Length >= 3 && rawBytes[0] == 0xEF && rawBytes[1] == 0xBB && rawBytes[2] == 0xBF)
                throw new InvalidOperationException("accounts.json must be written as UTF-8 without BOM.");

            AgyAccountsRegistryFile reloaded = store.Load();
            if (reloaded.Accounts.Count != 2 || reloaded.Accounts[0].Label != "Tài khoản thử 2")
                throw new InvalidOperationException("RegistryStore reload verification failed.");

            store.SetPlanTier("agy", "ultra-x20");
            store.SetPlanTier("agy2", "plus");
            store.SetPlanTier("agy3", "ultra x5");
            AgyAccountsRegistryFile tierReloaded = store.Load();
            if (tierReloaded.PrimaryPlanTier != "ultra-x20" ||
                tierReloaded.Accounts[0].PlanTier != "plus" ||
                tierReloaded.Accounts[1].PlanTier != "ultra-x5")
            {
                throw new InvalidOperationException($"RegistryStore SetPlanTier verification failed: p={tierReloaded.PrimaryPlanTier}, a2={tierReloaded.Accounts[0].PlanTier}, a3={tierReloaded.Accounts[1].PlanTier}");
            }
            store.SetPlanTier("agy2", "");
            if (store.Load().Accounts[0].PlanTier != null)
                throw new InvalidOperationException("RegistryStore clearing PlanTier failed.");

            // 2. DpapiSecret: protect and unprotect roundtrip
            string secretPath = Path.Combine(testRoot, "secrets", "agy2.dpapi");
            const string sampleSecret = "TestSecret_Value_#9482_Agy!";
            DpapiSecret.ProtectToFile(secretPath, sampleSecret, "agy2");
            string roundtrip = DpapiSecret.UnprotectFromFile(secretPath, "agy2");
            if (!string.Equals(roundtrip, sampleSecret, StringComparison.Ordinal))
                throw new InvalidOperationException("DpapiSecret roundtrip mismatch.");

            // 3. AclGrant.IsSafeTargetDirectory: unsafe roots rejected, project subdirs accepted
            string userProfile = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
            string[] unsafePaths =
            {
                "",
                @"C:\",
                Environment.GetFolderPath(Environment.SpecialFolder.Windows),
                Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.Windows), "System32"),
                Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles),
                Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData), "agent-fleet"),
                userProfile,
            };
            foreach (string unsafePath in unsafePaths)
            {
                if (AclGrant.IsSafeTargetDirectory(unsafePath))
                    throw new InvalidOperationException($"Expected unsafe directory to be rejected: {unsafePath}");
            }

            string safeProject = Path.Combine(testRoot, "workspace-project");
            string safeUnderProfile = Path.Combine(userProfile, "projects", "demo-app");
            if (!AclGrant.IsSafeTargetDirectory(safeProject) || !AclGrant.IsSafeTargetDirectory(safeUnderProfile))
                throw new InvalidOperationException("Expected safe project directory to be accepted.");

            // 4. AccountProvisioner.ParseQuotaOutput: nested groups[].buckets[], reset_time/reset_at, formatters + AUTH_REQUIRED detection
            const string nestedQuotaJson = """
                {"status":"ok","command":{"data":{"groups":[{"name":"Gemini","buckets":[{"window":"5h","remaining_fraction":0.95},{"window":"weekly","remaining_fraction":0.87}]},{"name":"Claude","buckets":[{"window":"5h","remaining_fraction":0.72},{"window":"weekly","remaining_fraction":0.64}]}]}}}
                """;
            QuotaCheckResult parsedNested = AccountProvisioner.ParseQuotaOutput(nestedQuotaJson, "", 0);
            if (!parsedNested.Success || parsedNested.AuthRequired ||
                parsedNested.Remaining5hPercent is null || Math.Abs(parsedNested.Remaining5hPercent.Value - 72.0) > 0.01 ||
                parsedNested.RemainingWeeklyPercent is null || Math.Abs(parsedNested.RemainingWeeklyPercent.Value - 64.0) > 0.01)
            {
                throw new InvalidOperationException($"ParseQuotaOutput nested test failed: {parsedNested.SummaryText}");
            }

            const string resetQuotaJson = """
                {"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"window":"weekly","remaining_fraction":0.7104,"reset_time":"2026-11-28T14:00:00Z"},{"window":"5h","remaining_fraction":0.9655,"reset_time":"2026-11-23T05:46:00Z"}]},{"name":"Claude and GPT models","buckets":[{"window":"weekly","remaining_fraction":1,"reset_time":"2026-11-30T00:59:26Z"},{"window":"5h","remaining_fraction":1,"reset_time":"2026-11-23T05:59:26Z"}]}]}}}
                """;
            QuotaCheckResult parsedReset = AccountProvisioner.ParseQuotaOutput(resetQuotaJson, "", 0);
            DateTimeOffset expected5h = DateTimeOffset.Parse("2026-11-23T05:46:00Z");
            DateTimeOffset expectedWeek = DateTimeOffset.Parse("2026-11-28T14:00:00Z");
            if (!parsedReset.Success || parsedReset.Buckets == null || parsedReset.Buckets.Count != 4 ||
                parsedReset.Reset5hAtUtc != expected5h || parsedReset.ResetWeeklyAtUtc != expectedWeek)
            {
                throw new InvalidOperationException($"ParseQuotaOutput reset_time test failed: count={parsedReset.Buckets?.Count}, r5={parsedReset.Reset5hAtUtc}, rw={parsedReset.ResetWeeklyAtUtc}");
            }

            const string proArgonQuotaJson = """
                {"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-weekly","window":"weekly","remaining_fraction":0.9993,"reset_time":"2026-11-29T08:27:03Z"},{"id":"gemini-5h","window":"5h","remaining_fraction":1,"reset_time":"2026-11-23T06:59:00Z"}]},{"name":"Claude and GPT models","buckets":[{"id":"3p-weekly","window":"weekly","remaining_fraction":1,"reset_time":"2026-11-30T01:59:00Z"},{"id":"3p-5h","window":"5h","remaining_fraction":1,"reset_time":"2026-11-23T06:59:00Z"}]},{"name":"Gemini 4 Argon","buckets":[{"id":"gemini-argon-wtu-weekly","name":"Gemini 4 Argon Weekly Limit","window":"weekly","remaining_fraction":0.62,"reset_time":"2026-11-27T12:00:00Z"}]}]}}}
                """;
            QuotaCheckResult parsedPro = AccountProvisioner.ParseQuotaOutput(proArgonQuotaJson, "", 0);
            if (!parsedPro.Success || parsedPro.Buckets == null || parsedPro.Buckets.Count != 5 ||
                parsedPro.DetectedPlanTier != "pro" ||
                !parsedPro.Buckets.Any(b => b.Group == "Gemini 4 Argon" && b.Window == "weekly" && Math.Abs(b.RemainingPercent - 62.0) < 0.01) ||
                parsedPro.RemainingWeeklyPercent is null || Math.Abs(parsedPro.RemainingWeeklyPercent.Value - 62.0) > 0.01)
            {
                throw new InvalidOperationException($"ParseQuotaOutput Pro Gemini 4 Argon test failed: count={parsedPro.Buckets?.Count}, weekly={parsedPro.RemainingWeeklyPercent}, tier={parsedPro.DetectedPlanTier}");
            }

            const string ultraQuotaJson = """
                {"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","description":"Models within this group: Gemini 4 Neon, Gemini 4 Argon, Gemini 3.8 Flash","buckets":[{"id":"gemini-weekly","window":"weekly","remaining_fraction":0.80,"reset_time":"2026-11-29T08:27:03Z"},{"id":"gemini-5h","window":"5h","remaining_fraction":1,"reset_time":"2026-11-23T06:59:00Z"}]},{"name":"Claude and GPT models","buckets":[{"id":"3p-weekly","window":"weekly","remaining_fraction":1,"reset_time":"2026-11-30T01:59:00Z"},{"id":"3p-5h","window":"5h","remaining_fraction":1,"reset_time":"2026-11-23T06:59:00Z"}]}]}}}
                """;
            QuotaCheckResult parsedUltra = AccountProvisioner.ParseQuotaOutput(ultraQuotaJson, "", 0);
            if (!parsedUltra.Success || parsedUltra.DetectedPlanTier != "ultra")
            {
                throw new InvalidOperationException($"ParseQuotaOutput Ultra detection test failed: tier={parsedUltra.DetectedPlanTier}");
            }

            const string tieQuotaJson = """
                {"status":"SUCCESS","command":{"data":{"groups":[{"name":"Group A","buckets":[{"window":"5h","remaining_fraction":0.5,"reset_at":"2026-11-23T04:30:00Z"}]},{"name":"Group B","buckets":[{"window":"5h","remaining_fraction":0.5,"reset_time":"2026-11-23T03:15:00Z"}]}]}}}
                """;
            QuotaCheckResult parsedTie = AccountProvisioner.ParseQuotaOutput(tieQuotaJson, "", 0);
            if (parsedTie.Reset5hAtUtc != DateTimeOffset.Parse("2026-11-23T03:15:00Z"))
                throw new InvalidOperationException($"ParseQuotaOutput tie-break/reset_at test failed: {parsedTie.Reset5hAtUtc}");

            TimeZoneInfo ictTz = TimeZoneInfo.CreateCustomTimeZone("ICT-Test", TimeSpan.FromHours(7), "ICT", "ICT");
            DateTimeOffset fixedNow = DateTimeOffset.Parse("2026-11-23T01:00:00Z");
            if (AccountProvisioner.FormatResetShort(100.0, expected5h, fixedNow, ictTz) != "Đầy")
                throw new InvalidOperationException("FormatResetShort 100% check failed.");
            if (AccountProvisioner.FormatResetShort(80.0, null, fixedNow, ictTz) != string.Empty)
                throw new InvalidOperationException("FormatResetShort null check failed.");
            if (AccountProvisioner.FormatResetShort(80.0, fixedNow.AddMinutes(-5), fixedNow, ictTz) != "Đã đến giờ hồi")
                throw new InvalidOperationException("FormatResetShort past-due check failed.");

            string underHour = AccountProvisioner.FormatResetShort(20.0, fixedNow.AddMinutes(28), fixedNow, ictTz);
            if (underHour != "Hồi 28p · 08:28")
                throw new InvalidOperationException($"FormatResetShort <1h failed: '{underHour}'");

            string sameDay = AccountProvisioner.FormatResetShort(96.55, expected5h, fixedNow, ictTz);
            if (sameDay != "Hồi 4g 46p · 12:46")
                throw new InvalidOperationException($"FormatResetShort same-day failed: '{sameDay}'");

            string multiDay = AccountProvisioner.FormatResetShort(71.04, expectedWeek, fixedNow, ictTz);
            if (multiDay != "Hồi 5n 13g · 28/11 21:00")
                throw new InvalidOperationException($"FormatResetShort multi-day failed: '{multiDay}'");

            string tip5h = AccountProvisioner.FormatResetTooltip(
                "Hạn mức 5 giờ", "5h", parsedReset.Remaining5hPercent!.Value, parsedReset.Reset5hAtUtc,
                parsedReset.Buckets, fixedNow, ictTz);
            if (!tip5h.Contains("Gemini Models", StringComparison.Ordinal) ||
                !tip5h.Contains("Claude and GPT models", StringComparison.Ordinal) ||
                !tip5h.Contains("12:46", StringComparison.Ordinal))
            {
                throw new InvalidOperationException($"FormatResetTooltip failed: {tip5h}");
            }

            string proTipWeekly = AccountProvisioner.FormatResetTooltip(
                "Hạn mức tuần", "weekly", parsedPro.RemainingWeeklyPercent!.Value, parsedPro.ResetWeeklyAtUtc,
                parsedPro.Buckets, fixedNow, ictTz);
            if (!proTipWeekly.Contains("Gemini 4 Argon", StringComparison.Ordinal))
                throw new InvalidOperationException($"FormatResetTooltip missing Gemini 4 Argon: {proTipWeekly}");

            QuotaCheckResult parsedAuth = AccountProvisioner.ParseQuotaOutput("", "Authentication required. Please log in.", 1);
            if (parsedAuth.Success || !parsedAuth.AuthRequired)
                throw new InvalidOperationException($"ParseQuotaOutput auth test failed: {parsedAuth.SummaryText}");

            QuotaCheckResult parsedRealUnauth = AccountProvisioner.ParseQuotaOutput(
                "{\"conversation_id\":\"\",\"status\":\"ERROR\",\"response\":\"\",\"error\":\"authentication failed or timed out\"}",
                "Authentication required. Please visit the URL to log in:\n  https://example.com\nWaiting for authentication (timeout 60s)...",
                1);
            if (parsedRealUnauth.Success || !parsedRealUnauth.AuthRequired)
                throw new InvalidOperationException($"ParseQuotaOutput real unauth test failed: {parsedRealUnauth.SummaryText}");

            // 5. QuotaCacheStore: save/reload roundtrip (including Pro Gemini 4 Argon + AuthRequired + CheckedAtUtc),
            // UTF-8 without BOM, removal update, and malformed JSON resilience.
            DateTimeOffset checkedTime = DateTimeOffset.UtcNow.AddMinutes(-5);
            var cacheEntries = new Dictionary<string, QuotaCheckResult>(StringComparer.OrdinalIgnoreCase)
            {
                ["agy"] = parsedReset with { CheckedAtUtc = checkedTime },
                ["agy2"] = parsedPro with { CheckedAtUtc = checkedTime.AddMinutes(-10) },
                ["agy6"] = parsedRealUnauth with { CheckedAtUtc = checkedTime.AddHours(-1) },
            };
            QuotaCacheStore.Save(testRoot, cacheEntries);
            string cachePath = QuotaCacheStore.FilePathFor(testRoot);
            if (!File.Exists(cachePath))
                throw new InvalidOperationException("QuotaCacheStore failed to write quota-cache.json.");
            byte[] cacheBytes = File.ReadAllBytes(cachePath);
            if (cacheBytes.Length >= 3 && cacheBytes[0] == 0xEF && cacheBytes[1] == 0xBB && cacheBytes[2] == 0xBF)
                throw new InvalidOperationException("quota-cache.json must be written as UTF-8 without BOM.");

            Dictionary<string, QuotaCheckResult> loadedCache = QuotaCacheStore.Load(testRoot);
            if (loadedCache.Count != 3 ||
                !loadedCache.TryGetValue("agy2", out QuotaCheckResult? cachedPro) ||
                !cachedPro.Success ||
                cachedPro.DetectedPlanTier != "pro" ||
                cachedPro.Buckets == null ||
                cachedPro.Buckets.Count != 5 ||
                !cachedPro.Buckets.Any(b => b.Group == "Gemini 4 Argon" && b.Window == "weekly") ||
                cachedPro.CheckedAtUtc == null ||
                Math.Abs((cachedPro.CheckedAtUtc.Value - cacheEntries["agy2"].CheckedAtUtc!.Value).TotalSeconds) > 1.0)
            {
                throw new InvalidOperationException("QuotaCacheStore Pro roundtrip verification failed.");
            }
            if (!loadedCache.TryGetValue("agy6", out QuotaCheckResult? cachedAuth) ||
                !cachedAuth.AuthRequired ||
                cachedAuth.CheckedAtUtc == null)
            {
                throw new InvalidOperationException("QuotaCacheStore AuthRequired roundtrip verification failed.");
            }

            cacheEntries.Remove("agy6");
            QuotaCacheStore.Save(testRoot, cacheEntries);
            Dictionary<string, QuotaCheckResult> trimmedCache = QuotaCacheStore.Load(testRoot);
            if (trimmedCache.Count != 2 || trimmedCache.ContainsKey("agy6"))
                throw new InvalidOperationException("QuotaCacheStore removal verification failed.");

            string corruptCacheDir = Path.Combine(testRoot, "corrupt-cache");
            Directory.CreateDirectory(corruptCacheDir);
            File.WriteAllText(QuotaCacheStore.FilePathFor(corruptCacheDir), "{broken json", new UTF8Encoding(false));
            if (QuotaCacheStore.Load(corruptCacheDir).Count != 0)
                throw new InvalidOperationException("QuotaCacheStore should return empty dictionary on malformed JSON.");

            // 6. Provisioning script: parses and every LocalAccounts cmdlet call binds its parameters.
            VerifyProvisionScriptBinds(testRoot);

            // 7. AppIconHelper & single-instance activation message helpers
            Icon appIcon = AppIconHelper.AppIcon;
            if (appIcon == null || appIcon.Width <= 0 || appIcon.Height <= 0)
                throw new InvalidOperationException("AppIconHelper.AppIcon returned an invalid icon.");

            string activateMsg = FormatActivationMessage(null);
            if (activateMsg != "ACTIVATE" ||
                !TryParseActivationMessage(activateMsg, out string? parsedNullLogin) ||
                parsedNullLogin != null)
            {
                throw new InvalidOperationException($"Activation ACTIVATE roundtrip failed: '{activateMsg}'");
            }

            string loginMsg = FormatActivationMessage("agy2");
            if (loginMsg != "OPEN_LOGIN:agy2" ||
                !TryParseActivationMessage(loginMsg, out string? parsedLoginId) ||
                parsedLoginId != "agy2")
            {
                throw new InvalidOperationException($"Activation OPEN_LOGIN roundtrip failed: '{loginMsg}'");
            }

            if (TryParseActivationMessage("", out _) || TryParseActivationMessage("UNKNOWN", out _))
                throw new InvalidOperationException("TryParseActivationMessage should reject empty or unknown payloads.");

            // 8. WebView2 Dark Cockpit verification (grid, table, theme switch, modals)
            RunWebViewSelfTest(testRoot);

            Console.OutputEncoding = new UTF8Encoding(false);
            Console.WriteLine("WEBVIEW2_UI_OK cards=6 views=grid,table themes=dark,light modals=guide,oauth");
            Console.WriteLine("SELF_TEST_OK");
            return 0;
        }
        finally
        {
            TryDeleteDir(testRoot);
        }
    }

    private static void RunWebViewSelfTest(string testRoot)
    {
        ApplicationConfiguration.Initialize();
        var tcs = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
        using var form = new MainForm(
            initialLoginAccountId: null,
            accountsDirOverride: testRoot,
            webViewUserDataOverride: Path.Combine(testRoot, "wv2"),
            previewOptions: null,
            selfTestMode: true,
            automationTcs: tcs);

        Application.Run(form);
        tcs.Task.GetAwaiter().GetResult();
    }

    private static void VerifyProvisionScriptBinds(string testRoot)
    {
        string scriptPath = Path.Combine(testRoot, "provision-check.ps1");
        string script = AccountProvisioner.BuildProvisionUserScript(
            "agy9", "fleet_agy_9", "Sample'Pass#1", Path.Combine(testRoot, "provision.err.txt"));
        File.WriteAllText(scriptPath, script, new UTF8Encoding(false));

        const string checker = """
            $ErrorActionPreference = 'Stop'
            $errs = $null; $tokens = $null
            $ast = [System.Management.Automation.Language.Parser]::ParseFile($env:FLEET_PROVISION_SCRIPT, [ref]$tokens, [ref]$errs)
            if ($errs.Count -gt 0) { 'PARSE: ' + ($errs | ForEach-Object Message) -join '; '; exit 2 }
            $bad = @()
            $calls = $ast.FindAll({ param($n) $n -is [System.Management.Automation.Language.CommandAst] }, $true) |
              Where-Object { $_.GetCommandName() -match '-LocalUser$' }
            foreach ($c in $calls) {
              $b = [System.Management.Automation.Language.StaticParameterBinder]::BindCommand($c, $true)
              foreach ($k in $b.BindingExceptions.Keys) { $bad += "$($c.GetCommandName()) ${k}: $($b.BindingExceptions[$k].BindingException.Message)" }
            }
            if ($calls.Count -lt 3) { "Expected 3 LocalUser calls, found $($calls.Count)"; exit 3 }
            if ($bad.Count -gt 0) { $bad -join '; '; exit 4 }
            'OK'
            """;

        var psi = new ProcessStartInfo
        {
            FileName = "powershell.exe",
            UseShellExecute = false,
            RedirectStandardOutput = true,
            RedirectStandardError = true,
            CreateNoWindow = true,
        };
        psi.ArgumentList.Add("-NoProfile");
        psi.ArgumentList.Add("-NonInteractive");
        psi.ArgumentList.Add("-Command");
        psi.ArgumentList.Add(checker);
        psi.Environment["FLEET_PROVISION_SCRIPT"] = scriptPath;

        using Process proc = Process.Start(psi)
            ?? throw new InvalidOperationException("Could not start powershell.exe for the provisioning script check.");
        Task<string> stderrTask = proc.StandardError.ReadToEndAsync();
        string stdout = proc.StandardOutput.ReadToEnd();
        string stderr = stderrTask.Result;
        proc.WaitForExit();
        if (proc.ExitCode != 0)
            throw new InvalidOperationException($"Provisioning script check failed ({proc.ExitCode}): {stdout.Trim()} {stderr.Trim()}");
    }

    private static void TryDeleteDir(string path)
    {
        try
        {
            if (Directory.Exists(path))
                Directory.Delete(path, recursive: true);
        }
        catch
        {
            // WebView2 user-data files may still be releasing handles right after exit.
        }
    }
}
