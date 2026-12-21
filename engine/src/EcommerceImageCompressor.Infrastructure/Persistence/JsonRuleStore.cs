using System.Text.Json.Nodes;
using EcommerceImageCompressor.Core.Abstractions;
using EcommerceImageCompressor.Core.Domain;
using EcommerceImageCompressor.Infrastructure.FileSystem;

namespace EcommerceImageCompressor.Infrastructure.Persistence;

public sealed class JsonRuleStore : IEditableRuleStore
{
    private readonly string _rulesPath;
    private readonly AtomicOutputWriter _writer;
    private readonly SemaphoreSlim _gate = new(1, 1);
    private JsonObject? _lastDocument;

    public JsonRuleStore(string rulesPath, AtomicOutputWriter? writer = null)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(rulesPath);
        _rulesPath = Path.GetFullPath(rulesPath);
        _writer = writer ?? new AtomicOutputWriter();
    }

    public string RulesPath => _rulesPath;

    public async ValueTask<RuleCatalog> LoadAsync(CancellationToken cancellationToken = default)
    {
        await _gate.WaitAsync(cancellationToken).ConfigureAwait(false);
        try
        {
            var document = await ReadDocumentAsync(cancellationToken).ConfigureAwait(false);
            _lastDocument = (JsonObject)document.DeepClone();
            return MapCatalog(document);
        }
        finally
        {
            _gate.Release();
        }
    }

    public async ValueTask SaveAsync(RuleCatalog catalog, CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(catalog);

        await _gate.WaitAsync(cancellationToken).ConfigureAwait(false);
        try
        {
            JsonObject document;
            if (_lastDocument is not null)
            {
                document = (JsonObject)_lastDocument.DeepClone();
            }
            else if (File.Exists(_rulesPath))
            {
                document = await ReadDocumentAsync(cancellationToken).ConfigureAwait(false);
            }
            else
            {
                document = [];
            }

            MergeCatalog(document, catalog);
            await _writer.WriteAsync(_rulesPath, JsonPersistence.Serialize(document), cancellationToken).ConfigureAwait(false);
            _lastDocument = (JsonObject)document.DeepClone();
        }
        finally
        {
            _gate.Release();
        }
    }

    /// <summary>
    /// Updates only width, height, and ratio in the persisted JSON document.
    /// The key is the stable "platform|image type|folder" value returned by
    /// <see cref="StableRuleKey"/>. Legacy dimension-bearing RuleId values are
    /// still accepted for backwards compatibility.
    /// </summary>
    public async ValueTask<ImageRule> UpdateDimensionsAsync(
        string stableRuleKey,
        int width,
        int height,
        CancellationToken cancellationToken = default)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(stableRuleKey);
        if (width <= 0)
        {
            throw new ArgumentOutOfRangeException(nameof(width));
        }

        if (height <= 0)
        {
            throw new ArgumentOutOfRangeException(nameof(height));
        }

        await _gate.WaitAsync(cancellationToken).ConfigureAwait(false);
        try
        {
            var document = await ReadDocumentAsync(cancellationToken).ConfigureAwait(false);
            var catalog = MapCatalog(document);
            var current = catalog.AllRules.FirstOrDefault(rule =>
                string.Equals(rule.RuleId, stableRuleKey, StringComparison.Ordinal)
                || string.Equals(StableRuleKey(rule), stableRuleKey, StringComparison.Ordinal));

            if (current is null)
            {
                throw new KeyNotFoundException($"Rule was not found: {stableRuleKey}");
            }

            var ruleNode = FindRuleNode(document, current)
                ?? throw new InvalidDataException($"Rule JSON node was not found: {stableRuleKey}");

            ruleNode["width"] = width;
            ruleNode["height"] = height;
            ruleNode["ratio"] = FormatRatio(width, height);

            await _writer.WriteAsync(_rulesPath, JsonPersistence.Serialize(document), cancellationToken).ConfigureAwait(false);
            _lastDocument = (JsonObject)document.DeepClone();

            var updatedCatalog = MapCatalog(document);
            return updatedCatalog.AllRules.Single(rule =>
                string.Equals(StableRuleKey(rule), StableRuleKey(current), StringComparison.Ordinal));
        }
        finally
        {
            _gate.Release();
        }
    }

    public static string StableRuleKey(ImageRule rule) =>
        $"{rule.PlatformCode}|{rule.ImageType}|{rule.FolderName}";

    private async Task<JsonObject> ReadDocumentAsync(CancellationToken cancellationToken)
    {
        if (!File.Exists(_rulesPath))
        {
            throw new FileNotFoundException("Rules file was not found.", _rulesPath);
        }

        var bytes = await File.ReadAllBytesAsync(_rulesPath, cancellationToken).ConfigureAwait(false);
        return JsonPersistence.ParseObject(bytes, _rulesPath);
    }

    private static RuleCatalog MapCatalog(JsonObject document)
    {
        var namingNode = document["naming_defaults"] as JsonObject ?? [];
        var namingDefaults = new NamingDefaults
        {
            Template = namingNode.GetString("template", "{sku}_{folder}_{index:02d}.{ext}"),
            StartIndex = namingNode.GetInt32("start_index", 1),
        };

        var platforms = new List<PlatformDefinition>();
        if (document["platforms"] is JsonArray platformNodes)
        {
            foreach (var node in platformNodes)
            {
                if (node is not JsonObject platformNode)
                {
                    throw new InvalidDataException("Each platform entry must be a JSON object.");
                }

                platforms.Add(MapPlatform(platformNode, namingDefaults));
            }
        }

        return new RuleCatalog
        {
            Version = document.GetString("version", "1.0.0"),
            NamingDefaults = namingDefaults,
            Platforms = platforms,
        };
    }

    private static PlatformDefinition MapPlatform(JsonObject platformNode, NamingDefaults defaults)
    {
        var code = RequireString(platformNode, "code", "platform");
        var name = RequireString(platformNode, "name", $"platform '{code}'");
        var rules = new List<ImageRule>();

        if (platformNode["rules"] is JsonArray ruleNodes)
        {
            foreach (var node in ruleNodes)
            {
                if (node is not JsonObject ruleNode)
                {
                    throw new InvalidDataException($"Each rule in platform '{code}' must be a JSON object.");
                }

                rules.Add(MapRule(ruleNode, code, name, defaults));
            }
        }

        return new PlatformDefinition
        {
            Code = code,
            Name = name,
            Enabled = platformNode.GetBoolean("enabled", true),
            Rules = rules
                .OrderBy(static rule => rule.SortOrder)
                .ThenBy(static rule => rule.FolderName, StringComparer.Ordinal)
                .ThenBy(static rule => rule.ImageType, StringComparer.Ordinal)
                .ToArray(),
        };
    }

    private static ImageRule MapRule(
        JsonObject node,
        string platformCode,
        string platformName,
        NamingDefaults defaults)
    {
        var folderName = RequireString(node, "folder_name", $"platform '{platformCode}' rule");
        var imageType = RequireString(node, "image_type", $"platform '{platformCode}' rule '{folderName}'");
        var width = node.GetInt32("width");
        var height = node.GetInt32("height");
        if (width <= 0 || height <= 0)
        {
            throw new InvalidDataException($"Rule '{platformCode}|{imageType}|{folderName}' has invalid dimensions.");
        }

        var (qualityMin, qualityMax) = ReadQualityRange(node);
        return new ImageRule
        {
            PlatformCode = platformCode,
            PlatformName = platformName,
            Enabled = node.GetBoolean("enabled", true),
            FolderName = folderName,
            ImageType = imageType,
            Width = width,
            Height = height,
            Ratio = node.GetString("ratio", FormatRatio(width, height)),
            OutputFormat = LegacyEnumCodec.ParseOutputFormat(node.GetString("output_format", "jpg")),
            MaxFileKb = node.GetNullableInt32("max_file_kb"),
            MinFileKb = node.GetNullableInt32("min_file_kb"),
            QualityMin = qualityMin,
            QualityMax = qualityMax,
            RequireWhiteBackground = node.GetBoolean("require_white_bg"),
            AllowAlpha = node.GetBoolean("allow_alpha"),
            UseSubjectDetection = node.GetBoolean("use_subject_detection"),
            PreferPadding = node.GetBoolean("prefer_padding", true),
            FitMode = LegacyEnumCodec.ParseFitMode(node.GetString("fit_mode", "contain")),
            PaddingStrategy = LegacyEnumCodec.ParsePaddingStrategy(node.GetString("padding_strategy", "sampled_bg")),
            SafeCrop = node.GetBoolean("safe_crop", true),
            PreserveFullBody = node.GetBoolean("preserve_full_body"),
            PreserveGarmentShape = node.GetBoolean("preserve_garment_shape"),
            NamingTemplate = node.GetString("naming_template", defaults.Template),
            StartIndex = node.GetInt32("start_index", defaults.StartIndex),
            MinSourceWidth = node.GetInt32("min_source_width"),
            MinSourceHeight = node.GetInt32("min_source_height"),
            Notes = node.GetString("notes"),
            SortOrder = node.GetInt32("sort_order"),
        };
    }

    private static void MergeCatalog(JsonObject document, RuleCatalog catalog)
    {
        document["version"] = catalog.Version;
        var namingNode = document["naming_defaults"] as JsonObject ?? [];
        namingNode["template"] = catalog.NamingDefaults.Template;
        namingNode["start_index"] = catalog.NamingDefaults.StartIndex;
        document["naming_defaults"] = namingNode;

        var existingPlatforms = (document["platforms"] as JsonArray)?
            .OfType<JsonObject>()
            .Where(static item => !string.IsNullOrWhiteSpace(item.GetString("code")))
            .GroupBy(static item => item.GetString("code"), StringComparer.Ordinal)
            .ToDictionary(static group => group.Key, static group => group.First(), StringComparer.Ordinal)
            ?? new Dictionary<string, JsonObject>(StringComparer.Ordinal);

        var mergedPlatforms = new JsonArray();
        foreach (var platform in catalog.Platforms)
        {
            var platformNode = existingPlatforms.TryGetValue(platform.Code, out var existingPlatform)
                ? (JsonObject)existingPlatform.DeepClone()
                : [];

            platformNode["code"] = platform.Code;
            platformNode["name"] = platform.Name;
            platformNode["enabled"] = platform.Enabled;

            var existingRules = (platformNode["rules"] as JsonArray)?
                .OfType<JsonObject>()
                .GroupBy(node => StableRuleKey(platform.Code, node.GetString("image_type"), node.GetString("folder_name")), StringComparer.Ordinal)
                .ToDictionary(static group => group.Key, static group => group.First(), StringComparer.Ordinal)
                ?? new Dictionary<string, JsonObject>(StringComparer.Ordinal);

            var mergedRules = new JsonArray();
            foreach (var rule in platform.Rules)
            {
                var key = StableRuleKey(rule);
                var ruleNode = existingRules.TryGetValue(key, out var existingRule)
                    ? (JsonObject)existingRule.DeepClone()
                    : [];

                MergeRule(ruleNode, rule);
                mergedRules.Add(ruleNode);
            }

            platformNode["rules"] = mergedRules;
            mergedPlatforms.Add(platformNode);
        }

        document["platforms"] = mergedPlatforms;
    }

    private static void MergeRule(JsonObject node, ImageRule rule)
    {
        node["folder_name"] = rule.FolderName;
        node["image_type"] = rule.ImageType;
        node["enabled"] = rule.Enabled;
        node["width"] = rule.Width;
        node["height"] = rule.Height;
        node["ratio"] = string.IsNullOrWhiteSpace(rule.Ratio) ? FormatRatio(rule.Width, rule.Height) : rule.Ratio;
        node["output_format"] = rule.OutputFormat.ToLegacyValue();
        SetNullable(node, "max_file_kb", rule.MaxFileKb);
        SetNullable(node, "min_file_kb", rule.MinFileKb);
        node["quality_range"] = new JsonArray(rule.QualityMin, rule.QualityMax);
        node["require_white_bg"] = rule.RequireWhiteBackground;
        node["allow_alpha"] = rule.AllowAlpha;
        node["use_subject_detection"] = rule.UseSubjectDetection;
        node["prefer_padding"] = rule.PreferPadding;
        node["fit_mode"] = rule.FitMode.ToLegacyValue();
        node["padding_strategy"] = rule.PaddingStrategy.ToLegacyValue();
        node["safe_crop"] = rule.SafeCrop;
        node["preserve_full_body"] = rule.PreserveFullBody;
        node["preserve_garment_shape"] = rule.PreserveGarmentShape;
        node["naming_template"] = rule.NamingTemplate;
        node["start_index"] = rule.StartIndex;
        node["min_source_width"] = rule.MinSourceWidth;
        node["min_source_height"] = rule.MinSourceHeight;
        node["notes"] = rule.Notes;
        node["sort_order"] = rule.SortOrder;
    }

    private static JsonObject? FindRuleNode(JsonObject document, ImageRule rule)
    {
        if (document["platforms"] is not JsonArray platforms)
        {
            return null;
        }

        var platform = platforms
            .OfType<JsonObject>()
            .FirstOrDefault(item => string.Equals(item.GetString("code"), rule.PlatformCode, StringComparison.Ordinal));

        return (platform?["rules"] as JsonArray)?
            .OfType<JsonObject>()
            .FirstOrDefault(item => string.Equals(
                StableRuleKey(rule.PlatformCode, item.GetString("image_type"), item.GetString("folder_name")),
                StableRuleKey(rule),
                StringComparison.Ordinal));
    }

    private static (int Minimum, int Maximum) ReadQualityRange(JsonObject node)
    {
        if (node["quality_range"] is JsonArray { Count: >= 2 } quality)
        {
            var wrapper = new JsonObject
            {
                ["minimum"] = quality[0]?.DeepClone(),
                ["maximum"] = quality[1]?.DeepClone(),
            };
            return (wrapper.GetInt32("minimum", 72), wrapper.GetInt32("maximum", 95));
        }

        return (72, 95);
    }

    private static string RequireString(JsonObject node, string propertyName, string context)
    {
        var value = node.GetString(propertyName);
        return !string.IsNullOrWhiteSpace(value)
            ? value
            : throw new InvalidDataException($"{context} is missing required property '{propertyName}'.");
    }

    private static void SetNullable(JsonObject node, string propertyName, int? value) =>
        node[propertyName] = value.HasValue ? JsonValue.Create(value.Value) : null;

    private static string StableRuleKey(string platformCode, string imageType, string folderName) =>
        $"{platformCode}|{imageType}|{folderName}";

    private static string FormatRatio(int width, int height)
    {
        var divisor = GreatestCommonDivisor(width, height);
        return $"{width / divisor}:{height / divisor}";
    }

    private static int GreatestCommonDivisor(int left, int right)
    {
        left = Math.Abs(left);
        right = Math.Abs(right);
        while (right != 0)
        {
            (left, right) = (right, left % right);
        }

        return Math.Max(left, 1);
    }
}
