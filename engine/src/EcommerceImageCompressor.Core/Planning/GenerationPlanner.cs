using EcommerceImageCompressor.Core.Abstractions;
using EcommerceImageCompressor.Core.Domain;
using EcommerceImageCompressor.Core.Naming;

namespace EcommerceImageCompressor.Core.Planning;

public sealed class GenerationPlanner(NamingPolicy namingPolicy) : IGenerationPlanner
{
    public GenerationPlan Plan(GenerationRequest request, IReadOnlySet<string>? existingOutputPaths = null)
    {
        ArgumentNullException.ThrowIfNull(request);

        var selectedPlatforms = request.SelectedPlatforms.ToHashSet(StringComparer.Ordinal);
        var rules = request.Rules
            .Where(rule => rule.Enabled && selectedPlatforms.Contains(rule.PlatformCode))
            .ToArray();
        var usableAssets = request.Assets.Where(asset => !string.IsNullOrEmpty(asset.AssignedType)).ToArray();
        var existing = existingOutputPaths is null
            ? new HashSet<string>(StringComparer.OrdinalIgnoreCase)
            : new HashSet<string>(existingOutputPaths, StringComparer.OrdinalIgnoreCase);
        var planned = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        var nextIndices = new Dictionary<(string PlatformCode, string FolderName), int>();
        var tasks = new List<ScheduledTask>();
        var warnings = new List<string>();

        foreach (var asset in usableAssets)
        {
            var matchedRules = request.DirectRuleMode
                ? rules
                : rules.Where(rule => ImageTypes.Matches(asset.AssignedType, rule.ImageType)).ToArray();

            if (matchedRules.Length == 0)
            {
                warnings.Add($"{Path.GetFileName(asset.Path)} 未找到与“{asset.AssignedType}”匹配的规则，已跳过");
                continue;
            }

            foreach (var rule in matchedRules)
            {
                if (!request.CompressionOnlyMode)
                {
                    tasks.Add(BuildTask(request, asset, rule, false, existing, planned, nextIndices));
                }

                if (!request.IncludeCompressionOnly && !request.CompressionOnlyMode)
                {
                    continue;
                }

                var effectiveLimit = request.TargetFileKb is null or 0 ? rule.MaxFileKb : request.TargetFileKb;
                if (effectiveLimit is null)
                {
                    warnings.Add($"{rule.PlatformName}/{rule.FolderName} 未设置文件大小上限，已跳过只压缩版");
                    continue;
                }

                var compressionRule = rule with { FolderName = $"{rule.FolderName}-只压缩" };
                tasks.Add(BuildTask(request, asset, compressionRule, true, existing, planned, nextIndices));
            }
        }

        return new GenerationPlan { Tasks = tasks, Warnings = warnings };
    }

    private ScheduledTask BuildTask(
        GenerationRequest request,
        ImageAsset asset,
        ImageRule rule,
        bool compressionOnly,
        IReadOnlySet<string> existing,
        ISet<string> planned,
        IDictionary<(string PlatformCode, string FolderName), int> nextIndices)
    {
        var key = (rule.PlatformCode, rule.FolderName);
        var nextIndex = nextIndices.TryGetValue(key, out var currentIndex) ? currentIndex : rule.StartIndex;
        var index = Math.Max(nextIndex, rule.StartIndex);
        var targetDirectory = Path.Combine(request.OutputRoot, rule.PlatformName, request.Sku, rule.FolderName);
        string outputPath;

        while (true)
        {
            var filename = namingPolicy.BuildFilename(rule.NamingTemplate, request.Sku, rule, asset, index);
            outputPath = Path.Combine(targetDirectory, filename);
            if (existing.Contains(outputPath) || planned.Contains(outputPath))
            {
                index++;
                continue;
            }

            break;
        }

        nextIndices[key] = index + 1;
        planned.Add(outputPath);
        return new ScheduledTask
        {
            Asset = asset,
            Rule = rule,
            OutputPath = outputPath,
            Index = index,
            TargetFileKb = request.TargetFileKb,
            CompressionOnly = compressionOnly,
            CompressionWidth = request.CompressionWidth,
            CompressionHeight = request.CompressionHeight,
            UnifyRatio = request.UnifyRatio,
            UnifyRatioLabel = request.UnifyRatioLabel,
            UnifyRatioStrategy = request.UnifyRatioStrategy,
        };
    }
}
