using System.Text.Json;
using System.Text.RegularExpressions;

namespace Fernlight.Core;

public sealed partial record Chapter(long StartMs, string Name)
{
    private const long LongestSkip = 6 * 60_000, LongestCredits = 15 * 60_000;

    /// <summary>Reads mpv's "chapter-list" property.</summary>
    public static IReadOnlyList<Chapter> Parse(string json)
    {
        using var document = JsonDocument.Parse(json);
        return [.. document.RootElement.EnumerateArray().Select((c, index) => new Chapter(
            c.TryGetProperty("time", out var time) ? (long)(time.GetDouble() * 1000) : 0,
            c.TryGetProperty("title", out var title) && title.GetString() is { Length: > 0 } name ? name : $"Chapter {index + 1}"))];
    }

    /// <summary>What can be skipped at this moment, going by the names that the video gives its chapters.</summary>
    /// <param name="durationMs">Where the last chapter ends. Without it that chapter cannot be skipped.</param>
    public static (string Label, long To)? Skip(IReadOnlyList<Chapter> chapters, long positionMs, long durationMs = 0)
    {
        for (var i = 0; i < chapters.Count; i++)
        {
            var last = i + 1 == chapters.Count;
            var (start, end) = (chapters[i].StartMs, last ? durationMs : chapters[i + 1].StartMs);
            if (positionMs < start || positionMs >= end) continue;
            var name = chapters[i].Name.Trim();
            // Credits can be long. An intro that long is a chapter with a misleading name.
            if (end - start > (Credits().IsMatch(name) ? LongestCredits : LongestSkip)) return null;
            return Intro().IsMatch(name) ? ("Skip intro", end) : Recap().IsMatch(name) ? ("Skip recap", end) : Credits().IsMatch(name) ? ("Skip credits", end) : null;
        }
        return null;
    }

    [GeneratedRegex(@"^(intro(duction)?|op(ening)?( credits| theme)? ?\d*(\s*[-:|(\u2013\u2014].*)?|title sequence|main titles?)$", RegexOptions.IgnoreCase)]
    private static partial Regex Intro();

    [GeneratedRegex(@"^(recap|previously( on.*)?)$", RegexOptions.IgnoreCase)]
    private static partial Regex Recap();

    [GeneratedRegex(@"^(outro|(ed|ending)( credits| theme)? ?\d*(\s*[-:|(\u2013\u2014].*)?|(end |closing )?credits)$", RegexOptions.IgnoreCase)]
    private static partial Regex Credits();
}
