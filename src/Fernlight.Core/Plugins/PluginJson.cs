using System.Text.Json;
using System.Text.Json.Serialization;

namespace Fernlight.Core;

[JsonSerializable(typeof(Dictionary<string, JsonElement>))]
[JsonSerializable(typeof(Dictionary<string, string>))]
[JsonSerializable(typeof(List<string>))]
[JsonSerializable(typeof(string))]
[JsonSerializable(typeof(int?))]
[JsonSerializable(typeof(bool))]
internal sealed partial class PluginJson : JsonSerializerContext
{
    public static JsonElement Of(string? value) => JsonSerializer.SerializeToElement(value, Default.String!);
    public static JsonElement Of(int? value) => JsonSerializer.SerializeToElement(value, Default.NullableInt32);
    public static JsonElement Of(bool value) => JsonSerializer.SerializeToElement(value, Default.Boolean);
}
