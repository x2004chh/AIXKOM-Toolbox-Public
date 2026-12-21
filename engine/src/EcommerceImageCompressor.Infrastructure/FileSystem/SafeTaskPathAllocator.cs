using EcommerceImageCompressor.Core.Domain;
using EcommerceImageCompressor.Core.Naming;

namespace EcommerceImageCompressor.Infrastructure.FileSystem;

/// <summary>
/// Assigns final Windows-safe output paths without replacing files that already
/// exist. Allocation happens immediately before generation so stale planner
/// snapshots cannot silently reset numbering to 01.
/// </summary>
public sealed class SafeTaskPathAllocator(
    SafeOutputPathPolicy pathPolicy,
    NamingPolicy namingPolicy)
{
    public IReadOnlyList<ScheduledTask> Allocate(
        string outputRoot,
        string sku,
        IReadOnlyList<ScheduledTask> tasks)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(outputRoot);
        ArgumentNullException.ThrowIfNull(tasks);

        var allocated = new List<ScheduledTask>(tasks.Count);
        var reserved = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        foreach (var task in tasks)
        {
            var index = Math.Max(task.Index, task.Rule.StartIndex);
            while (true)
            {
                var fileName = namingPolicy.BuildFilename(
                    task.Rule.NamingTemplate,
                    sku,
                    task.Rule,
                    task.Asset,
                    index);
                var path = pathPolicy.ResolveContainedPath(
                    outputRoot,
                    task.Rule.PlatformName,
                    sku,
                    task.Rule.FolderName,
                    fileName);

                if (File.Exists(path) || !reserved.Add(path))
                {
                    index++;
                    continue;
                }

                allocated.Add(task with { Index = index, OutputPath = path });
                break;
            }
        }

        return allocated;
    }
}
