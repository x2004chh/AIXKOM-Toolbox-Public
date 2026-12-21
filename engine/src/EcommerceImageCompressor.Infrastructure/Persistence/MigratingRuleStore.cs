using EcommerceImageCompressor.Core.Abstractions;
using EcommerceImageCompressor.Core.Domain;
using EcommerceImageCompressor.Infrastructure.FileSystem;

namespace EcommerceImageCompressor.Infrastructure.Persistence;

/// <summary>
/// Materializes a writable user rule file once. Existing user rules always win;
/// the legacy Python directory is read-only and copied with a byte-for-byte backup.
/// </summary>
public sealed class MigratingRuleStore : IEditableRuleStore
{
    private readonly string bundledRulesPath;
    private readonly string userRulesPath;
    private readonly string legacyRulesPath;
    private readonly string legacyBackupPath;
    private readonly AtomicOutputWriter writer;
    private readonly SemaphoreSlim gate = new(1, 1);
    private JsonRuleStore? innerStore;

    public MigratingRuleStore(
        string bundledRulesPath,
        string settingsDirectory,
        string? legacyDirectory = null,
        AtomicOutputWriter? writer = null)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(bundledRulesPath);
        ArgumentException.ThrowIfNullOrWhiteSpace(settingsDirectory);

        this.bundledRulesPath = Path.GetFullPath(bundledRulesPath);
        var userDirectory = Path.GetFullPath(settingsDirectory);
        var legacyRoot = Path.GetFullPath(legacyDirectory ?? Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.UserProfile),
            ".multi_ecom_image_tool"));
        userRulesPath = Path.Combine(userDirectory, "platform_rules.json");
        legacyRulesPath = Path.Combine(legacyRoot, "platform_rules.json");
        legacyBackupPath = Path.Combine(userDirectory, "migration-backups", "platform_rules.legacy.json");
        this.writer = writer ?? new AtomicOutputWriter();
    }

    public string UserRulesPath => userRulesPath;

    public async ValueTask<RuleCatalog> LoadAsync(CancellationToken cancellationToken = default)
    {
        var store = await EnsureStoreAsync(cancellationToken).ConfigureAwait(false);
        return await store.LoadAsync(cancellationToken).ConfigureAwait(false);
    }

    public async ValueTask SaveAsync(RuleCatalog catalog, CancellationToken cancellationToken = default)
    {
        var store = await EnsureStoreAsync(cancellationToken).ConfigureAwait(false);
        await store.SaveAsync(catalog, cancellationToken).ConfigureAwait(false);
    }

    public async ValueTask<ImageRule> UpdateDimensionsAsync(
        string stableRuleKey,
        int width,
        int height,
        CancellationToken cancellationToken = default)
    {
        var store = await EnsureStoreAsync(cancellationToken).ConfigureAwait(false);
        return await store.UpdateDimensionsAsync(stableRuleKey, width, height, cancellationToken).ConfigureAwait(false);
    }

    private async ValueTask<JsonRuleStore> EnsureStoreAsync(CancellationToken cancellationToken)
    {
        if (innerStore is not null)
        {
            return innerStore;
        }

        await gate.WaitAsync(cancellationToken).ConfigureAwait(false);
        try
        {
            if (innerStore is not null)
            {
                return innerStore;
            }

            if (!File.Exists(userRulesPath))
            {
                var source = File.Exists(legacyRulesPath) ? legacyRulesPath : bundledRulesPath;
                if (!File.Exists(source))
                {
                    throw new FileNotFoundException("没有找到内置或旧版平台规则文件。", bundledRulesPath);
                }

                var bytes = await File.ReadAllBytesAsync(source, cancellationToken).ConfigureAwait(false);
                await writer.WriteAsync(userRulesPath, bytes, cancellationToken).ConfigureAwait(false);
                if (string.Equals(source, legacyRulesPath, StringComparison.OrdinalIgnoreCase)
                    && !File.Exists(legacyBackupPath))
                {
                    await writer.WriteAsync(legacyBackupPath, bytes, cancellationToken).ConfigureAwait(false);
                }
            }

            innerStore = new JsonRuleStore(userRulesPath, writer);
            return innerStore;
        }
        finally
        {
            gate.Release();
        }
    }
}
