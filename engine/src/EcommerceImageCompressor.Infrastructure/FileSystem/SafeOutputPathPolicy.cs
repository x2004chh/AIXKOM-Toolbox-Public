using System.Text;

namespace EcommerceImageCompressor.Infrastructure.FileSystem;

/// <summary>
/// Produces Windows-safe output path components and guarantees that combined
/// paths remain lexically contained by the configured output root.
/// </summary>
public sealed class SafeOutputPathPolicy
{
    private static readonly HashSet<string> ReservedDeviceNames = BuildReservedDeviceNames();

    private static readonly HashSet<char> InvalidWindowsFileNameCharacters =
    [
        '"', '<', '>', '|', '\0', ':', '*', '?', '\\', '/',
    ];

    public string SanitizeSegment(string? value, string fallback = "_")
    {
        if (string.IsNullOrWhiteSpace(fallback))
        {
            throw new ArgumentException("Fallback cannot be empty.", nameof(fallback));
        }

        var source = (value ?? string.Empty).Normalize(NormalizationForm.FormC);
        var builder = new StringBuilder(source.Length);
        var previousWasReplacement = false;

        foreach (var character in source)
        {
            var invalid = character < ' ' || InvalidWindowsFileNameCharacters.Contains(character);
            if (invalid)
            {
                if (!previousWasReplacement)
                {
                    builder.Append('_');
                    previousWasReplacement = true;
                }

                continue;
            }

            builder.Append(character);
            previousWasReplacement = false;
        }

        var sanitized = builder.ToString().Trim().Trim('.', ' ');
        if (sanitized is "." or ".." || sanitized.Length == 0)
        {
            sanitized = fallback;
        }

        var deviceStem = Path.GetFileNameWithoutExtension(sanitized);
        if (ReservedDeviceNames.Contains(deviceStem))
        {
            sanitized = $"_{sanitized}";
        }

        return sanitized;
    }

    public string ResolveContainedPath(string outputRoot, params string?[] segments)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(outputRoot);
        ArgumentNullException.ThrowIfNull(segments);

        var root = Path.TrimEndingDirectorySeparator(Path.GetFullPath(outputRoot));
        var candidate = root;

        foreach (var segment in segments)
        {
            candidate = Path.Combine(candidate, SanitizeSegment(segment));
        }

        candidate = Path.GetFullPath(candidate);
        if (!IsContained(root, candidate))
        {
            throw new InvalidOperationException("Resolved output path escapes the configured output root.");
        }

        return candidate;
    }

    public bool IsContained(string outputRoot, string candidatePath)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(outputRoot);
        ArgumentException.ThrowIfNullOrWhiteSpace(candidatePath);

        var root = Path.TrimEndingDirectorySeparator(Path.GetFullPath(outputRoot));
        var candidate = Path.GetFullPath(candidatePath);

        if (string.Equals(root, candidate, StringComparison.OrdinalIgnoreCase))
        {
            return true;
        }

        var rootedPrefix = root + Path.DirectorySeparatorChar;
        return candidate.StartsWith(rootedPrefix, StringComparison.OrdinalIgnoreCase);
    }

    private static HashSet<string> BuildReservedDeviceNames()
    {
        var names = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            "CON",
            "PRN",
            "AUX",
            "NUL",
        };

        for (var index = 1; index <= 9; index++)
        {
            names.Add($"COM{index}");
            names.Add($"LPT{index}");
        }

        return names;
    }
}
