using System.Diagnostics;
using System.Drawing;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.Json;
using System.Windows.Forms;
using Microsoft.Web.WebView2.Core;
using Microsoft.Web.WebView2.WinForms;

namespace AgyAccountManager;

public sealed record PreviewOptions(
    string OutputPngPath,
    string? Theme = null,
    string? ViewMode = null,
    string? Modal = null,
    int Width = 1360,
    int Height = 860);

public sealed class MainForm : Form
{
    private const string Origin = "https://agy-manager.local";
    private const uint DwmwaUseImmersiveDarkMode = 20;
    private const uint DwmwaCaptionColor = 35;

    private static readonly JsonSerializerOptions JsonOptions = new()
    {
        PropertyNamingPolicy = JsonNamingPolicy.CamelCase,
    };

    private readonly RegistryStore _store;
    private readonly UiPreferences _prefs;
    private readonly Dictionary<string, QuotaCheckResult> _quotaResult = new(StringComparer.OrdinalIgnoreCase);
    private readonly string? _initialLoginAccountId;
    private readonly string? _webViewUserDataOverride;
    private readonly PreviewOptions? _previewOptions;
    private readonly bool _selfTestMode;
    private readonly TaskCompletionSource<bool>? _automationTcs;

    private List<AgyManagedAccountRecord>? _previewAccounts;
    private string? _previewPrimaryPlanTier;
    private OAuthLoginSession? _oauthSession;
    private readonly WebView2 _view;
    private readonly Label _loadingLabel;
    private System.Windows.Forms.Timer? _automationTimeout;
    private Task<(CoreWebView2Environment Env, string UiDir)>? _webViewEnvTask;
    private bool _uiReady;
    private string? _pendingActivationLoginAccountId;
    private bool _closing;

    [DllImport("dwmapi.dll")]
    private static extern int DwmSetWindowAttribute(IntPtr window, uint attribute, ref int value, uint size);

    public MainForm(
        string? initialLoginAccountId = null,
        string? accountsDirOverride = null,
        string? webViewUserDataOverride = null,
        PreviewOptions? previewOptions = null,
        bool selfTestMode = false,
        TaskCompletionSource<bool>? automationTcs = null)
    {
        _store = new RegistryStore(accountsDirOverride);
        _prefs = UiPreferences.Load(_store.AccountsDir);
        if (!string.IsNullOrWhiteSpace(previewOptions?.Theme))
            _prefs.Theme = previewOptions.Theme!;
        if (!string.IsNullOrWhiteSpace(previewOptions?.ViewMode))
            _prefs.ViewMode = previewOptions.ViewMode!;
        _prefs.Normalize();

        _initialLoginAccountId = initialLoginAccountId;
        _webViewUserDataOverride = webViewUserDataOverride;
        _previewOptions = previewOptions;
        _selfTestMode = selfTestMode;
        _automationTcs = automationTcs;

        bool isAutomated = _previewOptions != null || _selfTestMode;
        if (isAutomated)
            SeedPreviewData();
        else
            LoadQuotaCache();

        Text = "ANTI CLI TOOL";
        Name = "MainForm";
        Icon = AppIconHelper.AppIcon;
        AutoScaleMode = AutoScaleMode.Dpi;
        AutoScaleDimensions = new SizeF(96f, 96f);

        _loadingLabel = new Label
        {
            Dock = DockStyle.Fill,
            TextAlign = ContentAlignment.MiddleCenter,
            Text = "Đang khởi tạo ANTI CLI TOOL…",
            Font = new Font("Segoe UI", 12f),
        };
        _view = new WebView2
        {
            Dock = DockStyle.Fill,
            Visible = false,
        };
        Controls.Add(_loadingLabel);
        Controls.Add(_view);

        ConfigureWindowBounds(isAutomated);
        ApplyNativeTheme();

        HandleCreated += (_, _) =>
        {
            ApplyNativeTheme();
            _webViewEnvTask ??= PrepareWebViewEnvironmentAsync();
        };
        Shown += async (_, _) => await InitializeWebViewAsync();
        FormClosing += OnFormClosingHandler;

        if (isAutomated)
        {
            _automationTimeout = new System.Windows.Forms.Timer { Interval = 25_000 };
            _automationTimeout.Tick += (_, _) =>
            {
                _automationTimeout?.Stop();
                FailAutomation(new TimeoutException("WebView2 automated check/preview timed out after 25s."));
            };
            _automationTimeout.Start();
        }
    }

    private int S(int px) => (int)Math.Round(px * DeviceDpi / 96.0);

    private void ConfigureWindowBounds(bool isAutomated)
    {
        if (isAutomated)
        {
            int w = _previewOptions?.Width ?? 1360;
            int h = _previewOptions?.Height ?? 860;
            StartPosition = FormStartPosition.Manual;
            Location = new Point(-3200, -3200);
            ShowInTaskbar = false;
            Size = new Size(S(w), S(h));
            MinimumSize = new Size(S(640), S(480));
            return;
        }

        Rectangle work = Screen.FromPoint(Cursor.Position).WorkingArea;
        if (work.Width <= 0 || work.Height <= 0)
            work = Screen.PrimaryScreen?.WorkingArea ?? new Rectangle(0, 0, S(1360), S(860));

        MinimumSize = new Size(Math.Min(S(780), work.Width), Math.Min(S(560), work.Height));
        Size = new Size(Math.Min(S(1360), work.Width), Math.Min(S(860), work.Height));
        StartPosition = FormStartPosition.CenterScreen;

        if (_prefs.WindowX.HasValue && _prefs.WindowY.HasValue && _prefs.WindowWidth.HasValue && _prefs.WindowHeight.HasValue)
        {
            var saved = new Rectangle(
                _prefs.WindowX.Value,
                _prefs.WindowY.Value,
                Math.Clamp(_prefs.WindowWidth.Value, MinimumSize.Width, 7680),
                Math.Clamp(_prefs.WindowHeight.Value, MinimumSize.Height, 4320));
            if (Screen.AllScreens.Any(screen => screen.WorkingArea.IntersectsWith(saved)))
            {
                StartPosition = FormStartPosition.Manual;
                Bounds = saved;
            }
        }
        if (_prefs.Maximized)
            WindowState = FormWindowState.Maximized;
    }

    private void ApplyNativeTheme()
    {
        bool dark = !string.Equals(_prefs.Theme, "light", StringComparison.OrdinalIgnoreCase);
        Color bg = dark ? Color.FromArgb(0x09, 0x09, 0x0B) : Color.FromArgb(0xFA, 0xFA, 0xFA);
        Color fg = dark ? Color.FromArgb(0xF4, 0xF4, 0xF5) : Color.FromArgb(0x18, 0x18, 0x1B);

        BackColor = bg;
        _loadingLabel.BackColor = bg;
        _loadingLabel.ForeColor = fg;
        _view.DefaultBackgroundColor = bg;

        if (IsHandleCreated)
        {
            int useDark = dark ? 1 : 0;
            int captionColor = dark ? 0x000B0909 : 0x00FAFAFA; // COLORREF 0x00BBGGRR
            _ = DwmSetWindowAttribute(Handle, DwmwaUseImmersiveDarkMode, ref useDark, 4);
            _ = DwmSetWindowAttribute(Handle, DwmwaCaptionColor, ref captionColor, 4);
        }
    }

    private void SeedPreviewData()
    {
        DateTimeOffset nowUtc = DateTimeOffset.UtcNow;
        var fakeAccounts = new List<AgyManagedAccountRecord>();
        string[] labels =
        {
            "MAIL 11VV",
            "MAIL 10VV",
            "Tài khoản phụ 4",
            "Tài khoản phụ 5",
            "Tài khoản phụ 6",
        };

        string?[] previewTiers =
        {
            null,
            "ultra-x5",
            "plus",
            "free",
            null,
        };

        for (int i = 0; i < labels.Length; i++)
        {
            int n = i + 2;
            string id = $"agy{n}";
            fakeAccounts.Add(new AgyManagedAccountRecord
            {
                Id = id,
                Label = labels[i],
                WindowsUser = $"fleet_agy_{n}",
                BinPath = n <= 3
                    ? $@"C:\Users\demo\AppData\Local\agy\bin\{id}.exe"
                    : $@"C:\ProgramData\FleetAgy\bin\{id}.cmd",
                TargetAgyBin = RegistryStore.SharedAgyBinPath,
                UserCreated = true,
                AgyInstalled = true,
                Enabled = true,
                PlanTier = previewTiers[i],
            });
        }
        _previewAccounts = fakeAccounts;
        _previewPrimaryPlanTier = "ultra-x20";

        DateTimeOffset r5Full = nowUtc.AddHours(5);
        DateTimeOffset rwFull = nowUtc.AddDays(7);
        _quotaResult["agy"] = new QuotaCheckResult(
            true, false, 100, 100, "5h: 100% | Tuần: 100%", r5Full, rwFull,
            new QuotaBucketDetail[]
            {
                new("Gemini Models", "5h", 100, r5Full),
                new("Gemini Models", "weekly", 100, rwFull),
                new("Claude and GPT models", "5h", 100, r5Full),
                new("Claude and GPT models", "weekly", 100, rwFull),
            },
            CheckedAtUtc: nowUtc.AddMinutes(-2),
            DetectedPlanTier: "ultra");

        DateTimeOffset rw_2 = nowUtc.AddDays(6).AddHours(6);
        _quotaResult["agy2"] = new QuotaCheckResult(
            true, false, 100, 99.93, "5h: 100% | Tuần: 100%", r5Full, rw_2,
            new QuotaBucketDetail[]
            {
                new("Gemini Models", "5h", 100, r5Full),
                new("Gemini Models", "weekly", 99.93, rw_2),
                new("Gemini 4 Argon", "weekly", 100, rwFull),
                new("Claude and GPT models", "5h", 100, r5Full),
                new("Claude and GPT models", "weekly", 100, rwFull),
            },
            CheckedAtUtc: nowUtc.AddMinutes(-14),
            DetectedPlanTier: "pro");

        DateTimeOffset r5_3 = nowUtc.AddHours(1).AddMinutes(18);
        DateTimeOffset rw_3 = nowUtc.AddDays(2).AddHours(6);
        DateTimeOffset rw_3Argon = nowUtc.AddDays(4).AddHours(11);
        _quotaResult["agy3"] = new QuotaCheckResult(
            true, false, 45, 31, "5h: 45% | Tuần: 31%", r5_3, rw_3,
            new QuotaBucketDetail[]
            {
                new("Gemini Models", "5h", 45, r5_3),
                new("Gemini Models", "weekly", 31, rw_3),
                new("Gemini 4 Argon", "weekly", 62, rw_3Argon),
                new("Claude and GPT models", "5h", 92, r5_3.AddMinutes(40)),
                new("Claude and GPT models", "weekly", 88, rw_3.AddHours(12)),
            },
            CheckedAtUtc: nowUtc.AddHours(-1).AddMinutes(-20));

        DateTimeOffset r5_4 = nowUtc.AddMinutes(28);
        DateTimeOffset rw_4 = nowUtc.AddDays(4).AddHours(9);
        DateTimeOffset rw_4Argon = nowUtc.AddDays(1).AddHours(8);
        _quotaResult["agy4"] = new QuotaCheckResult(
            true, false, 12, 15, "5h: 12% | Tuần: 15%", r5_4, rw_4Argon,
            new QuotaBucketDetail[]
            {
                new("Gemini Models", "5h", 12, r5_4),
                new("Gemini Models", "weekly", 64, rw_4),
                new("Gemini 4 Argon", "weekly", 15, rw_4Argon),
                new("Claude and GPT models", "5h", 78, r5_4.AddHours(2)),
                new("Claude and GPT models", "weekly", 90, rw_4.AddDays(1)),
            },
            CheckedAtUtc: nowUtc.AddMinutes(-45));

        _quotaResult["agy6"] = new QuotaCheckResult(
            false, true, null, null, "Cần đăng nhập", CheckedAtUtc: nowUtc.AddHours(-3));
    }

    private async Task<(CoreWebView2Environment Env, string UiDir)> PrepareWebViewEnvironmentAsync()
    {
        string userData = !string.IsNullOrWhiteSpace(_webViewUserDataOverride)
            ? _webViewUserDataOverride!
            : Path.Combine(_store.AccountsDir, "WebView2");
        Directory.CreateDirectory(userData);

        string uiDir = Path.Combine(userData, "ui");
        StageEmbeddedUiFiles(uiDir);

        CoreWebView2Environment env = await CoreWebView2Environment.CreateAsync(null, userData);
        return (env, uiDir);
    }

    private async Task InitializeWebViewAsync()
    {
        try
        {
            if (_previewOptions == null && !_selfTestMode)
                _ = Task.Run(() => AccountProvisioner.SyncInstalledShimsBestEffort(_store, _store.AccountsDir));

            (CoreWebView2Environment env, string uiDir) = await (_webViewEnvTask ??= PrepareWebViewEnvironmentAsync());
            await _view.EnsureCoreWebView2Async(env);

            CoreWebView2 core = _view.CoreWebView2;
            core.Settings.AreDevToolsEnabled = false;
            core.Settings.IsStatusBarEnabled = false;
            core.Settings.AreDefaultContextMenusEnabled = false;
            core.Settings.AreDefaultScriptDialogsEnabled = false;

            core.SetVirtualHostNameToFolderMapping(
                "agy-manager.local",
                uiDir,
                CoreWebView2HostResourceAccessKind.Allow);

            core.NavigationStarting += (_, e) =>
            {
                if (e.Uri == "about:blank" || IsTrustedOrigin(e.Uri))
                    return;
                e.Cancel = true;
                if (e.IsUserInitiated)
                    OpenExternal(e.Uri);
            };
            core.NewWindowRequested += (_, e) =>
            {
                e.Handled = true;
                if (e.IsUserInitiated)
                    OpenExternal(e.Uri);
            };
            core.PermissionRequested += (_, e) => e.State = CoreWebView2PermissionState.Deny;
            core.WebMessageReceived += OnWebMessageReceived;
            core.NavigationCompleted += (_, e) =>
            {
                if (!e.IsSuccess)
                {
                    string err = $"Không tải được giao diện WebView2 ({e.WebErrorStatus}).";
                    _loadingLabel.Text = err;
                    FailAutomation(new InvalidOperationException(err));
                    return;
                }
                _view.Visible = true;
                _loadingLabel.Visible = false;
            };

            core.Navigate($"{Origin}/index.html");
        }
        catch (WebView2RuntimeNotFoundException ex)
        {
            const string msg = "Máy chưa cài Microsoft Edge WebView2 Runtime.\nHãy cài WebView2 Evergreen Runtime từ Microsoft rồi mở lại.";
            _loadingLabel.Text = msg;
            FailAutomation(ex);
        }
        catch (Exception ex)
        {
            _loadingLabel.Text = $"Không khởi tạo được WebView2: {ex.Message}";
            FailAutomation(ex);
        }
    }

    private static void StageEmbeddedUiFiles(string uiDir)
    {
        Directory.CreateDirectory(uiDir);
        foreach (string fileName in new[] { "index.html", "styles.css", "app.js" })
        {
            using Stream? stream = OpenEmbeddedUiStream(fileName)
                ?? throw new InvalidOperationException($"Missing embedded UI asset: {fileName}");
            using var ms = new MemoryStream();
            stream.CopyTo(ms);
            byte[] bytes = ms.ToArray();
            string dest = Path.Combine(uiDir, fileName);
            var existingInfo = new FileInfo(dest);
            if (!existingInfo.Exists ||
                existingInfo.Length != bytes.Length ||
                !File.ReadAllBytes(dest).AsSpan().SequenceEqual(bytes))
            {
                File.WriteAllBytes(dest, bytes);
            }
        }
    }

    private static Stream? OpenEmbeddedUiStream(string fileName)
    {
        Assembly asm = Assembly.GetExecutingAssembly();
        string suffix = $".ui.{fileName}";
        string? name = asm.GetManifestResourceNames()
            .FirstOrDefault(n => n.EndsWith(suffix, StringComparison.OrdinalIgnoreCase));
        return name != null ? asm.GetManifestResourceStream(name) : null;
    }

    private static bool IsTrustedOrigin(string? url) =>
        Uri.TryCreate(url, UriKind.Absolute, out Uri? uri) &&
        string.Equals(uri.GetLeftPart(UriPartial.Authority), Origin, StringComparison.OrdinalIgnoreCase);

    private static void OpenExternal(string url)
    {
        if (Uri.TryCreate(url, UriKind.Absolute, out Uri? uri) && uri.Scheme is "http" or "https")
            Process.Start(new ProcessStartInfo(uri.AbsoluteUri) { UseShellExecute = true });
    }

    private void PostWeb(object payload)
    {
        if (_closing || IsDisposed || _view.IsDisposed || _view.CoreWebView2 == null)
            return;

        if (InvokeRequired)
        {
            if (!IsHandleCreated)
                return;
            try
            {
                BeginInvoke(() => PostWeb(payload));
            }
            catch
            {
                // Ignore race during window teardown.
            }
            return;
        }

        string json = JsonSerializer.Serialize(payload, JsonOptions);
        _view.CoreWebView2.PostWebMessageAsJson(json);
    }

    private void PostToast(string message, string tone = "neutral") =>
        PostWeb(new { type = "toast", message, tone });

    private void PostStateSync(AgyAccountsRegistryFile? registry = null)
    {
        AgyAccountsRegistryFile reg = registry ?? _store.Load();
        List<object> accountDtos = BuildAccountDtos(reg);
        List<string> recentDirs = reg.RecentDirs ?? new List<string>();
        if (_previewAccounts != null && recentDirs.Count == 0)
            recentDirs = new List<string> { @"C:\TOOL\agent-fleet-upgrade", @"C:\Projects\demo-app" };

        PostWeb(new
        {
            type = "state:sync",
            accounts = accountDtos,
            recentDirs,
            prefs = _prefs,
        });
    }

    private bool IsAutomated => _previewOptions != null || _selfTestMode;

    private QuotaCheckResult? TryGetQuotaResult(string accountId)
    {
        lock (_quotaResult)
            return _quotaResult.TryGetValue(accountId, out QuotaCheckResult? res) ? res : null;
    }

    private void SetQuotaResult(string accountId, QuotaCheckResult result)
    {
        lock (_quotaResult)
            _quotaResult[accountId] = result;
    }

    private void RemoveQuotaResult(string accountId)
    {
        lock (_quotaResult)
            _quotaResult.Remove(accountId);
    }

    private void LoadQuotaCache()
    {
        if (IsAutomated)
            return;

        Dictionary<string, QuotaCheckResult> cached = QuotaCacheStore.Load(_store.AccountsDir);
        lock (_quotaResult)
        {
            foreach ((string key, QuotaCheckResult value) in cached)
                _quotaResult[key] = value;
        }
    }

    private void SaveQuotaCache()
    {
        if (IsAutomated)
            return;

        Dictionary<string, QuotaCheckResult> snapshot;
        lock (_quotaResult)
        {
            snapshot = new Dictionary<string, QuotaCheckResult>(_quotaResult, StringComparer.OrdinalIgnoreCase);
        }
        QuotaCacheStore.Save(_store.AccountsDir, snapshot);
    }

    private List<object> BuildAccountDtos(AgyAccountsRegistryFile reg)
    {
        var list = new List<object>();
        string primaryBin = AccountProvisioner.GetPrimaryAgyBinPath();
        bool primaryInstalled = _previewAccounts != null || File.Exists(primaryBin);
        QuotaCheckResult? primaryQuota = TryGetQuotaResult("agy");
        string? primaryTier = _previewAccounts != null
            ? _previewPrimaryPlanTier
            : RegistryStore.NormalizePlanTier(reg.PrimaryPlanTier);
        list.Add(new
        {
            id = "agy",
            label = "Tài khoản chính",
            windowsUser = Environment.UserName,
            binPath = primaryBin,
            isPrimary = true,
            userCreated = true,
            agyInstalled = primaryInstalled,
            enabled = true,
            planTier = primaryTier,
            quota = primaryQuota,
        });

        IReadOnlyList<AgyManagedAccountRecord> secondaries = _previewAccounts ?? (IReadOnlyList<AgyManagedAccountRecord>)reg.Accounts;
        foreach (AgyManagedAccountRecord acc in secondaries)
        {
            QuotaCheckResult? q = TryGetQuotaResult(acc.Id);
            list.Add(new
            {
                id = acc.Id,
                label = acc.Label,
                windowsUser = acc.WindowsUser,
                binPath = acc.BinPath,
                isPrimary = false,
                userCreated = acc.UserCreated,
                agyInstalled = acc.AgyInstalled,
                enabled = acc.Enabled,
                planTier = RegistryStore.NormalizePlanTier(acc.PlanTier),
                quota = q,
            });
        }
        return list;
    }

    private object? FindAccountDto(string accountId, AgyAccountsRegistryFile? reg = null)
    {
        AgyAccountsRegistryFile r = reg ?? _store.Load();
        if (string.Equals(accountId, "agy", StringComparison.OrdinalIgnoreCase))
        {
            string primaryBin = AccountProvisioner.GetPrimaryAgyBinPath();
            QuotaCheckResult? pq = TryGetQuotaResult("agy");
            string? pt = _previewAccounts != null
                ? _previewPrimaryPlanTier
                : RegistryStore.NormalizePlanTier(r.PrimaryPlanTier);
            return new
            {
                id = "agy",
                label = "Tài khoản chính",
                windowsUser = Environment.UserName,
                binPath = primaryBin,
                isPrimary = true,
                userCreated = true,
                agyInstalled = _previewAccounts != null || File.Exists(primaryBin),
                enabled = true,
                planTier = pt,
                quota = pq,
            };
        }

        AgyManagedAccountRecord? acc = (_previewAccounts ?? r.Accounts)
            .FirstOrDefault(a => string.Equals(a.Id, accountId, StringComparison.OrdinalIgnoreCase));
        if (acc == null)
            return null;

        QuotaCheckResult? q = TryGetQuotaResult(acc.Id);
        return new
        {
            id = acc.Id,
            label = acc.Label,
            windowsUser = acc.WindowsUser,
            binPath = acc.BinPath,
            isPrimary = false,
            userCreated = acc.UserCreated,
            agyInstalled = acc.AgyInstalled,
            enabled = acc.Enabled,
            planTier = RegistryStore.NormalizePlanTier(acc.PlanTier),
            quota = q,
        };
    }

    private async void OnWebMessageReceived(object? sender, CoreWebView2WebMessageReceivedEventArgs e)
    {
        if (!IsTrustedOrigin(e.Source))
            return;

        try
        {
            using JsonDocument doc = JsonDocument.Parse(e.WebMessageAsJson);
            JsonElement msg = doc.RootElement;
            string? type = msg.TryGetProperty("type", out JsonElement t) ? t.GetString() : null;
            if (string.IsNullOrEmpty(type))
                return;

            switch (type)
            {
                case "ui:ready":
                    await HandleUiReadyAsync();
                    break;
                case "prefs:update":
                    HandlePrefsUpdate(msg);
                    break;
                case "account:add":
                    HandleAddAccount();
                    break;
                case "account:rename":
                    HandleRenameAccount(msg);
                    break;
                case "account:setTier":
                    HandleSetPlanTier(msg);
                    break;
                case "account:createUser":
                    await HandleCreateUserAsync(GetStr(msg, "accountId"));
                    break;
                case "account:installShim":
                    await HandleInstallShimAsync(GetStr(msg, "accountId"));
                    break;
                case "account:remove":
                    HandleRemoveAccount(GetStr(msg, "accountId"));
                    break;
                case "quota:check":
                    await HandleCheckSingleAsync(GetStr(msg, "accountId"));
                    break;
                case "quota:checkAll":
                    await HandleCheckAllAsync();
                    break;
                case "folder:browse":
                    HandleBrowseFolder(GetStr(msg, "current"));
                    break;
                case "launch:open":
                    HandleLaunchOpen(msg);
                    break;
                case "browser:incognito":
                    HandleOpenIncognito(GetStr(msg, "url"));
                    break;
                case "oauth:start":
                    HandleOAuthStart(GetStr(msg, "accountId"));
                    break;
                case "oauth:submitCode":
                    _oauthSession?.SubmitCode(GetStr(msg, "code") ?? string.Empty);
                    break;
                case "oauth:fallbackTerminal":
                    HandleOAuthFallbackTerminal(GetStr(msg, "accountId"));
                    break;
                case "oauth:close":
                    _oauthSession?.Stop();
                    break;
                case "guide:get":
                    PostWeb(new
                    {
                        type = "guide:content",
                        text = AgentUsageGuide.Build(_store.Load(), AccountProvisioner.GetPrimaryAgyBinPath()),
                    });
                    break;
                case "clipboard:copy":
                    HandleClipboardCopy(GetStr(msg, "text"), GetStr(msg, "message"));
                    break;
            }
        }
        catch (Exception ex)
        {
            if (_previewOptions != null || _selfTestMode)
                FailAutomation(ex);
            else
                PostToast($"Lỗi xử lý lệnh: {ex.Message}", "bad");
        }
    }

    public void BringToFrontAndActivate(string? loginAccountId = null)
    {
        if (_closing || IsDisposed)
            return;

        if (WindowState == FormWindowState.Minimized)
            WindowState = FormWindowState.Normal;

        Show();
        Activate();
        bool prevTopMost = TopMost;
        TopMost = true;
        TopMost = prevTopMost;

        if (!string.IsNullOrWhiteSpace(loginAccountId))
        {
            if (_uiReady)
                TryStartOAuthForInstalledAccount(loginAccountId);
            else
                _pendingActivationLoginAccountId = loginAccountId;
        }
    }

    private void TryStartOAuthForInstalledAccount(string accountId)
    {
        AgyManagedAccountRecord? target = _store.Load().Accounts.FirstOrDefault(a =>
            string.Equals(a.Id, accountId, StringComparison.OrdinalIgnoreCase) &&
            a.AgyInstalled);
        if (target != null)
            HandleOAuthStart(target.Id);
    }

    private async Task HandleUiReadyAsync()
    {
        PostStateSync();
        _uiReady = true;

        if (_previewOptions != null)
        {
            if (!string.IsNullOrWhiteSpace(_previewOptions.Modal))
                PostWeb(new { type = "ui:openModal", modal = _previewOptions.Modal });

            await Task.Delay(320);
            Directory.CreateDirectory(Path.GetDirectoryName(_previewOptions.OutputPngPath)!);
            await using FileStream fs = File.Create(_previewOptions.OutputPngPath);
            await _view.CoreWebView2.CapturePreviewAsync(CoreWebView2CapturePreviewImageFormat.Png, fs);
            _automationTcs?.TrySetResult(true);
            Close();
            return;
        }

        if (_selfTestMode)
        {
            await RunWebViewSelfTestBodyAsync();
            return;
        }

        string? targetLogin = _pendingActivationLoginAccountId ?? _initialLoginAccountId;
        _pendingActivationLoginAccountId = null;
        if (!string.IsNullOrWhiteSpace(targetLogin))
            TryStartOAuthForInstalledAccount(targetLogin);
    }

    private async Task RunWebViewSelfTestBodyAsync()
    {
        try
        {
            await Task.Delay(180);
            using JsonDocument initial = await EvalTestSummaryAsync();
            JsonElement root = initial.RootElement;
            EnsureTestAssert(root.GetProperty("lastError").ValueKind == JsonValueKind.Null,
                $"UI JS error: {root.GetProperty("lastError")}");
            EnsureTestAssert(root.GetProperty("gridCards").GetInt32() == 6,
                $"Expected 6 grid cards, got {root.GetProperty("gridCards").GetInt32()}");
            EnsureTestAssert(root.GetProperty("argonGridGroups").GetInt32() == 3,
                $"Expected 3 Gemini 4 Argon groups in grid, got {root.GetProperty("argonGridGroups").GetInt32()}");
            EnsureTestAssert(root.GetProperty("argonSingleRowGroups").GetInt32() == 3,
                $"Expected 3 single-row Gemini 4 Argon groups, got {root.GetProperty("argonSingleRowGroups").GetInt32()}");
            EnsureTestAssert(root.GetProperty("checkedMetaCount").GetInt32() == 5,
                $"Expected 5 checked freshness labels in grid, got {root.GetProperty("checkedMetaCount").GetInt32()}");
            EnsureTestAssert(root.GetProperty("tierGridPills").GetInt32() == 6,
                $"Expected 6 tier pills in grid, got {root.GetProperty("tierGridPills").GetInt32()}");
            EnsureTestAssert(root.GetProperty("tierGridFilled").GetInt32() == 5,
                $"Expected 5 assigned tier pills in grid, got {root.GetProperty("tierGridFilled").GetInt32()}");
            EnsureTestAssert(!root.GetProperty("horizontalOverflow").GetBoolean(),
                "Grid view overflowed horizontally.");

            await _view.CoreWebView2.ExecuteScriptAsync("window.__cockpitTest.setView('table');");
            await Task.Delay(100);
            using JsonDocument tableDoc = await EvalTestSummaryAsync();
            EnsureTestAssert(tableDoc.RootElement.GetProperty("tableRows").GetInt32() == 6,
                $"Expected 6 table rows, got {tableDoc.RootElement.GetProperty("tableRows").GetInt32()}");
            EnsureTestAssert(tableDoc.RootElement.GetProperty("argonTableCells").GetInt32() == 3,
                $"Expected 3 Gemini 4 Argon table cells, got {tableDoc.RootElement.GetProperty("argonTableCells").GetInt32()}");
            EnsureTestAssert(tableDoc.RootElement.GetProperty("tableCheckedCount").GetInt32() == 5,
                $"Expected 5 checked freshness labels in table, got {tableDoc.RootElement.GetProperty("tableCheckedCount").GetInt32()}");
            EnsureTestAssert(tableDoc.RootElement.GetProperty("tierTablePills").GetInt32() == 6,
                $"Expected 6 tier pills in table, got {tableDoc.RootElement.GetProperty("tierTablePills").GetInt32()}");
            EnsureTestAssert(tableDoc.RootElement.GetProperty("tierTableFilled").GetInt32() == 5,
                $"Expected 5 assigned tier pills in table, got {tableDoc.RootElement.GetProperty("tierTableFilled").GetInt32()}");
            EnsureTestAssert(!tableDoc.RootElement.GetProperty("tableWrapOverflow").GetBoolean(),
                "Table wrapper overflowed horizontally.");
            EnsureTestAssert(!tableDoc.RootElement.GetProperty("horizontalOverflow").GetBoolean(),
                "Table view overflowed horizontally.");

            await _view.CoreWebView2.ExecuteScriptAsync("window.__cockpitTest.setTheme('light');");
            await Task.Delay(60);
            using JsonDocument lightDoc = await EvalTestSummaryAsync();
            EnsureTestAssert(lightDoc.RootElement.GetProperty("theme").GetString() == "light",
                "Light theme switch did not apply.");

            await _view.CoreWebView2.ExecuteScriptAsync("window.__cockpitTest.setTheme('dark'); window.__cockpitTest.setView('grid');");
            await Task.Delay(60);

            await _view.CoreWebView2.ExecuteScriptAsync("window.__cockpitTest.openTierPicker('agy2');");
            await Task.Delay(60);
            using JsonDocument tierDoc = await EvalTestSummaryAsync();
            EnsureTestAssert(tierDoc.RootElement.GetProperty("tierMenuVisible").GetBoolean(),
                "Tier picker popover did not open.");
            EnsureTestAssert(tierDoc.RootElement.GetProperty("tierMenuOptions").GetInt32() == 6,
                $"Expected 6 tier options, got {tierDoc.RootElement.GetProperty("tierMenuOptions").GetInt32()}");
            await _view.CoreWebView2.ExecuteScriptAsync("window.__cockpitTest.closeModals();");

            await _view.CoreWebView2.ExecuteScriptAsync("window.__cockpitTest.openGuidePreview();");
            await Task.Delay(60);
            using JsonDocument guideDoc = await EvalTestSummaryAsync();
            EnsureTestAssert(guideDoc.RootElement.GetProperty("guideVisible").GetBoolean(),
                "Guide modal did not open.");
            await _view.CoreWebView2.ExecuteScriptAsync("window.__cockpitTest.closeModals();");

            PostWeb(new { type = "ui:openModal", modal = "oauth", accountId = "agy2" });
            await Task.Delay(80);
            using JsonDocument oauthDoc = await EvalTestSummaryAsync();
            EnsureTestAssert(oauthDoc.RootElement.GetProperty("oauthVisible").GetBoolean(),
                "OAuth preview modal did not open.");
            await _view.CoreWebView2.ExecuteScriptAsync("window.__cockpitTest.closeModals();");

            _automationTcs?.TrySetResult(true);
            Close();
        }
        catch (Exception ex)
        {
            FailAutomation(ex);
            Close();
        }
    }

    private async Task<JsonDocument> EvalTestSummaryAsync()
    {
        string raw = await _view.CoreWebView2.ExecuteScriptAsync("JSON.stringify(window.__cockpitTest.getStateSummary())");
        string inner = JsonSerializer.Deserialize<string>(raw)
            ?? throw new InvalidOperationException("Failed to read __cockpitTest summary.");
        return JsonDocument.Parse(inner);
    }

    private static void EnsureTestAssert(bool condition, string message)
    {
        if (!condition)
            throw new InvalidOperationException(message);
    }

    private void FailAutomation(Exception ex)
    {
        _automationTcs?.TrySetException(ex);
        if ((_previewOptions != null || _selfTestMode) && !IsDisposed)
        {
            if (InvokeRequired && IsHandleCreated)
            {
                try { BeginInvoke(Close); } catch { }
            }
            else
            {
                Close();
            }
        }
    }

    private void HandlePrefsUpdate(JsonElement msg)
    {
        if (msg.TryGetProperty("theme", out JsonElement th) && th.ValueKind == JsonValueKind.String)
            _prefs.Theme = th.GetString() ?? "dark";
        if (msg.TryGetProperty("viewMode", out JsonElement vm) && vm.ValueKind == JsonValueKind.String)
            _prefs.ViewMode = vm.GetString() ?? "grid";
        if (msg.TryGetProperty("sortBy", out JsonElement sb) && sb.ValueKind == JsonValueKind.String)
            _prefs.SortBy = sb.GetString() ?? "default";

        _prefs.Normalize();
        ApplyNativeTheme();
        if (_previewOptions == null && !_selfTestMode)
            _prefs.Save(_store.AccountsDir);
    }

    private void HandleAddAccount()
    {
        AgyManagedAccountRecord created = _store.AddNextAccount();
        PostStateSync();
        PostToast($"Đã thêm {created.Id} ({created.WindowsUser}). Hãy bấm '1. Tạo User Windows'.", "ok");
    }

    private void HandleRenameAccount(JsonElement msg)
    {
        string? accountId = GetStr(msg, "accountId");
        string? newLabel = GetStr(msg, "label");
        if (string.IsNullOrWhiteSpace(accountId))
            return;

        AgyAccountsRegistryFile reg = _store.Load();
        AgyManagedAccountRecord? acc = reg.Accounts.FirstOrDefault(a =>
            string.Equals(a.Id, accountId, StringComparison.OrdinalIgnoreCase));
        if (acc == null)
            return;

        string trimmed = string.IsNullOrWhiteSpace(newLabel) ? acc.Id : newLabel.Trim();
        acc.Label = trimmed;
        if (msg.TryGetProperty("planTier", out JsonElement tierProp))
        {
            string? rawTier = tierProp.ValueKind == JsonValueKind.String ? tierProp.GetString() : null;
            acc.PlanTier = RegistryStore.NormalizePlanTier(rawTier);
        }
        _store.UpdateAccount(acc);
        PostStateSync();
        PostToast($"Đã lưu tên cho {acc.Id}: {trimmed}", "ok");
    }

    private void HandleSetPlanTier(JsonElement msg)
    {
        string? accountId = GetStr(msg, "accountId");
        if (string.IsNullOrWhiteSpace(accountId))
            return;

        string? normalized = RegistryStore.NormalizePlanTier(GetStr(msg, "planTier"));

        if (IsAutomated)
        {
            if (string.Equals(accountId, "agy", StringComparison.OrdinalIgnoreCase))
            {
                _previewPrimaryPlanTier = normalized;
            }
            else if (_previewAccounts != null)
            {
                AgyManagedAccountRecord? previewAcc = _previewAccounts.FirstOrDefault(a =>
                    string.Equals(a.Id, accountId, StringComparison.OrdinalIgnoreCase));
                if (previewAcc != null)
                    previewAcc.PlanTier = normalized;
            }
        }
        else
        {
            _store.SetPlanTier(accountId, normalized);
        }

        PostStateSync();
        string text = normalized == null
            ? $"Đã đặt bậc gói {accountId} về Tự động"
            : $"Đã đặt gói {FormatTierLabel(normalized)} cho {accountId}";
        PostToast(text, "ok");
    }

    private static string FormatTierLabel(string tier) => tier switch
    {
        "free" => "Free",
        "plus" => "Plus",
        "pro" => "Pro",
        "ultra-x5" => "Ultra x5",
        "ultra-x20" => "Ultra x20",
        _ => tier,
    };

    private async Task HandleCreateUserAsync(string? accountId)
    {
        if (string.IsNullOrWhiteSpace(accountId))
            return;

        AgyManagedAccountRecord? acc = _store.Load().Accounts.FirstOrDefault(a =>
            string.Equals(a.Id, accountId, StringComparison.OrdinalIgnoreCase));
        if (acc == null)
            return;

        PostWeb(new { type = "account:busy", accountId = acc.Id, busy = true });
        try
        {
            await Task.Run(() => AccountProvisioner.CreateWindowsUserElevated(acc, _store.AccountsDir, _store));
            PostStateSync();
            PostToast($"Đã tạo user '{acc.WindowsUser}' và cấp quyền thư mục.", "ok");
        }
        catch (OperationCanceledException ex)
        {
            PostToast(ex.Message, "warn");
        }
        catch (Exception ex)
        {
            PostToast($"Lỗi tạo user '{acc.WindowsUser}': {ex.Message}", "bad");
        }
        finally
        {
            PostWeb(new { type = "account:busy", accountId = acc.Id, busy = false });
        }
    }

    private async Task HandleInstallShimAsync(string? accountId)
    {
        if (string.IsNullOrWhiteSpace(accountId))
            return;

        AgyManagedAccountRecord? acc = _store.Load().Accounts.FirstOrDefault(a =>
            string.Equals(a.Id, accountId, StringComparison.OrdinalIgnoreCase));
        if (acc == null)
            return;

        PostWeb(new { type = "account:busy", accountId = acc.Id, busy = true });
        try
        {
            await Task.Run(() => AccountProvisioner.InstallAgyShim(acc, _store.AccountsDir, _store));
            PostStateSync();
            PostToast($"Đã cài AGY shim thành công cho {acc.Id}.", "ok");
        }
        catch (Exception ex)
        {
            PostToast($"Lỗi cài AGY shim cho {acc.Id}: {ex.Message}", "bad");
        }
        finally
        {
            PostWeb(new { type = "account:busy", accountId = acc.Id, busy = false });
        }
    }

    private void HandleRemoveAccount(string? accountId)
    {
        if (string.IsNullOrWhiteSpace(accountId))
            return;

        AgyAccountsRegistryFile reg = _store.Load();
        AgyManagedAccountRecord? acc = reg.Accounts.FirstOrDefault(a =>
            string.Equals(a.Id, accountId, StringComparison.OrdinalIgnoreCase));
        if (acc == null)
            return;

        AccountProvisioner.RemoveAccount(acc, _store, _store.AccountsDir);
        RemoveQuotaResult(acc.Id);
        SaveQuotaCache();
        PostStateSync();
        PostToast($"Đã gỡ tài khoản {acc.Id}.", "ok");
    }

    private string? ResolveBinPath(string accountId, AgyAccountsRegistryFile? reg = null)
    {
        if (string.Equals(accountId, "agy", StringComparison.OrdinalIgnoreCase))
            return AccountProvisioner.GetPrimaryAgyBinPath();

        AgyManagedAccountRecord? acc = (reg ?? _store.Load()).Accounts.FirstOrDefault(a =>
            string.Equals(a.Id, accountId, StringComparison.OrdinalIgnoreCase));
        return acc?.BinPath;
    }

    private async Task HandleCheckSingleAsync(string? accountId)
    {
        if (string.IsNullOrWhiteSpace(accountId))
            return;

        string? binPath = ResolveBinPath(accountId);
        if (string.IsNullOrWhiteSpace(binPath))
            return;

        try
        {
            QuotaCheckResult res = (await AccountProvisioner.CheckQuotaAsync(binPath))
                with { CheckedAtUtc = DateTimeOffset.UtcNow };
            SetQuotaResult(accountId, res);
            SaveQuotaCache();
            PostWeb(new
            {
                type = "quota:progress",
                accountId,
                checking = false,
                account = FindAccountDto(accountId),
            });
            PostToast($"Quota {accountId}: {res.SummaryText}", res.Success ? "ok" : "warn");
        }
        catch (Exception ex)
        {
            SetQuotaResult(
                accountId,
                new QuotaCheckResult(false, false, null, null, ex.Message, CheckedAtUtc: DateTimeOffset.UtcNow));
            SaveQuotaCache();
            PostWeb(new
            {
                type = "quota:progress",
                accountId,
                checking = false,
                account = FindAccountDto(accountId),
            });
            PostToast($"Lỗi kiểm tra {accountId}: {ex.Message}", "bad");
        }
    }

    private async Task HandleCheckAllAsync()
    {
        AgyAccountsRegistryFile reg = _store.Load();
        var targets = new List<(string Id, string BinPath)>();

        string primaryBin = AccountProvisioner.GetPrimaryAgyBinPath();
        if (File.Exists(primaryBin))
            targets.Add(("agy", primaryBin));

        foreach (AgyManagedAccountRecord acc in reg.Accounts)
        {
            if (acc.Enabled && acc.AgyInstalled)
                targets.Add((acc.Id, acc.BinPath));
        }

        if (targets.Count == 0)
        {
            PostWeb(new { type = "quota:progress", checkingAll = false, checkAllDone = 0, checkAllTotal = 0 });
            PostToast("Chưa có tài khoản AGY nào sẵn sàng để kiểm tra.", "warn");
            return;
        }

        int total = targets.Count;
        int done = 0;

        foreach ((string id, _) in targets)
        {
            PostWeb(new
            {
                type = "quota:progress",
                accountId = id,
                checking = true,
                checkingAll = true,
                checkAllDone = 0,
                checkAllTotal = total,
            });
        }

        await Task.WhenAll(targets.Select(async target =>
        {
            try
            {
                QuotaCheckResult res = (await AccountProvisioner.CheckQuotaAsync(target.BinPath))
                    with { CheckedAtUtc = DateTimeOffset.UtcNow };
                SetQuotaResult(target.Id, res);
            }
            catch (Exception ex)
            {
                SetQuotaResult(
                    target.Id,
                    new QuotaCheckResult(false, false, null, null, ex.Message, CheckedAtUtc: DateTimeOffset.UtcNow));
            }
            SaveQuotaCache();

            int curDone = Interlocked.Increment(ref done);
            PostWeb(new
            {
                type = "quota:progress",
                accountId = target.Id,
                checking = false,
                checkingAll = curDone < total,
                checkAllDone = curDone,
                checkAllTotal = total,
                account = FindAccountDto(target.Id, reg),
            });
        }));

        PostToast($"Đã kiểm tra xong {total} tài khoản.", "ok");
    }

    private void HandleBrowseFolder(string? current)
    {
        using var dialog = new FolderBrowserDialog
        {
            Description = "Chọn thư mục dự án để mở AGY hoặc CMD",
            UseDescriptionForTitle = true,
        };
        if (!string.IsNullOrWhiteSpace(current) && Directory.Exists(current))
            dialog.InitialDirectory = current;

        if (dialog.ShowDialog(this) == DialogResult.OK)
            PostWeb(new { type = "folder:selected", folder = dialog.SelectedPath });
    }

    private void HandleLaunchOpen(JsonElement msg)
    {
        string? accountId = GetStr(msg, "accountId");
        string folder = (GetStr(msg, "folder") ?? string.Empty).Trim();
        bool startAgy = !msg.TryGetProperty("startAgy", out JsonElement sa) || sa.GetBoolean();

        if (string.IsNullOrWhiteSpace(accountId))
            return;

        AgyAccountsRegistryFile reg = _store.Load();
        string? binPath = ResolveBinPath(accountId, reg);
        string? windowsUser = string.Equals(accountId, "agy", StringComparison.OrdinalIgnoreCase)
            ? null
            : reg.Accounts.FirstOrDefault(a => string.Equals(a.Id, accountId, StringComparison.OrdinalIgnoreCase))?.WindowsUser;

        if (string.IsNullOrWhiteSpace(binPath))
        {
            PostToast($"Không tìm thấy cấu hình binary cho {accountId}.", "bad");
            return;
        }

        AccountProvisioner.OpenFolderWithTool(folder, binPath, accountId, windowsUser, startAgy, _store);
        PostStateSync();
        PostToast($"Đã mở {(startAgy ? "AGY" : "CMD")} cho {accountId} tại {folder}.", "ok");
    }

    private void HandleOpenIncognito(string? url)
    {
        AccountProvisioner.OpenInPrivateBrowser(url);
        PostToast("Đã mở trình duyệt ẩn danh.", "ok");
    }

    private void HandleOAuthStart(string? accountId)
    {
        if (string.IsNullOrWhiteSpace(accountId))
            return;

        AgyManagedAccountRecord? acc = _store.Load().Accounts.FirstOrDefault(a =>
            string.Equals(a.Id, accountId, StringComparison.OrdinalIgnoreCase));
        if (acc == null)
        {
            PostToast($"Không tìm thấy tài khoản {accountId}.", "bad");
            return;
        }

        if (_oauthSession == null)
        {
            _oauthSession = new OAuthLoginSession();
            _oauthSession.StateChanged += snapshot =>
            {
                if (_closing || IsDisposed || !IsHandleCreated)
                    return;
                try
                {
                    BeginInvoke(() => PostWeb(new { type = "oauth:state", snapshot }));
                }
                catch
                {
                    // Ignore race during window close.
                }
            };
        }

        _oauthSession.Start(acc);
    }

    private void HandleOAuthFallbackTerminal(string? accountId)
    {
        _oauthSession?.Stop();
        if (string.IsNullOrWhiteSpace(accountId))
            return;

        AgyManagedAccountRecord? acc = _store.Load().Accounts.FirstOrDefault(a =>
            string.Equals(a.Id, accountId, StringComparison.OrdinalIgnoreCase));
        if (acc == null)
            return;

        AccountProvisioner.LaunchInteractiveLogin(acc);
        PostToast($"Đã mở Terminal đăng nhập cho {acc.Id}.", "ok");
    }

    private void HandleClipboardCopy(string? text, string? successMessage)
    {
        if (text == null)
            return;
        Clipboard.SetText(text);
        PostToast(string.IsNullOrWhiteSpace(successMessage) ? "Đã sao chép vào Clipboard." : successMessage, "ok");
    }

    private void OnFormClosingHandler(object? sender, FormClosingEventArgs e)
    {
        _closing = true;
        _automationTimeout?.Stop();
        _oauthSession?.Dispose();
        _oauthSession = null;

        if (_previewOptions == null && !_selfTestMode)
        {
            Rectangle b = WindowState == FormWindowState.Normal ? Bounds : RestoreBounds;
            _prefs.WindowX = b.X;
            _prefs.WindowY = b.Y;
            _prefs.WindowWidth = b.Width;
            _prefs.WindowHeight = b.Height;
            _prefs.Maximized = WindowState == FormWindowState.Maximized;
            _prefs.Save(_store.AccountsDir);
        }
    }

    protected override void Dispose(bool disposing)
    {
        if (disposing)
        {
            _automationTimeout?.Dispose();
            _oauthSession?.Dispose();
            _view.Dispose();
            _loadingLabel.Dispose();
        }
        base.Dispose(disposing);
    }

    private static string? GetStr(JsonElement obj, string prop) =>
        obj.TryGetProperty(prop, out JsonElement val) && val.ValueKind == JsonValueKind.String
            ? val.GetString()
            : null;
}
