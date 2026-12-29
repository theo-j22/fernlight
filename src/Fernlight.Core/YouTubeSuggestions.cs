using System.Collections.Concurrent;
using System.Globalization;
using System.Runtime.CompilerServices;
using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;
using System.Text.RegularExpressions;

namespace Fernlight.Core;

/// <summary>What YouTube suggests to somebody it does not know: videos like another one, and what is popular.</summary>
/// <remarks>YoutubeExplode does not read these, so this asks the way YouTube's website does.</remarks>
public sealed class YouTubeSuggestions(HttpClient http, string? region = null)
{
    private const int AtOnce = 4;
    private static readonly TimeSpan Age = TimeSpan.FromMinutes(30);
    // Without a sign-in, YouTube's own start page is empty. These are its pages of popular games, sports and podcasts.
    private static readonly (string Page, string Part)[] Popular =
        [("UCOpNcN46UbXVtpKMrmU4Abg", "Egh0cmVuZGluZ7gBAJIDAPIGBAoCMgA"), ("UCEgdi0XIXXZ-qJOFPf4JSKw", "EglzcG9ydHN0YWK4AQCSAwDyBgQKAjIA"), ("FEpodcasts_destination", "qgcCCAM=")];
    private readonly ConcurrentDictionary<string, (DateTimeOffset At, IReadOnlyList<YouTubeVideo> Videos)> _known = [];

    /// <summary>What YouTube shows next to a video, best first.</summary>
    public Task<IReadOnlyList<YouTubeVideo>> GetNextAsync(string id, CancellationToken ct) =>
        GetAsync("next", new JsonObject { ["videoId"] = id }, id, ct);

    /// <summary>Videos like those that were watched, newest first, and then what is popular.</summary>
    /// <param name="watched">Leaves these out.</param>
    public YouTubePages For(IReadOnlyList<YouTubeVideo> watched) => new(ct => PartsAsync(watched, ct));

    /// <summary>Asks YouTube again, however new the last answers are.</summary>
    public void Forget() => _known.Clear();

    private async IAsyncEnumerable<IReadOnlyList<YouTubeItem>> PartsAsync(IReadOnlyList<YouTubeVideo> watched, [EnumeratorCancellation] CancellationToken ct)
    {
        var seen = watched.Select(v => v.Id).ToHashSet();
        foreach (var some in watched.Take(3 * AtOnce).Chunk(AtOnce))
            yield return await MixAsync(some.Select(v => GetNextAsync(v.Id, ct)), seen, ct).ConfigureAwait(false);
        yield return await MixAsync(Popular.Select(p => GetAsync("browse", new JsonObject { ["browseId"] = p.Page, ["params"] = p.Part }, p.Page, ct)), seen, ct).ConfigureAwait(false);
    }

    /// <summary>Takes turns between the lists. Fails only if none of them came.</summary>
    private static async Task<IReadOnlyList<YouTubeItem>> MixAsync(IEnumerable<Task<IReadOnlyList<YouTubeVideo>>> asked, HashSet<string> seen, CancellationToken ct)
    {
        List<IReadOnlyList<YouTubeVideo>> lists = [];
        ServiceException? problem = null;
        foreach (var list in asked.ToList())
        {
            try { lists.Add(await list.ConfigureAwait(false)); }
            catch (ServiceException error) { problem = error; }
        }
        ct.ThrowIfCancellationRequested();
        if (lists.Count == 0 && problem is not null) throw problem;
        return Mix(lists, seen);
    }

    internal static IReadOnlyList<YouTubeVideo> Mix(IReadOnlyList<IReadOnlyList<YouTubeVideo>> lists, HashSet<string> seen)
    {
        List<YouTubeVideo> mixed = [];
        for (var i = 0; i < lists.Select(l => l.Count).DefaultIfEmpty().Max(); i++)
            mixed.AddRange(lists.Where(l => i < l.Count).Select(l => l[i]).Where(v => seen.Add(v.Id)));
        return mixed;
    }

    /// <summary>The first suggestion that was not watched yet and comes to an end.</summary>
    public static YouTubeVideo? Next(IReadOnlyList<YouTubeVideo> suggestions, IReadOnlySet<string> watched) =>
        suggestions.FirstOrDefault(v => !v.IsLive && !watched.Contains(v.Id));

    private async Task<IReadOnlyList<YouTubeVideo>> GetAsync(string what, JsonObject ask, string key, CancellationToken ct)
    {
        if (_known.TryGetValue(key, out var known) && DateTimeOffset.UtcNow - known.At < Age) return known.Videos;
        var videos = await YouTube.GuardAsync(async () =>
        {
            ask["context"] = new JsonObject
            {
                ["client"] = new JsonObject { ["clientName"] = "WEB", ["clientVersion"] = "2.20260623.01.00", ["hl"] = "en", ["gl"] = region ?? RegionInfo.CurrentRegion.TwoLetterISORegionName },
            };
            using var body = new StringContent(ask.ToJsonString(), Encoding.UTF8, "application/json");
            using var response = await http.PostAsync($"https://www.youtube.com/youtubei/v1/{what}?prettyPrint=false", body, ct).ConfigureAwait(false);
            response.EnsureSuccessStatusCode();
            return Read(await response.Content.ReadAsStringAsync(ct).ConfigureAwait(false));
        }, ct).ConfigureAwait(false);
        // An empty answer may be a passing problem.
        if (videos.Count > 0) _known[key] = (DateTimeOffset.UtcNow, videos);
        return videos;
    }

    /// <summary>All videos in an answer, in their order. YouTube moves them around in it, and describes them in one of two ways.</summary>
    internal static IReadOnlyList<YouTubeVideo> Read(string text)
    {
        using var answer = JsonDocument.Parse(text, new JsonDocumentOptions { MaxDepth = 256 });
        List<YouTubeVideo> videos = [];
        HashSet<string> seen = [];
        foreach (var (name, value) in Walk(answer.RootElement))
        {
            var video = name switch
            {
                "lockupViewModel" => ReadLockup(value),
                "compactVideoRenderer" or "videoRenderer" or "gridVideoRenderer" => ReadRenderer(value),
                _ => null,
            };
            if (video is not null && Trailer.IsYouTubeId(video.Id) && video.Title.Length > 0 && seen.Add(video.Id)) videos.Add(video);
        }
        return videos;
    }

    private static YouTubeVideo? ReadLockup(JsonElement item)
    {
        if (Text(item, "contentType") != "LOCKUP_CONTENT_TYPE_VIDEO" || Text(item, "contentId") is not { } id) return null;
        var about = At(item, "metadata", "lockupMetadataViewModel");
        var badges = At(item, "contentImage") is { } image ? Walk(image).Where(p => p.Name == "thumbnailBadgeViewModel").Select(p => p.Value).ToList() : [];
        var channel = At(about, "metadata", "contentMetadataViewModel") is { } rows
            ? Walk(rows).Where(p => p.Name == "metadataParts").SelectMany(p => p.Value.ValueKind == JsonValueKind.Array ? p.Value.EnumerateArray() : []).Select(p => Text(p, "text", "content")).FirstOrDefault(t => t is not null) : null;
        return Make(id, Text(about, "title", "content"), channel, about, badges.Select(b => Length(Text(b, "text"))).FirstOrDefault(l => l is not null),
            badges.Exists(b => Text(b, "badgeStyle")?.EndsWith("_LIVE", StringComparison.Ordinal) == true));
    }

    private static YouTubeVideo? ReadRenderer(JsonElement item)
    {
        if (Text(item, "videoId") is not { } id) return null;
        var by = At(item, "longBylineText") ?? At(item, "ownerText") ?? At(item, "shortBylineText");
        var status = Walk(item).Where(p => p.Name == "thumbnailOverlayTimeStatusRenderer").Select(p => p.Value).ToList();
        return Make(id, Label(At(item, "title")), Label(by), by, Length(Label(At(item, "lengthText"))) ?? status.Select(s => Length(Label(At(s, "text")))).FirstOrDefault(l => l is not null),
            status.Exists(s => Text(s, "style") == "LIVE"));
    }

    /// <summary>Without a length and not live, it has not begun yet.</summary>
    private static YouTubeVideo? Make(string id, string? title, string? channel, JsonElement? owner, TimeSpan? length, bool live)
    {
        if (length is null && !live) return null;
        var channelId = owner is { } o ? Walk(o).Where(p => p.Name == "browseId" && p.Value.ValueKind == JsonValueKind.String).Select(p => p.Value.GetString()!).FirstOrDefault(b => b.StartsWith("UC", StringComparison.Ordinal)) : null;
        return new YouTubeVideo(id, title ?? "", YouTube.Wide(id), channel ?? "", channelId, live ? null : length);
    }

    private static TimeSpan? Length(string? text)
    {
        if (text is null || !Regex.IsMatch(text, @"^\d+(:\d\d){1,2}$")) return null;
        return TimeSpan.FromSeconds(text.Split(':').Aggregate(0L, (sum, part) => sum * 60 + long.Parse(part, CultureInfo.InvariantCulture)));
    }

    /// <summary>A text comes whole or in pieces.</summary>
    private static string? Label(JsonElement? text) => Text(text, "simpleText")
        ?? (At(text, "runs") is { ValueKind: JsonValueKind.Array } runs ? string.Concat(runs.EnumerateArray().Select(r => Text(r, "text"))) : null);

    private static string? Text(JsonElement? from, params ReadOnlySpan<string> path) => At(from, path) is { ValueKind: JsonValueKind.String } text ? text.GetString() : null;

    private static JsonElement? At(JsonElement? from, params ReadOnlySpan<string> path)
    {
        foreach (var name in path)
        {
            if (from is not { ValueKind: JsonValueKind.Object } here || !here.TryGetProperty(name, out var next)) return null;
            from = next;
        }
        return from;
    }

    private static IEnumerable<(string Name, JsonElement Value)> Walk(JsonElement from)
    {
        if (from.ValueKind == JsonValueKind.Array)
        {
            foreach (var child in from.EnumerateArray())
                foreach (var found in Walk(child)) yield return found;
        }
        else if (from.ValueKind == JsonValueKind.Object)
        {
            foreach (var property in from.EnumerateObject())
            {
                yield return (property.Name, property.Value);
                foreach (var found in Walk(property.Value)) yield return found;
            }
        }
    }
}
