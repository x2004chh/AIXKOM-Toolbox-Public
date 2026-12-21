using System.Text.Json.Nodes;
using EcommerceImageCompressor.Core.Abstractions;
using EcommerceImageCompressor.Core.Domain;
using EcommerceImageCompressor.Infrastructure.FileSystem;

namespace EcommerceImageCompressor.Infrastructure.Persistence;

/// <summary>
/// Persists settings under LocalApplicationData. On the first load only, a
/// legacy Python settings file is read, backed up byte-for-byte under the new
/// directory, and imported. The legacy directory is never changed.
/// </summary>
public sealed class JsonSettingsStore : ISettingsStore
{
    public const string DefaultOutputFolderName = "电商商品图输出";

    private readonly AtomicOutputWriter _writer;
    private readonly SemaphoreSlim _gate = new(1, 1);
    private readonly string _defaultOutputRoot;
    private JsonObject? _lastDocument;

    public JsonSettingsStore(
        string? settingsDirectory = null,
        string? legacyDirectory = null,
        string? defaultOutputRoot = null,
        AtomicOutputWriter? writer = null)
    {
        SettingsDirectory = Path.GetFullPath(settingsDirectory ?? GetDefaultSettingsDirectory());
        LegacyDirectory = Path.GetFullPath(legacyDirectory ?? GetDefaultLegacyDirectory());
        _defaultOutputRoot = Path.GetFullPath(defaultOutputRoot ?? GetDefaultOutputRoot());
        _writer = writer ?? new AtomicOutputWriter();
    }

    public string SettingsDirectory { get; }

    public string LegacyDirectory { get; }

    public string SettingsPath => Path.Combine(SettingsDirectory, "settings.json");

    public string MigrationBackupPath => Path.Combine(SettingsDirectory, "migration-backups", "settings.legacy.json");

    public string MigrationMarkerPath => Path.Combine(SettingsDirectory, "migration-v1.completed.json");

    public async ValueTask<AppSettings> LoadAsync(CancellationToken cancellationToken = default)
    {
        await _gate.WaitAsync(cancellationToken).ConfigureAwait(false);
        try
        {
            if (File.Exists(SettingsPath))
            {
                return await LoadCurrentAsync(cancellationToken).ConfigureAwait(false);
            }

            if (!File.Exists(MigrationMarkerPath) && File.Exists(Path.Combine(LegacyDirectory, "settings.json")))
            {
                return await MigrateLegacyAsync(cancellationToken).ConfigureAwait(false);
            }

            _lastDocument = null;
            return CreateDefaults();
        }
        finally
        {
            _gate.Release();
        }
    }

    public async ValueTask SaveAsync(AppSettings settings, CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(settings);

        await _gate.WaitAsync(cancellationToken).ConfigureAwait(false);
        try
        {
            JsonObject document;
            if (_lastDocument is not null)
            {
                document = (JsonObject)_lastDocument.DeepClone();
            }
            else if (File.Exists(SettingsPath))
            {
                try
                {
                    document = JsonPersistence.ParseObject(
                        await File.ReadAllBytesAsync(SettingsPath, cancellationToken).ConfigureAwait(false),
                        SettingsPath);
                }
                catch (InvalidDataException)
                {
                    document = [];
                }
            }
            else
            {
                document = [];
            }

            MergeSettings(document, Normalize(settings));
            await _writer.WriteAsync(SettingsPath, JsonPersistence.Serialize(document), cancellationToken).ConfigureAwait(false);
            _lastDocument = (JsonObject)document.DeepClone();
        }
        finally
        {
            _gate.Release();
        }
    }

    private async Task<AppSettings> LoadCurrentAsync(CancellationToken cancellationToken)
    {
        try
        {
            var bytes = await File.ReadAllBytesAsync(SettingsPath, cancellationToken).ConfigureAwait(false);
            var document = JsonPersistence.ParseObject(bytes, SettingsPath);
            _lastDocument = (JsonObject)document.DeepClone();
            return MapSettings(document);
        }
        catch (InvalidDataException)
        {
            _lastDocument = null;
            return CreateDefaults();
        }
        catch (IOException)
        {
            _lastDocument = null;
            return CreateDefaults();
        }
        catch (UnauthorizedAccessException)
        {
            _lastDocument = null;
            return CreateDefaults();
        }
    }

    private async Task<AppSettings> MigrateLegacyAsync(CancellationToken cancellationToken)
    {
        var legacySettingsPath = Path.Combine(LegacyDirectory, "settings.json");
        var legacyBytes = await File.ReadAllBytesAsync(legacySettingsPath, cancellationToken).ConfigureAwait(false);

        if (!File.Exists(MigrationBackupPath))
        {
            await _writer.WriteAsync(MigrationBackupPath, legacyBytes, cancellationToken).ConfigureAwait(false);
        }

        JsonObject document;
        AppSettings migrated;
        try
        {
            document = JsonPersistence.ParseObject(legacyBytes, legacySettingsPath);
            migrated = MapSettings(document);
        }
        catch (InvalidDataException)
        {
            document = [];
            migrated = CreateDefaults();
        }

        MergeSettings(document, migrated);
        await _writer.WriteAsync(SettingsPath, JsonPersistence.Serialize(document), cancellationToken).ConfigureAwait(false);

        var marker = new JsonObject
        {
            ["schema_version"] = 1,
            ["source"] = "python-user-profile-settings",
            ["backup_file"] = Path.GetRelativePath(SettingsDirectory, MigrationBackupPath),
        };
        await _writer.WriteAsync(MigrationMarkerPath, JsonPersistence.Serialize(marker), cancellationToken).ConfigureAwait(false);

        _lastDocument = (JsonObject)document.DeepClone();
        return migrated;
    }

    private AppSettings MapSettings(JsonObject document)
    {
        var defaults = CreateDefaults();
        var platforms = (document["last_platforms"] as JsonArray)?
            .Select(static node => node is JsonValue value && value.TryGetValue<string>(out var text) ? text : null)
            .Where(static value => !string.IsNullOrWhiteSpace(value))
            .Cast<string>()
            .ToArray()
            ?? [];

        return Normalize(new AppSettings
        {
            OutputRoot = document.GetString("output_root", defaults.OutputRoot),
            Theme = document.GetString("theme", defaults.Theme),
            NamingTemplate = document.GetString("naming_template", defaults.NamingTemplate),
            WindowWidth = document.GetInt32("window_width", defaults.WindowWidth),
            WindowHeight = document.GetInt32("window_height", defaults.WindowHeight),
            RecentInputDirectory = document.GetString("recent_input_dir", defaults.RecentInputDirectory),
            LastPlatforms = platforms,
            ManualTargetFileKb = document.GetInt32("manual_target_file_kb", defaults.ManualTargetFileKb),
        });
    }

    private AppSettings Normalize(AppSettings settings)
    {
        var defaults = CreateDefaults();
        return settings with
        {
            OutputRoot = string.IsNullOrWhiteSpace(settings.OutputRoot)
                ? defaults.OutputRoot
                : Path.GetFullPath(settings.OutputRoot),
            Theme = string.IsNullOrWhiteSpace(settings.Theme) ? defaults.Theme : settings.Theme,
            NamingTemplate = string.IsNullOrWhiteSpace(settings.NamingTemplate)
                ? defaults.NamingTemplate
                : settings.NamingTemplate,
            WindowWidth = settings.WindowWidth > 0 ? settings.WindowWidth : defaults.WindowWidth,
            WindowHeight = settings.WindowHeight > 0 ? settings.WindowHeight : defaults.WindowHeight,
            ManualTargetFileKb = Math.Max(0, settings.ManualTargetFileKb),
            LastPlatforms = settings.LastPlatforms
                .Where(static platform => !string.IsNullOrWhiteSpace(platform))
                .Distinct(StringComparer.Ordinal)
                .ToArray(),
        };
    }

    private static void MergeSettings(JsonObject document, AppSettings settings)
    {
        document["output_root"] = settings.OutputRoot;
        document["theme"] = settings.Theme;
        document["naming_template"] = settings.NamingTemplate;
        document["window_width"] = settings.WindowWidth;
        document["window_height"] = settings.WindowHeight;
        document["recent_input_dir"] = settings.RecentInputDirectory;
        document["last_platforms"] = new JsonArray(
            settings.LastPlatforms.Select(static value => JsonValue.Create(value)).ToArray());
        document["manual_target_file_kb"] = settings.ManualTargetFileKb;
    }

    private AppSettings CreateDefaults() => new()
    {
        OutputRoot = _defaultOutputRoot,
    };

    private static string GetDefaultSettingsDirectory()
    {
        var localApplicationData = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
        if (string.IsNullOrWhiteSpace(localApplicationData))
        {
            localApplicationData = Path.Combine(
                Environment.GetFolderPath(Environment.SpecialFolder.UserProfile),
                "AppData",
                "Local");
        }

        return Path.Combine(localApplicationData, "AIXKOM", "电商主图压缩");
    }

    private static string GetDefaultLegacyDirectory() => Path.Combine(
        Environment.GetFolderPath(Environment.SpecialFolder.UserProfile),
        ".multi_ecom_image_tool");

    private static string GetDefaultOutputRoot()
    {
        var desktop = Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory);
        if (string.IsNullOrWhiteSpace(desktop) || !Directory.Exists(desktop))
        {
            desktop = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
        }

        return Path.Combine(desktop, DefaultOutputFolderName);
    }
}
