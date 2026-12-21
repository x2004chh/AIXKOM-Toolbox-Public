using System.Text.Encodings.Web;
using System.Text.Json;
using System.Text.Json.Nodes;

namespace EcommerceImageCompressor.Infrastructure.Persistence;

internal static class JsonPersistence
{
    public static readonly JsonSerializerOptions SerializerOptions = new()
    {
        Encoder = JavaScriptEncoder.UnsafeRelaxedJsonEscaping,
        WriteIndented = true,
    };

    public static JsonObject ParseObject(ReadOnlySpan<byte> utf8, string sourceDescription)
    {
        try
        {
            return JsonNode.Parse(
                    utf8,
                    nodeOptions: null,
                    documentOptions: new JsonDocumentOptions
                    {
                        AllowTrailingCommas = true,
                        CommentHandling = JsonCommentHandling.Skip,
                    })
                as JsonObject
                ?? throw new InvalidDataException($"{sourceDescription} must contain a JSON object at its root.");
        }
        catch (JsonException exception)
        {
            throw new InvalidDataException($"{sourceDescription} contains invalid JSON.", exception);
        }
    }

    public static byte[] Serialize(JsonNode node) => JsonSerializer.SerializeToUtf8Bytes(node, SerializerOptions);

    public static string GetString(this JsonObject value, string propertyName, string fallback = "")
    {
        if (value[propertyName] is JsonValue property && property.TryGetValue<string>(out var result))
        {
            return result;
        }

        return fallback;
    }

    public static int GetInt32(this JsonObject value, string propertyName, int fallback = 0)
    {
        if (value[propertyName] is not JsonValue property)
        {
            return fallback;
        }

        if (property.TryGetValue<int>(out var integer))
        {
            return integer;
        }

        if (property.TryGetValue<long>(out var longInteger) && longInteger is >= int.MinValue and <= int.MaxValue)
        {
            return (int)longInteger;
        }

        if (property.TryGetValue<string>(out var text) && int.TryParse(text, out integer))
        {
            return integer;
        }

        return fallback;
    }

    public static int? GetNullableInt32(this JsonObject value, string propertyName)
    {
        if (!value.ContainsKey(propertyName) || value[propertyName] is null)
        {
            return null;
        }

        return value.GetInt32(propertyName, int.MinValue) is var parsed && parsed != int.MinValue
            ? parsed
            : null;
    }

    public static bool GetBoolean(this JsonObject value, string propertyName, bool fallback = false)
    {
        if (value[propertyName] is not JsonValue property)
        {
            return fallback;
        }

        if (property.TryGetValue<bool>(out var boolean))
        {
            return boolean;
        }

        if (property.TryGetValue<string>(out var text) && bool.TryParse(text, out boolean))
        {
            return boolean;
        }

        return fallback;
    }
}
