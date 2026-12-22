using System.Text.Json;
using System.Text.Json.Nodes;

namespace Fernlight.Core;

/// <summary>Where the titles of a folder come from: a catalogue of an add-on, or a list or search at TMDB.</summary>
public sealed record FolderSource
{
    /// <summary>addon, tmdb or trakt.</summary>
    public required string Provider { get; init; }
    public string? Title { get; init; }

    public string? AddonId { get; init; }
    public string? Type { get; init; }
    public string? CatalogId { get; init; }
    public string? Genre { get; init; }

    /// <summary>LIST, COLLECTION, COMPANY, NETWORK, DISCOVER, PERSON or DIRECTOR.</summary>
    public string? TmdbKind { get; init; }
    public string? TmdbId { get; init; }
    public bool IsSeries { get; init; }
    public string? TraktListId { get; init; }
    public string? SortBy { get; init; }
    public string? SortHow { get; init; }
    /// <summary>Conditions for a search, by the names that TMDB uses.</summary>
    public Dictionary<string, string> Filters { get; set; } = [];
}

public sealed record CollectionFolder
{
    public required string Id { get; init; }
    public required string Title { get; init; }
    public string? Cover { get; init; }
    public string? Emoji { get; init; }
    public ArtworkShape Shape { get; init; }
    public bool HideTitle { get; init; }
    public IReadOnlyList<FolderSource> Sources { get; set; } = [];
}

/// <summary>Folders of catalogues that the user has put together in Nuvio.</summary>
public sealed record MediaCollection
{
    public required string Id { get; init; }
    public required string Title { get; init; }
    public bool PinToTop { get; init; }
    public IReadOnlyList<CollectionFolder> Folders { get; set; } = [];

    /// <summary>Reads what the account has. Leaves out what it cannot understand.</summary>
    internal static IReadOnlyList<MediaCollection> Read(JsonNode? rows) =>
    [
        .. ConnectionService.Rows(rows).Take(1).SelectMany(r => r.List("collections_json"))
            .Where(c => c.Text("id") is not null)
            .Select(c => new MediaCollection
            {
                Id = c.Text("id")!, Title = c.Text("title") ?? "Collection", PinToTop = c.Is("pinToTop"),
                Folders = [.. c.List("folders").Where(f => f.Text("id") is not null).Select(Folder)],
            })
            .Where(c => c.Folders.Count > 0),
    ];

    private static CollectionFolder Folder(JsonElement folder)
    {
        var sources = folder.List("sources").Select(Source).ToList();
        // Older versions of Nuvio knew add-on catalogues only and kept them under another name.
        if (sources.Count == 0) sources = [.. folder.List("catalogSources").Select(Source)];
        return new CollectionFolder
        {
            Id = folder.Text("id")!, Title = folder.Text("title") ?? "", Cover = folder.Text("coverImageUrl"), Emoji = folder.Text("coverEmoji"),
            HideTitle = folder.Is("hideTitle"), Sources = sources,
            Shape = folder.Text("tileShape")?.ToLowerInvariant() switch
            {
                "landscape" or "wide" => ArtworkShape.Landscape,
                "square" => ArtworkShape.Square,
                _ => ArtworkShape.Poster,
            },
        };
    }

    private static FolderSource Source(JsonElement source)
    {
        var kind = source.Text("tmdbSourceType")?.ToUpperInvariant();
        var series = kind == "NETWORK" || source.Text("mediaType")?.ToLowerInvariant() is "tv" or "series";
        var genre = source.Text("genre")?.Trim();
        return new FolderSource
        {
            Provider = source.Text("provider")?.ToLowerInvariant() ?? "addon", Title = source.Text("title"),
            AddonId = source.Text("addonId"), Type = source.Text("type"), CatalogId = source.Text("catalogId"),
            Genre = genre is { Length: > 0 } && !genre.Equals("none", StringComparison.OrdinalIgnoreCase) ? genre : null,
            TmdbKind = kind, TmdbId = source.Text("tmdbId"), IsSeries = series, TraktListId = source.Text("traktListId"), SortBy = source.Text("sortBy"), SortHow = source.Text("sortHow")?.ToLowerInvariant(), Filters = Conditions(source.At("filters"), series),
        };
    }

    private static Dictionary<string, string> Conditions(JsonElement filters, bool series)
    {
        var released = series ? "first_air_date" : "primary_release_date";
        (string Name, string Query)[] names =
        [
            ("withGenres", "with_genres"), ("withoutGenres", "without_genres"), ("releaseDateGte", $"{released}.gte"), ("releaseDateLte", $"{released}.lte"),
            ("voteAverageGte", "vote_average.gte"), ("voteAverageLte", "vote_average.lte"), ("voteCountGte", "vote_count.gte"),
            ("withOriginalLanguage", "with_original_language"), ("withOriginCountry", "with_origin_country"), ("withKeywords", "with_keywords"),
            ("withoutKeywords", "without_keywords"), ("withCompanies", "with_companies"), ("withoutCompanies", "without_companies"), ("withNetworks", "with_networks"),
            ("year", series ? "first_air_date_year" : "year"), ("withWatchProviders", "with_watch_providers"), ("withoutWatchProviders", "without_watch_providers"),
        ];
        var found = new Dictionary<string, string>();
        foreach (var (name, query) in names)
            if (filters.Text(name) is { } value) found[query] = value;
        if (found.ContainsKey("with_watch_providers") || found.ContainsKey("without_watch_providers")) found["watch_region"] = filters.Text("watchRegion") ?? "US";
        return found;
    }
}
