using System.Globalization;
using System.Net;
using System.Text.Json;

namespace Fernlight.Core;

/// <summary>A part of a video that can be skipped. Without an end it lasts until the video does.</summary>
public sealed record SkipPart(string Label, long From, long? To)
{
    public static (string Label, long To)? At(IReadOnlyList<SkipPart> parts, long positionMs, long durationMs) =>
        parts.FirstOrDefault(p => positionMs >= p.From && positionMs < (p.To ?? durationMs)) is { } part ? (part.Label, part.To ?? durationMs) : null;
}

/// <summary>Times of intros, recaps and credits that people have contributed to introdb.app. It learns which episode is asked for.</summary>
public sealed class SkipTimes(HttpClient http)
{
    private const string Api = "https://api.introdb.app/segments";

    /// <summary>Empty if nobody has contributed any, or the service is away.</summary>
    public async Task<IReadOnlyList<SkipPart>> GetAsync(PlaybackTarget target, CancellationToken ct)
    {
        var id = ((string[])[target.Item.Id, target.VideoId]).Select(i => i.Split(':')[0]).FirstOrDefault(i => i.StartsWith("tt", StringComparison.Ordinal));
        if (id is null) return [];
        var which = target.Episode is null ? "is_movie=true" : target.Episode is { Season: { } s, Number: { } n } ? $"season={s}&episode={n}" : null;
        if (which is null) return [];
        try
        {
            var (status, body) = await ServiceHttp.SendAsync(http, "IntroDB", new HttpRequestMessage(HttpMethod.Get, $"{Api}?imdb_id={Uri.EscapeDataString(id)}&{which}"), ct).ConfigureAwait(false);
            return status == HttpStatusCode.OK ? Read(body) : [];
        }
        catch (ServiceException) { return []; }
    }

    internal static IReadOnlyList<SkipPart> Read(JsonElement body)
    {
        List<SkipPart> parts = [];
        foreach (var (name, label) in ((string, string)[])[("recap", "Skip recap"), ("intro", "Skip intro"), ("outro", "Skip credits")])
        {
            var part = body.At(name);
            var (from, to) = (Time(part, "start"), Time(part, "end"));
            if ((from is null && to is null) || to <= (from ?? 0)) continue;
            // Only credits run until the end.
            if (to is null && name != "outro") continue;
            parts.Add(new SkipPart(label, from ?? 0, to));
        }
        return parts;
    }

    private static long? Time(JsonElement part, string name) => (long?)(part.Number($"{name}_ms") ?? part.Number($"{name}_sec") * 1000);
}

public sealed record Score(string Site, string Value);

/// <summary>Ratings from several sites, with the user's MDBList key.</summary>
public sealed class Ratings(HttpClient http, Func<Connections> connections, Func<IReadOnlyList<string>>? order = null)
{
    private static readonly (string Source, string Site, Func<double, string> Show)[] Sites =
    [
        ("imdb", "IMDb", v => Text(v, "0.0")), ("tomatoes", "Rotten Tomatoes", v => $"{Text(v, "0")}%"), ("popcorn", "Audience", v => $"{Text(v, "0")}%"),
        ("metacritic", "Metacritic", v => Text(v, "0")), ("letterboxd", "Letterboxd", v => $"{Text(v, "0.0")}/5"), ("trakt", "Trakt", v => $"{Text(v, "0")}%"),
        ("tmdb", "TMDB", v => $"{Text(v, "0")}%"), ("myanimelist", "MyAnimeList", v => Text(v, "0.0")),
    ];

    public async Task<IReadOnlyList<Score>> GetAsync(MediaItem item, CancellationToken ct)
    {
        if (connections().Key("mdblist") is not { } key || !item.Id.StartsWith("tt", StringComparison.Ordinal) || item.Type is not ("movie" or "series")) return [];
        try
        {
            var url = $"https://api.mdblist.com/imdb/{(item.Type == "movie" ? "movie" : "show")}/{Uri.EscapeDataString(item.Id.Split(':')[0])}/?apikey={Uri.EscapeDataString(key)}";
            return Read(await ServiceHttp.ReadAsync(http, "MDBList", new HttpRequestMessage(HttpMethod.Get, url), ct).ConfigureAwait(false), order?.Invoke() ?? []);
        }
        catch (ServiceException) { return []; }
    }

    /// <summary>The sites that can be shown, by MDBList's name for them.</summary>
    public static IReadOnlyList<(string Source, string Site)> Known { get; } = [.. Sites.Select(s => (s.Source, s.Site))];

    internal static IReadOnlyList<Score> Read(JsonElement body, IReadOnlyList<string>? order = null)
    {
        var sites = order is { Count: > 0 } ? order.Select(o => Sites.FirstOrDefault(s => s.Source == o)).Where(s => s.Source is not null) : Sites;
        var values = body.List("ratings").Where(r => r.Text("source") is not null && r.Number("value") is > 0)
            .GroupBy(r => r.Text("source")!).ToDictionary(g => g.Key, g => g.First().Number("value")!.Value);
        return [.. sites.Where(s => values.ContainsKey(s.Source)).Select(s => new Score(s.Site, s.Show(values[s.Source])))];
    }

    private static string Text(double value, string format) => value.ToString(format, CultureInfo.InvariantCulture);
}

public sealed record Person(string Name, string? Role, string? Picture)
{
    /// <summary>Their number at TMDB.</summary>
    public string? Id { get; init; }
}

public sealed record Biography(string Name, string? Picture, string? Text, DateOnly? Born, DateOnly? Died, string? Birthplace);

public sealed record MoreDetails(string? AgeRating, string? Tagline, IReadOnlyList<Person> Cast, IReadOnlyList<MediaItem> Similar, IReadOnlyList<Trailer> Trailers);

/// <summary>Cast pictures, age rating and similar titles from TMDB, with the user's key.</summary>
public sealed class Tmdb(HttpClient http, Func<Connections> connections)
{
    private const string Api = "https://api.themoviedb.org/3", Pictures = "https://image.tmdb.org/t/p";
    private const int SimilarLimit = 16;

    public async Task<MoreDetails?> GetAsync(MediaItem item, CancellationToken ct)
    {
        if (connections().Key("tmdb") is null || item.Type is not ("movie" or "series")) return null;
        var kind = item.Type == "movie" ? "movie" : "tv";
        try
        {
            if (await IdAsync(item.Id, kind, ct).ConfigureAwait(false) is not { } id) return null;
            var extra = kind == "movie" ? "credits,recommendations,release_dates,videos" : "aggregate_credits,recommendations,content_ratings,videos";
            var body = await ReadAsync($"/{kind}/{id}?append_to_response={extra}", ct).ConfigureAwait(false);
            var similar = await Task.WhenAll(body.At("recommendations").List("results").Take(SimilarLimit).Select(r => ItemAsync(r, kind, ct))).ConfigureAwait(false);
            return new MoreDetails(Age(body, RegionInfo.CurrentRegion.TwoLetterISORegionName), body.Text("tagline"), Cast(body), [.. similar.OfType<MediaItem>()], Trailers(body));
        }
        catch (ServiceException) { return null; }
    }

    /// <summary>One page of a list, a film series, someone's work or a search. The first page is 0.</summary>
    /// <exception cref="ServiceException"/>
    public async Task<CatalogResult> GetFolderAsync(FolderSource source, int page, CancellationToken ct)
    {
        var kind = source.IsSeries ? "tv" : "movie";
        var id = Uri.EscapeDataString(source.TmdbId ?? "");
        if (id.Length == 0 && source.TmdbKind is not (null or "DISCOVER")) throw new ServiceException("This list is not complete. Check it in Nuvio.");
        IEnumerable<JsonElement> results;
        var pages = 1d;
        switch (source.TmdbKind)
        {
            case "LIST":
                var list = await ReadAsync($"/list/{id}?page={page + 1}", ct).ConfigureAwait(false);
                (results, pages) = (list.List("items"), list.Number("total_pages") ?? 1);
                break;
            case "COLLECTION":
                (results, kind) = ((await ReadAsync($"/collection/{id}", ct).ConfigureAwait(false)).List("parts"), "movie");
                break;
            case "PERSON" or "DIRECTOR":
                var work = await ReadAsync($"/person/{id}/combined_credits", ct).ConfigureAwait(false);
                results = (source.TmdbKind == "PERSON" ? work.List("cast") : work.List("crew").Where(c => c.Text("job") == "Director")).Where(c => c.Text("media_type") == kind);
                break;
            default:
                var query = new Dictionary<string, string>(source.Filters) { ["page"] = $"{page + 1}", ["sort_by"] = SearchOrder(source) };
                if (source.TmdbKind == "COMPANY") query["with_companies"] = id;
                if (source.TmdbKind == "NETWORK") query["with_networks"] = id;
                var search = await ReadAsync($"/discover/{kind}?{string.Join('&', query.Select(q => $"{q.Key}={Uri.EscapeDataString(q.Value)}"))}", ct).ConfigureAwait(false);
                (results, pages) = (search.List("results"), search.Number("total_pages") ?? 1);
                break;
        }

        // Long filmographies come in one piece, and every title needs a request of its own.
        var sorted = Sort(results, source.SortBy).DistinctBy(r => r.Text("id")).ToList();
        var inOnePiece = source.TmdbKind is "COLLECTION" or "PERSON" or "DIRECTOR";
        var part = inOnePiece ? sorted.Skip(page * FolderPage).Take(FolderPage) : sorted;
        var more = inOnePiece ? sorted.Count > (page + 1) * FolderPage : page + 1 < pages;
        var items = await Task.WhenAll(part.Select(r => ItemAsync(r, r.Text("media_type") is "tv" or "movie" ? r.Text("media_type")! : kind, ct))).ConfigureAwait(false);
        return new CatalogResult([.. items.OfType<MediaItem>()], more ? page + 1 : null);
    }

    private const int FolderPage = 20;

    private static string SearchOrder(FolderSource source) => source.SortBy switch
    {
        "vote_average.desc" or "vote_count.desc" => source.SortBy,
        "primary_release_date.desc" or "first_air_date.desc" => source.IsSeries ? "first_air_date.desc" : "primary_release_date.desc",
        _ => "popularity.desc",
    };

    private static IEnumerable<JsonElement> Sort(IEnumerable<JsonElement> results, string? by) => by switch
    {
        "vote_average.desc" => results.OrderByDescending(r => r.Number("vote_average") ?? 0),
        "vote_count.desc" => results.OrderByDescending(r => r.Number("vote_count") ?? 0),
        "primary_release_date.desc" or "first_air_date.desc" => results.OrderByDescending(r => r.Text("release_date") ?? r.Text("first_air_date") ?? "", StringComparer.Ordinal),
        _ => results,
    };

    /// <summary>A title's number at TMDB, or null if it is not known or TMDB is not connected.</summary>
    public async Task<string?> FindIdAsync(MediaItem item, CancellationToken ct)
    {
        try { return await IdAsync(item.Id, item.Type == "movie" ? "movie" : "tv", ct).ConfigureAwait(false); }
        catch (ServiceException) { return null; }
    }

    private async Task<string?> IdAsync(string id, string kind, CancellationToken ct)
    {
        var parts = id.Split(':');
        if (parts is ["tmdb", var known, ..]) return known.All(char.IsAsciiDigit) ? known : null;
        if (!parts[0].StartsWith("tt", StringComparison.Ordinal)) return null;
        var found = await ReadAsync($"/find/{Uri.EscapeDataString(parts[0])}?external_source=imdb_id", ct).ConfigureAwait(false);
        return found.List($"{kind}_results").FirstOrDefault().Text("id");
    }

    /// <summary>Add-ons know titles by their IMDb id, which TMDB gives separately.</summary>
    private async Task<MediaItem?> ItemAsync(JsonElement result, string kind, CancellationToken ct)
    {
        if (result.Text("id") is not { } id || (result.Text("title") ?? result.Text("name")) is not { } name || result.Text("poster_path") is not { } poster) return null;
        try
        {
            if ((await ReadAsync($"/{kind}/{id}/external_ids", ct).ConfigureAwait(false)).Text("imdb_id") is not { } imdb) return null;
            return new MediaItem
            {
                Id = imdb, Type = kind == "movie" ? "movie" : "series", Name = name, Poster = $"{Pictures}/w342{poster}",
                Background = result.Text("backdrop_path") is { } wide ? $"{Pictures}/w1280{wide}" : null, Description = result.Text("overview"),
                ReleaseInfo = (result.Text("release_date") ?? result.Text("first_air_date"))?.Split('-')[0],
            };
        }
        catch (ServiceException) { return null; }
    }

    /// <summary>Official trailers first, then teasers.</summary>
    internal static IReadOnlyList<Trailer> Trailers(JsonElement body) =>
    [
        .. body.At("videos").List("results").Where(v => v.Text("site") == "YouTube" && v.Text("type") is "Trailer" or "Teaser" && Trailer.IsYouTubeId(v.Text("key")))
            .OrderBy(v => v.Text("type") == "Trailer" ? 0 : 1).ThenBy(v => v.At("official").ValueKind == JsonValueKind.True ? 0 : 1)
            .Take(6).Select(v => new Trailer(v.Text("name") ?? "Trailer", v.Text("key")!)),
    ];

    /// <summary>The episodes of a season and the one after it, as far as they have a date.</summary>
    /// <exception cref="ServiceException"/>
    public async Task<IReadOnlyList<Episode>> GetEpisodesAsync(MediaItem item, int season, CancellationToken ct)
    {
        if (connections().Key("tmdb") is null || await IdAsync(item.Id, "tv", ct).ConfigureAwait(false) is not { } id) return [];
        var show = await ReadAsync($"/tv/{id}", ct).ConfigureAwait(false);
        var seasons = show.List("seasons").Select(s => (int?)s.Number("season_number")).Where(n => n > 0 && (n == season || n == season + 1));
        var answers = await Task.WhenAll(seasons.Select(n => ReadAsync($"/tv/{id}/season/{n}", ct))).ConfigureAwait(false);
        return [.. answers.SelectMany(a => a.List("episodes")).Select(e => UpcomingEpisodes.Read(e, "season_number", "episode_number", "name", "air_date", "overview",
            e.Text("still_path") is { } still ? $"{Pictures}/w300{still}" : null)).OfType<Episode>()];
    }

    /// <summary>Who someone in the cast is.</summary>
    /// <exception cref="ServiceException"/>
    public async Task<Biography> GetPersonAsync(string id, CancellationToken ct)
    {
        var body = await ReadAsync($"/person/{Uri.EscapeDataString(id)}", ct).ConfigureAwait(false);
        return new Biography(body.Text("name") ?? "", body.Text("profile_path") is { } picture ? $"{Pictures}/h632{picture}" : null, body.Text("biography"),
            Day("birthday"), Day("deathday"), body.Text("place_of_birth"));

        DateOnly? Day(string name) => DateOnly.TryParseExact(body.Text(name), "yyyy-MM-dd", out var day) ? day : null;
    }

    internal static IReadOnlyList<Person> Cast(JsonElement body) =>
    [
        .. body.At("credits").List("cast").Concat(body.At("aggregate_credits").List("cast")).Where(p => p.Text("name") is not null).Take(20)
            .Select(p => new Person(p.Text("name")!, p.Text("character") ?? p.List("roles").FirstOrDefault().Text("character"), p.Text("profile_path") is { } picture ? $"{Pictures}/w185{picture}" : null) { Id = p.Text("id") }),
    ];

    /// <summary>In the user's own country, or else in the United States, which has one for almost everything.</summary>
    internal static string? Age(JsonElement body, string region)
    {
        var countries = body.At("release_dates").List("results").Concat(body.At("content_ratings").List("results")).ToList();
        return Find(region) ?? Find("US");

        string? Find(string country)
        {
            var entry = countries.Find(c => c.Text("iso_3166_1") == country);
            return entry.Text("rating") ?? entry.List("release_dates").Select(d => d.Text("certification")).FirstOrDefault(c => c is not null);
        }
    }

    private Task<JsonElement> ReadAsync(string pathAndQuery, CancellationToken ct)
    {
        var key = connections().Key("tmdb") ?? throw new ServiceException("TMDB is not connected.");
        var url = $"{Api}{pathAndQuery}{(pathAndQuery.Contains('?') ? '&' : '?')}api_key={Uri.EscapeDataString(key)}";
        return ServiceHttp.ReadAsync(http, "TMDB", new HttpRequestMessage(HttpMethod.Get, url), ct);
    }
}
