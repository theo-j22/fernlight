namespace Fernlight.Core;

public enum ArtworkShape { Poster, Square, Landscape }

/// <summary>A title as it appears in a catalogue row, search result or the library.</summary>
public sealed record MediaItem
{
    public required string Id { get; init; }
    public required string Type { get; init; }
    public required string Name { get; init; }
    public string? Poster { get; init; }
    public string? Background { get; init; }
    public string? Description { get; init; }
    public string? ReleaseInfo { get; init; }
    public string? Rating { get; init; }
    public ArtworkShape Shape { get; init; }

    public string Key => $"{Type}:{Id}";

    /// <summary>A single file, or a video of YouTube. Add-ons, trackers and the account know nothing about these.</summary>
    [System.Text.Json.Serialization.JsonIgnore]
    public bool IsLoose => Type is "file" or YouTube.ItemType;
}

public sealed record Episode
{
    public required string Id { get; init; }
    public required string Title { get; init; }
    public int? Season { get; init; }
    public int? Number { get; init; }
    public DateTimeOffset? Released { get; init; }
    public string? Thumbnail { get; init; }
    public string? Overview { get; init; }

    /// <summary>Sources some add-ons embed in the episode itself instead of serving separately.</summary>
    public IReadOnlyList<StreamSource> Streams { get; init; } = [];

    public bool IsReleased(DateTimeOffset now) => Released is null || Released <= now;

    public string Label => (Season, Number) switch
    {
        ({ } s, { } n) => $"S{s} E{n}",
        (null, { } n) => $"Episode {n}",
        _ => "",
    };
}

public sealed record MediaDetails
{
    public required MediaItem Item { get; init; }
    public string? Runtime { get; init; }
    /// <summary>A picture of the title's name.</summary>
    public string? Logo { get; init; }
    public string? DefaultVideoId { get; init; }
    /// <summary>Its number at TMDB, if the add-on says it.</summary>
    public string? TmdbId { get; init; }
    public IReadOnlyList<string> Genres { get; init; } = [];
    public IReadOnlyList<string> Directors { get; init; } = [];
    public IReadOnlyList<string> Cast { get; init; } = [];
    public IReadOnlyList<Episode> Episodes { get; init; } = [];
    public IReadOnlyList<Trailer> Trailers { get; init; } = [];

    /// <summary>Seasons in viewing order, with specials (season 0) last.</summary>
    public IReadOnlyList<int> Seasons =>
        [.. Episodes.Select(e => e.Season ?? 1).Distinct().OrderBy(s => s == 0 ? int.MaxValue : s)];
}

/// <summary>A trailer at YouTube.</summary>
public sealed record Trailer(string Name, string YouTubeId)
{
    public Uri Page => new($"https://www.youtube.com/watch?v={YouTubeId}");

    /// <summary>Anything else must not end up in an address.</summary>
    public static bool IsYouTubeId(string? id) => id is { Length: 11 } && id.All(c => char.IsAsciiLetterOrDigit(c) || c is '-' or '_');
}

public sealed record SubtitleTrack(string Url, string Language, string? Name = null);

public enum SourceKind
{
    /// <summary>An http(s) address the player can open.</summary>
    Direct,
    /// <summary>A page that belongs in the browser.</summary>
    External,
    Torrent,
    Usenet,
    YouTube,
    /// <summary>Anything else, such as a debrid reference that a client has to resolve first.</summary>
    Unsupported,
}

public sealed record StreamSource
{
    public required SourceKind Kind { get; init; }
    public required string AddonName { get; init; }
    public string? Name { get; init; }
    public string? Description { get; init; }
    public string? Url { get; init; }
    public TorrentLink? Torrent { get; init; }
    public string? FileName { get; init; }
    /// <summary>The add-on gives sources of the same release the same group, from one episode to the next.</summary>
    public string? Group { get; init; }
    public long? SizeBytes { get; init; }
    /// <summary>The debrid service that has this torrent ready.</summary>
    public string? ReadyAt { get; init; }
    /// <summary>The media server that has this file. Its address only works once the token has been added.</summary>
    public string? ServerId { get; init; }
    public IReadOnlyDictionary<string, string> RequestHeaders { get; set; } = new Dictionary<string, string>();
    public IReadOnlyList<SubtitleTrack> Subtitles { get; set; } = [];

    /// <summary>Headers other than the two that the bundled player can send.</summary>
    public bool NeedsUnsupportedHeaders => RequestHeaders.Keys.Any(k =>
        !k.Equals("User-Agent", StringComparison.OrdinalIgnoreCase) &&
        !k.Equals("Referer", StringComparison.OrdinalIgnoreCase));
}
