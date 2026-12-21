using System.Collections.Concurrent;
using EcommerceImageCompressor.Core.Abstractions;
using EcommerceImageCompressor.Core.Domain;

namespace EcommerceImageCompressor.Infrastructure.Generation;

public sealed class GenerationRunner(
    IImageRenderer renderer,
    ISubjectAnalyzer subjectAnalyzer,
    IOutputWriter outputWriter) : IProgressGenerationRunner
{
    public ValueTask<GenerationSummary> RunAsync(
        IReadOnlyList<ScheduledTask> tasks,
        CancellationToken cancellationToken = default) =>
        RunAsync(tasks, progress: null, cancellationToken);

    public async ValueTask<GenerationSummary> RunAsync(
        IReadOnlyList<ScheduledTask> tasks,
        IProgress<GeneratedArtifact>? progress,
        CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(tasks);
        if (tasks.Count == 0)
        {
            return new GenerationSummary();
        }

        var results = new ConcurrentDictionary<int, GeneratedArtifact>();
        var largestPixels = Math.Max(1L, tasks.Max(static task => task.Asset.Size.Pixels));
        var memoryBudget = Math.Max(1, (int)Math.Min(8L, 120_000_000L / largestPixels));
        var cpuBudget = Math.Max(1, Environment.ProcessorCount - 1);
        var workers = Math.Max(1, Math.Min(tasks.Count, Math.Min(memoryBudget, cpuBudget)));

        try
        {
            await Parallel.ForEachAsync(
                Enumerable.Range(0, tasks.Count),
                new ParallelOptions
                {
                    MaxDegreeOfParallelism = workers,
                    CancellationToken = cancellationToken,
                },
                async (index, token) =>
                {
                    var task = tasks[index];
                    try
                    {
                        token.ThrowIfCancellationRequested();
                        var analysis = task.Rule.UseSubjectDetection
                            ? await subjectAnalyzer.AnalyzeAsync(task.Asset.Path, token).ConfigureAwait(false)
                            : new SubjectAnalysis
                            {
                                ImageSize = task.Asset.Size,
                                SubjectBox = new IntRect(0, 0, task.Asset.Size.Width, task.Asset.Size.Height),
                                BackgroundColor = new RgbColor(255, 255, 255),
                            };

                        var plan = new ProcessPlan
                        {
                            Mode = task.Asset.ProcessingMode,
                            PaddingStrategy = task.Rule.PaddingStrategy,
                            Analysis = analysis,
                            Labels = BuildRatioLabels(task),
                        };
                        var rendered = await renderer.RenderAsync(
                            new RenderRequest(
                                task.Asset.Path,
                                task.Rule.Size,
                                plan,
                                task.Rule,
                                task.TargetFileKb,
                                task.CompressionOnly,
                                null,
                                task.UnifyRatio,
                                task.UnifyRatioLabel,
                                task.UnifyRatioStrategy,
                                task.CompressionWidth,
                                task.CompressionHeight),
                            token).ConfigureAwait(false);

                        token.ThrowIfCancellationRequested();
                        await outputWriter.WriteAsync(task.OutputPath, rendered.Data, token).ConfigureAwait(false);
                        var artifact = new GeneratedArtifact
                        {
                            Task = task,
                            Success = true,
                            OutputPath = task.OutputPath,
                            ProcessLabels = plan.Labels,
                            Warnings = [.. plan.Warnings, .. (rendered.Warnings ?? [])],
                            FileSizeKb = rendered.FileSizeKb,
                        };
                        results[index] = artifact;
                        progress?.Report(artifact);
                    }
                    catch (OperationCanceledException) when (token.IsCancellationRequested)
                    {
                        throw;
                    }
                    catch (Exception exception)
                    {
                        var artifact = new GeneratedArtifact
                        {
                            Task = task,
                            Success = false,
                            OutputPath = task.OutputPath,
                            ErrorMessage = exception.Message,
                        };
                        results[index] = artifact;
                        progress?.Report(artifact);
                    }
                }).ConfigureAwait(false);
        }
        catch (OperationCanceledException) when (cancellationToken.IsCancellationRequested)
        {
            for (var index = 0; index < tasks.Count; index++)
            {
                if (results.ContainsKey(index))
                {
                    continue;
                }

                var artifact = new GeneratedArtifact
                {
                    Task = tasks[index],
                    Success = false,
                    Canceled = true,
                    OutputPath = tasks[index].OutputPath,
                    ErrorMessage = "任务已取消。",
                };
                results[index] = artifact;
                progress?.Report(artifact);
            }
        }

        var artifacts = Enumerable.Range(0, tasks.Count)
            .Select(index => results[index])
            .ToArray();
        return new GenerationSummary
        {
            Total = artifacts.Length,
            Succeeded = artifacts.Count(static artifact => artifact.Success),
            Failed = artifacts.Count(static artifact => !artifact.Success && !artifact.Canceled),
            Canceled = artifacts.Count(static artifact => artifact.Canceled),
            Warnings = artifacts.Sum(static artifact => artifact.Warnings.Count),
            Artifacts = artifacts,
        };
    }

    private static IReadOnlyList<string> BuildRatioLabels(ScheduledTask task)
    {
        if (task.UnifyRatio is not > 0)
        {
            return [];
        }

        var label = string.IsNullOrWhiteSpace(task.UnifyRatioLabel)
            ? $"{task.UnifyRatio.Value:F2}:1"
            : task.UnifyRatioLabel;
        return [$"统一比例 {label}", "按比例裁剪", RatioStrategyLabel(task.UnifyRatioStrategy)];
    }

    private static string RatioStrategyLabel(RatioCropStrategy strategy) => strategy switch
    {
        RatioCropStrategy.TopCenter => "顶部居中",
        RatioCropStrategy.BottomCenter => "底部居中",
        RatioCropStrategy.CenterLeft => "中部居左",
        RatioCropStrategy.CenterRight => "中部居右",
        RatioCropStrategy.TopLeft => "左上区域",
        RatioCropStrategy.TopRight => "右上区域",
        RatioCropStrategy.BottomLeft => "左下区域",
        RatioCropStrategy.BottomRight => "右下区域",
        _ => "中部居中",
    };
}
