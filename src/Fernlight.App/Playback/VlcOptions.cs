namespace Fernlight.App.Playback;

internal static class VlcOptions
{
    /// <summary>Adds the two request headers that LibVLC can send.</summary>
    public static string[] Of(IReadOnlyDictionary<string, string> headers, params IEnumerable<string> others)
    {
        List<string> options = [.. others];
        if (headers.TryGetValue("User-Agent", out var agent)) options.Add($":http-user-agent={agent}");
        if (headers.TryGetValue("Referer", out var referrer)) options.Add($":http-referrer={referrer}");
        return [.. options];
    }
}
