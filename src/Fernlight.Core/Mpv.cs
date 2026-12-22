using System.Text.Json;

namespace Fernlight.Core;

/// <summary>One entry of mpv's track list.</summary>
public sealed record MpvTrack(int Id, bool IsAudio, bool IsExternal, bool Selected, string Name)
{
    /// <summary>Reads mpv's "track-list" property, keeping audio and subtitles.</summary>
    public static IReadOnlyList<MpvTrack> Parse(string json)
    {
        using var document = JsonDocument.Parse(json);
        return [.. document.RootElement.EnumerateArray()
            .Where(t => Text(t, "type") is "audio" or "sub")
            .Select(t =>
            {
                var id = t.GetProperty("id").GetInt32();
                var name = string.Join(" · ", ((string?[])[Text(t, "title"), Text(t, "lang"), Text(t, "codec")]).Where(s => !string.IsNullOrEmpty(s)));
                return new MpvTrack(id, Text(t, "type") == "audio", Flag(t, "external"), Flag(t, "selected"), name.Length > 0 ? name : $"Track {id}");
            })];

        static string? Text(JsonElement e, string name) => e.TryGetProperty(name, out var v) && v.ValueKind == JsonValueKind.String ? v.GetString() : null;
        static bool Flag(JsonElement e, string name) => e.TryGetProperty(name, out var v) && v.ValueKind == JsonValueKind.True;
    }
}
