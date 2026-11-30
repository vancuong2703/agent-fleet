using System.Text;
using System.Text.Json;
using System.Text.Json.Serialization;

namespace AgyAccountManager;

public sealed class AgyManagedAccountRecord
{
    [JsonPropertyName("id")]
    public string Id { get; set; } = string.Empty;

    [JsonPropertyName("label")]
    public string Label { get; set; } = string.Empty;

    [JsonPropertyName("windowsUser")]
    public string WindowsUser { get; set; } = string.Empty;

    [JsonPropertyName("binPath")]
    public string BinPath { get; set; } = string.Empty;

    [JsonPropertyName("targetAgyBin")]
    public string TargetAgyBin { get; set; } = string.Empty;

    [JsonPropertyName("userCreated")]
    public bool UserCreated { get; set; }

    [JsonPropertyName("agyInstalled")]
    public bool AgyInstalled { get; set; }

    [JsonPropertyName("enabled")]
    public bool Enabled { get; set; }

    [JsonPropertyName("createdAt")]
    public long CreatedAt { get; set; }

    [JsonPropertyName("planTier")]
    public string? PlanTier { get; set; }
}

public sealed class AgyAccountsRegistryFile
{
    [JsonPropertyName("version")]
    public int Version { get; set; } = 1;

    [JsonPropertyName("updatedAt")]
    public long UpdatedAt { get; set; }

    [JsonPropertyName("primaryPlanTier")]
    public string? PrimaryPlanTier { get; set; }

    [JsonPropertyName("recentDirs")]
    public List<string>? RecentDirs { get; set; }

    [JsonPropertyName("accounts")]
    public List<AgyManagedAccountRecord> Accounts { get; set; } = new();
}

/// <summary>
/// Reads and atomically persists accounts.json (UTF-8 without BOM) compatible with shared/agy-accounts.ts.
/// </summary>
public sealed class RegistryStore
{
    public const string SharedAgyBinPath = @"C:\ProgramData\FleetAgy\bin\agy.exe";

    private static readonly UTF8Encoding Utf8NoBom = new(encoderShouldEmitUTF8Identifier: false);
    private static readonly JsonSerializerOptions JsonOptions = new()
    {
        WriteIndented = true,
        DefaultIgnoreCondition = JsonIgnoreCondition.WhenWritingNull,
    };

    public string AccountsDir { get; }
    public string RegistryFilePath => Path.Combine(AccountsDir, "accounts.json");

    public RegistryStore(string? accountsDir = null)
    {
        AccountsDir = !string.IsNullOrWhiteSpace(accountsDir)
            ? Path.GetFullPath(accountsDir.Trim())
            : ResolveDefaultAccountsDir();
    }

    public static string ResolveDefaultAccountsDir()
    {
        string? env = Environment.GetEnvironmentVariable("FLEET_AGY_ACCOUNTS_DIR");
        if (!string.IsNullOrWhiteSpace(env))
            return Path.GetFullPath(env.Trim());

        return Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
            "agy-accounts");
    }

    public AgyAccountsRegistryFile Load()
    {
        if (!File.Exists(RegistryFilePath))
            return CreateEmptyRegistry();

        try
        {
            string raw = File.ReadAllText(RegistryFilePath, Utf8NoBom);
            if (string.IsNullOrWhiteSpace(raw))
                return CreateEmptyRegistry();

            var parsed = JsonSerializer.Deserialize<AgyAccountsRegistryFile>(raw, JsonOptions);
            if (parsed == null)
                return CreateEmptyRegistry();

            parsed.Version = 1;
            parsed.Accounts ??= new List<AgyManagedAccountRecord>();
            parsed.RecentDirs ??= new List<string>();
            return parsed;
        }
        catch
        {
            return CreateEmptyRegistry();
        }
    }

    public void Save(AgyAccountsRegistryFile registry)
    {
        Directory.CreateDirectory(AccountsDir);
        registry.Version = 1;
        registry.UpdatedAt = DateTimeOffset.UtcNow.ToUnixTimeMilliseconds();
        registry.Accounts ??= new List<AgyManagedAccountRecord>();
        registry.RecentDirs ??= new List<string>();

        string json = JsonSerializer.Serialize(registry, JsonOptions) + "\n";
        string tmp = $"{RegistryFilePath}.tmp.{Environment.ProcessId}";
        File.WriteAllText(tmp, json, Utf8NoBom);
        File.Move(tmp, RegistryFilePath, overwrite: true);
    }

    public AgyManagedAccountRecord AddNextAccount(string? customLabel = null)
    {
        AgyAccountsRegistryFile registry = Load();
        var usedIds = new HashSet<string>(
            registry.Accounts.Select(a => a.Id),
            StringComparer.OrdinalIgnoreCase);

        int index = 2;
        while (usedIds.Contains($"agy{index}"))
            index++;

        string id = $"agy{index}";
        string agyBinDir = Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
            "agy",
            "bin");

        var record = new AgyManagedAccountRecord
        {
            Id = id,
            Label = string.IsNullOrWhiteSpace(customLabel) ? $"Tài khoản phụ {index}" : customLabel.Trim(),
            WindowsUser = $"fleet_agy_{index}",
            BinPath = Path.Combine(agyBinDir, $"{id}.exe"),
            TargetAgyBin = SharedAgyBinPath,
            UserCreated = false,
            AgyInstalled = false,
            Enabled = true,
            CreatedAt = DateTimeOffset.UtcNow.ToUnixTimeMilliseconds(),
        };

        registry.Accounts.Add(record);
        Save(registry);
        return record;
    }

    public void UpdateAccount(AgyManagedAccountRecord updated)
    {
        AgyAccountsRegistryFile registry = Load();
        int idx = registry.Accounts.FindIndex(a =>
            string.Equals(a.Id, updated.Id, StringComparison.OrdinalIgnoreCase));

        if (idx >= 0)
            registry.Accounts[idx] = updated;
        else
            registry.Accounts.Add(updated);

        Save(registry);
    }

    public void RemoveAccount(string accountId)
    {
        AgyAccountsRegistryFile registry = Load();
        registry.Accounts.RemoveAll(a =>
            string.Equals(a.Id, accountId, StringComparison.OrdinalIgnoreCase));
        Save(registry);
    }

    public void AddRecentDir(string dir)
    {
        if (string.IsNullOrWhiteSpace(dir))
            return;

        string full = Path.GetFullPath(dir.Trim());
        AgyAccountsRegistryFile registry = Load();
        List<string> dirs = registry.RecentDirs ?? new List<string>();
        dirs.RemoveAll(d => string.Equals(d, full, StringComparison.OrdinalIgnoreCase));
        dirs.Insert(0, full);
        if (dirs.Count > 12)
            dirs.RemoveRange(12, dirs.Count - 12);

        registry.RecentDirs = dirs;
        Save(registry);
    }

    public static string? NormalizePlanTier(string? raw)
    {
        if (string.IsNullOrWhiteSpace(raw))
            return null;

        string normalized = raw.Trim().ToLowerInvariant();
        return normalized switch
        {
            "free" => "free",
            "plus" => "plus",
            "pro" => "pro",
            "ultra-x5" or "ultra x5" or "ultrax5" or "ultra_x5" or "x5" or "5x" => "ultra-x5",
            "ultra-x20" or "ultra x20" or "ultrax20" or "ultra_x20" or "x20" or "20x" => "ultra-x20",
            _ => null,
        };
    }

    public void SetPlanTier(string accountId, string? planTier)
    {
        if (string.IsNullOrWhiteSpace(accountId))
            return;

        string? normalized = NormalizePlanTier(planTier);
        AgyAccountsRegistryFile registry = Load();

        if (string.Equals(accountId.Trim(), "agy", StringComparison.OrdinalIgnoreCase))
        {
            registry.PrimaryPlanTier = normalized;
            Save(registry);
            return;
        }

        AgyManagedAccountRecord? acc = registry.Accounts.FirstOrDefault(a =>
            string.Equals(a.Id, accountId.Trim(), StringComparison.OrdinalIgnoreCase));
        if (acc == null)
            return;

        acc.PlanTier = normalized;
        Save(registry);
    }

    private static AgyAccountsRegistryFile CreateEmptyRegistry() => new()
    {
        Version = 1,
        UpdatedAt = DateTimeOffset.UtcNow.ToUnixTimeMilliseconds(),
        RecentDirs = new List<string>(),
        Accounts = new List<AgyManagedAccountRecord>(),
    };
}
