using System.Text;
using System.Text.Json;
using System.Text.Json.Serialization;

namespace AgyAccountManager;

public sealed class UiPreferences
{
    private static readonly UTF8Encoding Utf8NoBom = new(encoderShouldEmitUTF8Identifier: false);
    private static readonly JsonSerializerOptions JsonOptions = new()
    {
        WriteIndented = true,
    };

    [JsonPropertyName("theme")]
    public string Theme { get; set; } = "dark";

    [JsonPropertyName("viewMode")]
    public string ViewMode { get; set; } = "grid";

    [JsonPropertyName("sortBy")]
    public string SortBy { get; set; } = "default";

    [JsonPropertyName("windowX")]
    public int? WindowX { get; set; }

    [JsonPropertyName("windowY")]
    public int? WindowY { get; set; }

    [JsonPropertyName("windowWidth")]
    public int? WindowWidth { get; set; }

    [JsonPropertyName("windowHeight")]
    public int? WindowHeight { get; set; }

    [JsonPropertyName("maximized")]
    public bool Maximized { get; set; }

    public static string FilePathFor(string accountsDir) => Path.Combine(accountsDir, "ui-prefs.json");

    public static UiPreferences Load(string accountsDir)
    {
        string file = FilePathFor(accountsDir);
        if (!File.Exists(file))
            return new UiPreferences();

        try
        {
            string raw = File.ReadAllText(file, Utf8NoBom);
            if (string.IsNullOrWhiteSpace(raw))
                return new UiPreferences();

            UiPreferences? parsed = JsonSerializer.Deserialize<UiPreferences>(raw, JsonOptions);
            if (parsed == null)
                return new UiPreferences();

            parsed.Normalize();
            return parsed;
        }
        catch
        {
            return new UiPreferences();
        }
    }

    public void Save(string accountsDir)
    {
        Normalize();
        try
        {
            Directory.CreateDirectory(accountsDir);
            string file = FilePathFor(accountsDir);
            string tmp = $"{file}.tmp.{Environment.ProcessId}";
            File.WriteAllText(tmp, JsonSerializer.Serialize(this, JsonOptions) + "\n", Utf8NoBom);
            File.Move(tmp, file, overwrite: true);
        }
        catch
        {
            // Non-fatal if profile directory is read-only.
        }
    }

    public void Normalize()
    {
        Theme = string.Equals(Theme, "light", StringComparison.OrdinalIgnoreCase) ? "light" : "dark";
        ViewMode = string.Equals(ViewMode, "table", StringComparison.OrdinalIgnoreCase) ? "table" : "grid";
        SortBy = string.Equals(SortBy, "quota", StringComparison.OrdinalIgnoreCase) ? "quota" : "default";
    }
}
