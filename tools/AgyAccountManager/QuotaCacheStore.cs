using System.Text;
using System.Text.Json;
using System.Text.Json.Serialization;

namespace AgyAccountManager;

public sealed class QuotaCacheFile
{
    [JsonPropertyName("version")]
    public int Version { get; set; } = 1;

    [JsonPropertyName("updatedAt")]
    public DateTimeOffset UpdatedAt { get; set; }

    [JsonPropertyName("entries")]
    public Dictionary<string, QuotaCheckResult> Entries { get; set; } = new(StringComparer.OrdinalIgnoreCase);
}

/// <summary>
/// Atomically persists last-known quota check results per account to quota-cache.json (UTF-8 without BOM).
/// Only stores numeric percentages, model group names, UTC timestamps, and status summaries — never emails or tokens.
/// </summary>
public static class QuotaCacheStore
{
    private static readonly UTF8Encoding Utf8NoBom = new(encoderShouldEmitUTF8Identifier: false);
    private static readonly object FileLock = new();
    private static readonly JsonSerializerOptions JsonOptions = new()
    {
        WriteIndented = true,
        PropertyNamingPolicy = JsonNamingPolicy.CamelCase,
        DefaultIgnoreCondition = JsonIgnoreCondition.WhenWritingNull,
    };

    public static string FilePathFor(string accountsDir) => Path.Combine(accountsDir, "quota-cache.json");

    public static Dictionary<string, QuotaCheckResult> Load(string accountsDir)
    {
        var result = new Dictionary<string, QuotaCheckResult>(StringComparer.OrdinalIgnoreCase);
        string file = FilePathFor(accountsDir);
        if (!File.Exists(file))
            return result;

        try
        {
            string raw = File.ReadAllText(file, Utf8NoBom);
            if (string.IsNullOrWhiteSpace(raw))
                return result;

            QuotaCacheFile? parsed = JsonSerializer.Deserialize<QuotaCacheFile>(raw, JsonOptions);
            if (parsed?.Entries == null)
                return result;

            foreach ((string key, QuotaCheckResult? value) in parsed.Entries)
            {
                if (!string.IsNullOrWhiteSpace(key) && value != null)
                    result[key.Trim()] = value;
            }
            return result;
        }
        catch
        {
            return new Dictionary<string, QuotaCheckResult>(StringComparer.OrdinalIgnoreCase);
        }
    }

    public static void Save(string accountsDir, IReadOnlyDictionary<string, QuotaCheckResult> entries)
    {
        var snapshot = new Dictionary<string, QuotaCheckResult>(StringComparer.OrdinalIgnoreCase);
        foreach ((string key, QuotaCheckResult value) in entries)
        {
            if (!string.IsNullOrWhiteSpace(key) && value != null)
                snapshot[key.Trim()] = value;
        }

        var payload = new QuotaCacheFile
        {
            Version = 1,
            UpdatedAt = DateTimeOffset.UtcNow,
            Entries = snapshot,
        };

        string json = JsonSerializer.Serialize(payload, JsonOptions) + "\n";

        lock (FileLock)
        {
            string file = FilePathFor(accountsDir);
            string tmp = $"{file}.tmp.{Environment.ProcessId}.{Guid.NewGuid():N}";
            try
            {
                Directory.CreateDirectory(accountsDir);
                File.WriteAllText(tmp, json, Utf8NoBom);
                File.Move(tmp, file, overwrite: true);
            }
            catch
            {
                try
                {
                    if (File.Exists(tmp))
                        File.Delete(tmp);
                }
                catch
                {
                    // Ignore cleanup errors for transient temp files.
                }
            }
        }
    }
}
