using System.Text.RegularExpressions;

namespace Fernlight.Core;

public enum SourceOrder { AddonOrder, Quality, Largest, Smallest }

public enum TagGroup { Quality, Picture, Kind, Addon }

/// <summary>A property of a source to filter by.</summary>
public sealed partial record SourceTag(TagGroup Group, string Name)
{
    // The order they are listed in. Add-ons follow in the order their sources arrive.
    private static readonly string[] Order = ["4K", "1440p", "1080p", "720p", "SD", "Dolby Vision", "HDR", "Direct", "Torrent", "Browser"];

    /// <summary>Add-ons describe their sources in free text, so quality is read from the name, the file name and the description.</summary>
    public static IReadOnlyList<SourceTag> Of(StreamSource source)
    {
        List<SourceTag> tags = [];
        var texts = ((string?[])[source.Name, source.FileName, source.Description]).OfType<string>().ToList();
        if (texts.Select(QualityOf).FirstOrDefault(q => q is not null) is { } quality) tags.Add(new(TagGroup.Quality, quality));
        if (texts.Any(DolbyVision().IsMatch)) tags.Add(new(TagGroup.Picture, "Dolby Vision"));
        if (texts.Any(Hdr().IsMatch)) tags.Add(new(TagGroup.Picture, "HDR"));
        if (source.Kind switch { SourceKind.Direct => "Direct", SourceKind.Torrent => "Torrent", SourceKind.External => "Browser", _ => null } is { } kind)
            tags.Add(new(TagGroup.Kind, kind));
        if (source.ReadyAt is { } service) tags.Add(new(TagGroup.Kind, service));
        tags.Add(new(TagGroup.Addon, source.AddonName));
        return tags;
    }

    /// <summary>How it is stored in the settings.</summary>
    public string Key => $"{Group}:{Name}";

    /// <summary>What to put on a source at a glance: its quality and picture.</summary>
    public bool IsBadge => Group is TagGroup.Quality or TagGroup.Picture;

    /// <summary>The higher the better. Zero if the add-on does not say.</summary>
    public static int Rank(IReadOnlyList<SourceTag> tags) =>
        tags.FirstOrDefault(t => t.Group == TagGroup.Quality)?.Name switch { "4K" => 5, "1440p" => 4, "1080p" => 3, "720p" => 2, "SD" => 1, _ => 0 };

    /// <summary>Whether the first source goes before the second. Equals keep the order in which they came.</summary>
    public static bool GoesBefore(SourceOrder order, (int Rank, long Size) one, (int Rank, long Size) other) => order switch
    {
        SourceOrder.Quality => (one.Rank, one.Size).CompareTo((other.Rank, other.Size)) > 0,
        SourceOrder.Largest => one.Size > other.Size,
        SourceOrder.Smallest => (one.Size > 0 ? one.Size : long.MaxValue) < (other.Size > 0 ? other.Size : long.MaxValue),
        _ => false,
    };

    /// <summary>The tags worth offering: those that some of the sources have and others do not.</summary>
    public static IReadOnlyList<(SourceTag Tag, int Count)> Useful(IReadOnlyList<IReadOnlyList<SourceTag>> sources) =>
    [
        .. sources.SelectMany(tags => tags).GroupBy(t => t)
            .Where(g => g.Count() < sources.Count)
            .OrderBy(g => g.Key.Group).ThenBy(g => Array.IndexOf(Order, g.Key.Name))
            .Select(g => (g.Key, g.Count())),
    ];

    /// <summary>Any of the chosen tags within a group will do, but every group with a choice has to fit.</summary>
    public static bool Fits(IReadOnlyList<SourceTag> tags, IReadOnlyCollection<SourceTag> chosen) =>
        chosen.GroupBy(c => c.Group).All(g => g.Any(tags.Contains));

    private static string? QualityOf(string text)
    {
        var match = Quality().Match(text);
        return !match.Success ? null : match.Groups[1].Success ? "4K" : match.Groups[2].Success ? "1440p"
            : match.Groups[3].Success ? "1080p" : match.Groups[4].Success ? "720p" : "SD";
    }

    [GeneratedRegex(@"(?<![a-z0-9])(?:(2160[pi]?|4k|uhd)|(1440p|2k)|(1080[pi]|fhd)|(720p)|(?:576|480|360|240)[pi]|sd)(?![a-z0-9])", RegexOptions.IgnoreCase | RegexOptions.CultureInvariant)]
    private static partial Regex Quality();

    [GeneratedRegex(@"(?<![a-z0-9])(?:dv|dovi|dolby[ ._-]?vision)(?![a-z0-9])", RegexOptions.IgnoreCase | RegexOptions.CultureInvariant)]
    private static partial Regex DolbyVision();

    [GeneratedRegex(@"(?<![a-z0-9])hdr(?:10)?\+?(?![a-z0-9])", RegexOptions.IgnoreCase | RegexOptions.CultureInvariant)]
    private static partial Regex Hdr();
}
