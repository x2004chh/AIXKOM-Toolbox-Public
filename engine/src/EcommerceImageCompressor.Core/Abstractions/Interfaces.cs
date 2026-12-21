using EcommerceImageCompressor.Core.Domain;

namespace EcommerceImageCompressor.Core.Abstractions;

public interface IRuleStore
{
    ValueTask<RuleCatalog> LoadAsync(CancellationToken cancellationToken = default);

    ValueTask SaveAsync(RuleCatalog catalog, CancellationToken cancellationToken = default);
}

public interface IEditableRuleStore : IRuleStore
{
    ValueTask<ImageRule> UpdateDimensionsAsync(
        string stableRuleKey,
        int width,
        int height,
        CancellationToken cancellationToken = default);
}

public interface ISettingsStore
{
    ValueTask<AppSettings> LoadAsync(CancellationToken cancellationToken = default);

    ValueTask SaveAsync(AppSettings settings, CancellationToken cancellationToken = default);
}

public interface IImageInspector
{
    ValueTask<ImageMetadata> InspectAsync(string sourcePath, CancellationToken cancellationToken = default);
}

public interface ISubjectAnalyzer
{
    ValueTask<SubjectAnalysis> AnalyzeAsync(string sourcePath, CancellationToken cancellationToken = default);
}

public interface IImageRenderer
{
    ValueTask<RenderedImage> RenderAsync(RenderRequest request, CancellationToken cancellationToken = default);
}

public interface IGenerationPlanner
{
    GenerationPlan Plan(GenerationRequest request, IReadOnlySet<string>? existingOutputPaths = null);
}

public interface IGenerationRunner
{
    ValueTask<GenerationSummary> RunAsync(
        IReadOnlyList<ScheduledTask> tasks,
        CancellationToken cancellationToken = default);
}

public interface IProgressGenerationRunner : IGenerationRunner
{
    ValueTask<GenerationSummary> RunAsync(
        IReadOnlyList<ScheduledTask> tasks,
        IProgress<GeneratedArtifact>? progress,
        CancellationToken cancellationToken = default);
}

public interface IOutputWriter
{
    ValueTask WriteAsync(
        string outputPath,
        ReadOnlyMemory<byte> data,
        CancellationToken cancellationToken = default);
}
