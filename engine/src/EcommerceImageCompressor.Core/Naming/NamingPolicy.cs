using System.Globalization;
using System.Text;
using System.Text.RegularExpressions;
using EcommerceImageCompressor.Core.Domain;

namespace EcommerceImageCompressor.Core.Naming;

public sealed partial class NamingPolicy
{
    [GeneratedRegex("[\\\\/:*?\"<>|]+", RegexOptions.CultureInvariant)]
    private static partial Regex InvalidFilenameCharacters();

    public string SanitizeComponent(string? value)
    {
        var cleaned = InvalidFilenameCharacters().Replace(value?.Trim() ?? string.Empty, "_");
        return string.IsNullOrEmpty(cleaned) ? "untitled" : cleaned;
    }

    public string BuildFilename(
        string template,
        string sku,
        ImageRule rule,
        ImageAsset asset,
        int index)
    {
        ArgumentNullException.ThrowIfNull(template);
        ArgumentNullException.ThrowIfNull(rule);
        ArgumentNullException.ThrowIfNull(asset);

        var values = new Dictionary<string, object>(StringComparer.Ordinal)
        {
            ["sku"] = SanitizeComponent(sku),
            ["platform"] = SanitizeComponent(rule.PlatformName),
            ["folder"] = SanitizeComponent(rule.FolderName),
            ["type"] = SanitizeComponent(rule.ImageType),
            ["index"] = index,
            ["ext"] = rule.OutputFormat.ToLegacyValue(),
            ["original_name"] = SanitizeComponent(Path.GetFileNameWithoutExtension(asset.Path)),
        };

        var result = ExpandTemplate(template, values);
        return InvalidFilenameCharacters().Replace(result, "_");
    }

    private static string ExpandTemplate(string template, IReadOnlyDictionary<string, object> values)
    {
        var output = new StringBuilder(template.Length + 16);
        for (var position = 0; position < template.Length; position++)
        {
            var current = template[position];
            if (current == '{' && position + 1 < template.Length && template[position + 1] == '{')
            {
                output.Append('{');
                position++;
                continue;
            }

            if (current == '}' && position + 1 < template.Length && template[position + 1] == '}')
            {
                output.Append('}');
                position++;
                continue;
            }

            if (current != '{')
            {
                if (current == '}')
                {
                    throw new FormatException("Unexpected '}' in naming template.");
                }

                output.Append(current);
                continue;
            }

            var end = template.IndexOf('}', position + 1);
            if (end < 0)
            {
                throw new FormatException("Unclosed placeholder in naming template.");
            }

            var token = template[(position + 1)..end];
            var separator = token.IndexOf(':');
            var name = separator < 0 ? token : token[..separator];
            var format = separator < 0 ? null : token[(separator + 1)..];
            if (!values.TryGetValue(name, out var value))
            {
                throw new FormatException($"Unknown naming placeholder: {name}");
            }

            output.Append(FormatValue(value, format));
            position = end;
        }

        return output.ToString();
    }

    private static string FormatValue(object value, string? format)
    {
        if (value is int number && !string.IsNullOrEmpty(format))
        {
            var match = Regex.Match(format, "^0(?<width>[0-9]+)d$", RegexOptions.CultureInvariant);
            if (match.Success && int.TryParse(match.Groups["width"].Value, out var width))
            {
                return number.ToString($"D{width}", CultureInfo.InvariantCulture);
            }
        }

        return value is IFormattable formattable
            ? formattable.ToString(format, CultureInfo.InvariantCulture) ?? string.Empty
            : value.ToString() ?? string.Empty;
    }
}
