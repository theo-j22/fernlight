using System.Globalization;
using System.Text.Json;

namespace Fernlight.Core;

/// <summary>Episodes that are still to come, and who says so.</summary>
public sealed record Upcoming(IReadOnlyList<Episode> Episodes, string Source, Uri? Page);

/// <summary>
/// Looks up the episodes that an add-on does not list yet: at TMDB or Trakt if they are connected, or else at TVmaze,
/// which needs no account.
/// </summary>
public sealed class UpcomingEpisodes(HttpClient http, Tmdb tmdb, TraktClient trakt, TimeProvider? time = null)
{
    /// <summary>Services count some series in another way than add-ons do. A number far beyond the last one says so.</summary>
    private const int MaxGap = 30;
    private readonly TimeProvider _time = time ?? TimeProvider.System;

    /// <summary>Null if there is nothing to add.</summary>
    public async Task<Upcoming?> GetAsync(MediaItem item, IReadOnlyList<Episode> known, CancellationToken ct)
    {
        if (item.Type != "series") return null;
        var last = Last(known).Season;
        foreach (var ask in (Func<Task<Upcoming?>>[])
        [
            async () => new Upcoming(await tmdb.GetEpisodesAsync(item, last, ct).ConfigureAwait(false), "TMDB", null),
            async () => new Upcoming(await trakt.GetEpisodesAsync(item, ct).ConfigureAwait(false), "Trakt", null),
            () => AskTvMazeAsync(item, ct),
        ])
        {
            try
            {
                if (await ask().ConfigureAwait(false) is { } found && Missing(item, known, found.Episodes, _time.GetUtcNow()) is { Count: > 0 } missing) return found with { Episodes = missing };
            }
            catch (ServiceException) { } // Another one may know.
        }
        return null;
    }

    /// <summary>The episodes of the add-on with those that are still to come, in order. A date takes the place of a missing one.</summary>
    public static IReadOnlyList<Episode> Merge(IReadOnlyList<Episode> known, IReadOnlyList<Episode> coming) =>
    [
        .. known.Select(e => e.Released is null && coming.FirstOrDefault(c => Number(c) == Number(e)) is { } dated ? e with { Released = dated.Released } : e)
            .Concat(coming.Where(c => !known.Any(e => Number(e) == Number(c))))
            .OrderBy(e => e.Season ?? 1).ThenBy(e => e.Number ?? int.MaxValue),
    ];

    internal static IReadOnlyList<Episode> Missing(MediaItem item, IReadOnlyList<Episode> known, IReadOnlyList<Episode> found, DateTimeOffset now)
    {
        var listed = known.Where(e => e.Released is not null || e.Number is null).Select(Number).ToHashSet();
        var undated = known.Where(e => e.Released is null).Select(Number).ToHashSet();
        var last = Last(known);
        List<Episode> missing = [];
        foreach (var episode in found.Where(e => e.Season > 0 && e.Number > 0 && e.Released > now).DistinctBy(Number).OrderBy(Number))
        {
            var (season, number) = Number(episode);
            if (listed.Contains((season, number))) continue;
            if (!undated.Contains((season, number)))
            {
                if ((season, number).CompareTo(last) <= 0) continue;
                if (season > last.Season + 1 || number > (season == last.Season ? last.Number : 0) + MaxGap) continue;
                last = (season, number);
            }
            missing.Add(episode with { Id = $"{item.Id}:{season}:{number}" });
        }
        return missing;
    }

    private static (int Season, int Number) Number(Episode episode) => (episode.Season ?? 1, episode.Number ?? 0);

    /// <summary>Nothing at all counts as the end of a season 0, so that a series can begin.</summary>
    private static (int Season, int Number) Last(IReadOnlyList<Episode> known) => known.Select(Number).Where(n => n.Season > 0).DefaultIfEmpty().Max();

    private async Task<Upcoming?> AskTvMazeAsync(MediaItem item, CancellationToken ct)
    {
        var id = item.Id.Split(':')[0];
        if (!id.StartsWith("tt", StringComparison.Ordinal)) return null;
        var show = await AskAsync($"lookup/shows?imdb={Uri.EscapeDataString(id)}").ConfigureAwait(false);
        // Without a date for the next one there is nothing to come.
        if (show.Text("id") is not { } number || show.At("_links").At("nextepisode").ValueKind != JsonValueKind.Object) return null;
        var episodes = await AskAsync($"shows/{Uri.EscapeDataString(number)}/episodes").ConfigureAwait(false);
        var page = Uri.TryCreate(show.Text("url"), UriKind.Absolute, out var address) && address.Scheme == "https" ? address : new Uri("https://www.tvmaze.com");
        return new Upcoming(ReadTvMaze(episodes), "TVmaze", page);

        Task<JsonElement> AskAsync(string path) => ServiceHttp.ReadAsync(http, "TVmaze", new HttpRequestMessage(HttpMethod.Get, $"https://api.tvmaze.com/{path}"), ct);
    }

    internal static IReadOnlyList<Episode> ReadTvMaze(JsonElement body) =>
        body.ValueKind != JsonValueKind.Array ? [] : [.. body.EnumerateArray().Select(e => Read(e, "season", "number", "name", "airstamp", "", e.At("image").Text("medium"))).OfType<Episode>()];

    /// <summary>Null without a number or a date.</summary>
    internal static Episode? Read(JsonElement e, string season, string number, string title, string date, string about, string? picture)
    {
        if (e.Number(season) is not { } s || e.Number(number) is not { } n || Date(e.Text(date)) is not { } at) return null;
        return new Episode { Id = "", Title = e.Text(title) ?? $"Episode {n}", Season = (int)s, Number = (int)n, Released = at, Thumbnail = picture, Overview = about.Length > 0 ? e.Text(about) : null };
    }

    private static DateTimeOffset? Date(string? text) =>
        DateTimeOffset.TryParse(text, CultureInfo.InvariantCulture, DateTimeStyles.AssumeUniversal, out var at) ? at : null;
}
