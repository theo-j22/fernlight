using System.Collections.Concurrent;
using System.Globalization;
using System.Text.Json;

namespace Fernlight.Core;

/// <summary>One film or series on a server, with the ids that other catalogues know it by.</summary>
public sealed record ServerEntry(string Id, string? Imdb, string? Tmdb);

/// <summary>Finds the user's own films and episodes on a media server. Playing asks for the file as it is, never for a conversion.</summary>
public abstract class ServerClient(HttpClient http, MediaServer server)
{
    protected const int PageSize = 1000, MaxItems = 50_000;
    private static readonly TimeSpan IndexAge = TimeSpan.FromMinutes(15);
    private static readonly ConcurrentDictionary<string, (Task<IReadOnlyList<ServerEntry>> Entries, long At)> Indexes = new();

    public MediaServer Server => server;

    /// <summary>The name of the parameter that carries the token in an address, for players that cannot send headers.</summary>
    protected abstract string TokenParameter { get; }

    public static ServerClient? For(MediaServer server, HttpClient http) => server.Kind switch
    {
        "jellyfin" => new MediaBrowserServer(http, server, emby: false),
        "emby" => new MediaBrowserServer(http, server, emby: true),
        "plex" => new PlexServer(http, server),
        _ => null,
    };

    /// <summary>Adds the token. It is kept out of the source until then, because sources are written to disk.</summary>
    public static StreamSource Authorize(StreamSource source, Connections connections)
    {
        if (connections.Servers.FirstOrDefault(s => s.Id == source.ServerId) is not { } server || For(server, null!) is not { } client || source.Url is null || !source.Url.StartsWith(server.Address + "/", StringComparison.Ordinal))
            throw new ServiceException("This media server is not connected any more.");
        return source with { ServerId = null, Url = Sign(source.Url), Subtitles = [.. source.Subtitles.Select(s => s.Url.StartsWith(server.Address + "/", StringComparison.Ordinal) ? s with { Url = Sign(s.Url) } : s)] };

        string Sign(string url) => $"{url}{(url.Contains('?') ? '&' : '?')}{client.TokenParameter}={Uri.EscapeDataString(server.Token)}";
    }

    public bool CanHave(string type) => type is "movie" or "series" && server.Libraries.Any(l => l.Holds(type));

    /// <summary>The files of a film or episode.</summary>
    public async Task<IReadOnlyList<StreamSource>> FindAsync(PlaybackTarget target, CancellationToken ct)
    {
        var type = target.Item.Type;
        if (!CanHave(type) || IdsOf(target) is not { } ids) return [];
        List<StreamSource> found = [];
        foreach (var library in server.Libraries.Where(l => l.Holds(type)))
        {
            foreach (var entry in (await IndexAsync(library, type).WaitAsync(ct).ConfigureAwait(false)).Where(e => (ids.Imdb is not null && e.Imdb == ids.Imdb) || (ids.Tmdb is not null && e.Tmdb == ids.Tmdb)))
            {
                var id = entry.Id;
                if (type == "series")
                {
                    if (target.Episode is not { Season: { } season, Number: { } number }) return [];
                    if (await FindEpisodeAsync(id, season, number, ct).ConfigureAwait(false) is not { } episode) continue;
                    id = episode;
                }
                found.AddRange(await GetSourcesAsync(id, ct).ConfigureAwait(false));
            }
        }
        return [.. found.DistinctBy(s => s.Url)];
    }

    /// <summary>What was added last, newest first. Only titles with an IMDb id, which the add-ons need to describe them.</summary>
    public async Task<IReadOnlyList<(string Type, string Imdb)>> LatestAsync(ServerLibrary library, int count, CancellationToken ct)
    {
        List<(string, string)> latest = [];
        foreach (var type in (string[])["movie", "series"])
            if (library.Holds(type)) latest.AddRange((await ListAsync(library, type, 0, count * 2, newest: true, ct).ConfigureAwait(false)).Entries.Where(e => e.Imdb is not null).Take(count).Select(e => (type, e.Imdb!)));
        return latest;
    }

    /// <summary>The libraries with films or series that the user may see.</summary>
    /// <exception cref="ServiceException"/>
    public abstract Task<IReadOnlyList<ServerLibrary>> GetLibrariesAsync(CancellationToken ct);

    protected abstract Task<(IReadOnlyList<ServerEntry> Entries, int Total)> ListAsync(ServerLibrary library, string type, int start, int count, bool newest, CancellationToken ct);
    protected abstract Task<string?> FindEpisodeAsync(string series, int season, int number, CancellationToken ct);
    protected abstract Task<IReadOnlyList<StreamSource>> GetSourcesAsync(string id, CancellationToken ct);
    protected abstract HttpRequestMessage Request(string pathAndQuery);

    protected Task<JsonElement> ReadAsync(string pathAndQuery, CancellationToken ct) => ServiceHttp.ReadAsync(http, server.Name, Request(pathAndQuery), ct);

    protected StreamSource Source(string? title, string? description, string? path, double? size, string url, IReadOnlyList<SubtitleTrack> subtitles) => new()
    {
        Kind = SourceKind.Direct, AddonName = server.Name, ServerId = server.Id, Name = title, Description = description,
        FileName = path?.Split('/', '\\')[^1], SizeBytes = (long?)size, Url = url, Subtitles = subtitles, Group = $"{server.Id} {title}",
    };

    /// <summary>The ids of all titles in a library, read once and shared by everyone who asks.</summary>
    private Task<IReadOnlyList<ServerEntry>> IndexAsync(ServerLibrary library, string type)
    {
        var key = $"{server.Id} {server.UserId} {library.Id} {type}";
        if (Indexes.TryGetValue(key, out var known) && !known.Entries.IsFaulted && !known.Entries.IsCanceled && Environment.TickCount64 - known.At < IndexAge.TotalMilliseconds) return known.Entries;
        var entries = LoadAsync();
        Indexes[key] = (entries, Environment.TickCount64);
        return entries;

        async Task<IReadOnlyList<ServerEntry>> LoadAsync()
        {
            List<ServerEntry> all = [];
            for (var start = 0; start < MaxItems; start += PageSize)
            {
                var (page, total) = await ListAsync(library, type, start, PageSize, newest: false, CancellationToken.None).ConfigureAwait(false);
                all.AddRange(page);
                if (page.Count == 0 || start + PageSize >= total) break;
            }
            return all;
        }
    }

    /// <summary>Reads "tt123" and "tmdb:123".</summary>
    private static (string? Imdb, string? Tmdb)? IdsOf(PlaybackTarget target)
    {
        foreach (var id in (string[])[target.Item.Id, target.VideoId])
        {
            var parts = id.Split(':');
            if (parts[0].StartsWith("tt", StringComparison.Ordinal)) return (parts[0], null);
            if (parts is ["tmdb", var number, ..]) return (null, number);
        }
        return null;
    }

    private static readonly (int Lines, string Name)[] FrameSizes = [(2160, "4K"), (1440, "1440p"), (1080, "1080p"), (720, "720p"), (576, "576p"), (480, "480p"), (360, "360p"), (240, "240p")];

    /// <summary>The standard size that is nearest. Black bars are often cut away, so the width counts as if the picture were 16:9.</summary>
    internal static string? Quality(double? width, double? height)
    {
        var lines = Math.Max(height ?? 0, (width ?? 0) * 9 / 16);
        return lines > 0 ? FrameSizes.MinBy(f => Math.Abs(Math.Log(f.Lines / lines))).Name : null;
    }
}

/// <summary>Jellyfin and Emby, which share most of their interface.</summary>
internal sealed class MediaBrowserServer(HttpClient http, MediaServer server, bool emby) : ServerClient(http, server)
{
    private string Root => Server.Address + (emby ? "/emby" : "");
    private string Items => emby ? $"/Users/{Uri.EscapeDataString(Server.UserId)}/Items" : "/Items";
    private string User => $"userId={Uri.EscapeDataString(Server.UserId)}";

    protected override string TokenParameter => emby ? "api_key" : "ApiKey";

    protected override HttpRequestMessage Request(string pathAndQuery)
    {
        var request = new HttpRequestMessage(HttpMethod.Get, Root + pathAndQuery);
        request.Headers.TryAddWithoutValidation(emby ? "X-Emby-Authorization" : "Authorization", Who(Server.Id, Server.Token));
        return request;
    }

    internal static string Who(string server, string? token) =>
        $"MediaBrowser Client=\"Fernlight\", Device=\"Windows PC\", DeviceId=\"fernlight-{server.Replace("\"", "")}\", Version=\"0.3\"{(token is null ? "" : $", Token=\"{token.Replace("\"", "")}\"")}";

    public override async Task<IReadOnlyList<ServerLibrary>> GetLibrariesAsync(CancellationToken ct)
    {
        var body = await ReadAsync(emby ? $"/Users/{Uri.EscapeDataString(Server.UserId)}/Views" : $"/UserViews?{User}", ct).ConfigureAwait(false);
        return
        [
            .. body.List("Items").Where(v => v.Text("Id") is not null).Select(v => new ServerLibrary(v.Text("Id")!, v.Text("Name") ?? "", v.Text("CollectionType")?.ToLowerInvariant() switch
            {
                "movies" => "movie",
                "tvshows" => "series",
                null or "mixed" when v.Text("Type") == "CollectionFolder" => "mixed",
                _ => "",
            })).Where(l => l.Kind.Length > 0),
        ];
    }

    protected override async Task<(IReadOnlyList<ServerEntry> Entries, int Total)> ListAsync(ServerLibrary library, string type, int start, int count, bool newest, CancellationToken ct)
    {
        var sort = newest ? "sortBy=DateCreated&sortOrder=Descending" : "sortBy=SortName";
        var body = await ReadAsync($"{Items}?{User}&parentId={Uri.EscapeDataString(library.Id)}&recursive=true&includeItemTypes={(type == "movie" ? "Movie" : "Series")}" +
            $"&fields=ProviderIds&enableImages=false&enableUserData=false&enableTotalRecordCount=true&{sort}&startIndex={start}&limit={count}", ct).ConfigureAwait(false);
        return ([.. body.List("Items").Where(i => i.Text("Id") is not null).Select(i => new ServerEntry(i.Text("Id")!, Provider(i, "imdb"), Provider(i, "tmdb")))], (int)(body.Number("TotalRecordCount") ?? 0));
    }

    private static string? Provider(JsonElement item, string name)
    {
        var ids = item.At("ProviderIds");
        return ids.ValueKind != JsonValueKind.Object ? null
            : ids.EnumerateObject().Where(p => p.Name.Equals(name, StringComparison.OrdinalIgnoreCase)).Select(p => ids.Text(p.Name)).FirstOrDefault();
    }

    protected override async Task<string?> FindEpisodeAsync(string series, int season, int number, CancellationToken ct)
    {
        var body = await ReadAsync($"/Shows/{Uri.EscapeDataString(series)}/Episodes?{User}&season={season}&enableImages=false&enableUserData=false", ct).ConfigureAwait(false);
        return body.List("Items").FirstOrDefault(e => e.Number("ParentIndexNumber") == season && e.Number("IndexNumber") is { } first
            && number >= first && number <= (e.Number("IndexNumberEnd") ?? first) && e.Text("LocationType") != "Virtual").Text("Id");
    }

    protected override async Task<IReadOnlyList<StreamSource>> GetSourcesAsync(string id, CancellationToken ct)
    {
        var path = emby ? $"{Items}/{Uri.EscapeDataString(id)}?fields=MediaSources" : $"/Items/{Uri.EscapeDataString(id)}?{User}&fields=MediaSources";
        var item = await ReadAsync(path, ct).ConfigureAwait(false);
        return [.. item.List("MediaSources").Where(s => s.Text("Id") is not null && s.Text("Type") != "Placeholder").Select(s =>
        {
            var streams = s.List("MediaStreams").ToList();
            var video = streams.Find(m => m.Text("Type") == "Video");
            var audio = streams.Find(m => m.Text("Type") == "Audio");
            var source = Uri.EscapeDataString(s.Text("Id")!);
            var stream = $"{Root}/Videos/{Uri.EscapeDataString(id)}";
            return Source(string.Join(' ', new[] { Quality(video.Number("Width"), video.Number("Height")), s.Text("Name") }.OfType<string>()),
                string.Join(", ", new[] { video.Text("DisplayTitle"), audio.Text("DisplayTitle"), s.Text("Container")?.ToUpperInvariant() }.OfType<string>()),
                s.Text("Path"), s.Number("Size"), $"{stream}/stream?static=true&mediaSourceId={source}",
                [.. streams.Where(m => m.Text("Type") == "Subtitle" && m.Is("IsExternal") && m.Is("IsTextSubtitleStream") && m.Number("Index") is not null)
                    .Select(m => new SubtitleTrack($"{stream}/{source}/Subtitles/{(int)m.Number("Index")!}/0/Stream.{(m.Text("Codec") is "ass" or "ssa" ? "ass" : "srt")}", m.Text("Language") ?? "und", m.Text("DisplayTitle")))]);
        })];
    }
}

internal sealed class PlexServer(HttpClient http, MediaServer server) : ServerClient(http, server)
{
    private static readonly string[] TextSubtitles = ["srt", "subrip", "ass", "ssa", "vtt", "webvtt"];

    protected override string TokenParameter => "X-Plex-Token";

    protected override HttpRequestMessage Request(string pathAndQuery)
    {
        var request = new HttpRequestMessage(HttpMethod.Get, Server.Address + pathAndQuery);
        Identify(request, $"fernlight-{Server.Id}", Server.Token);
        return request;
    }

    internal static void Identify(HttpRequestMessage request, string client, string? token)
    {
        foreach (var (name, value) in ((string, string?)[])[("X-Plex-Product", "Fernlight"), ("X-Plex-Version", "0.3"), ("X-Plex-Client-Identifier", client),
            ("X-Plex-Platform", "Windows"), ("X-Plex-Device-Name", "Fernlight on Windows"), ("X-Plex-Token", token)])
            if (value is not null) request.Headers.TryAddWithoutValidation(name, value);
    }

    public override async Task<IReadOnlyList<ServerLibrary>> GetLibrariesAsync(CancellationToken ct)
    {
        var body = await ReadAsync("/library/sections", ct).ConfigureAwait(false);
        return
        [
            .. body.At("MediaContainer").List("Directory").Where(d => d.Text("key") is not null && d.Text("type") is "movie" or "show")
                .Select(d => new ServerLibrary(d.Text("key")!, d.Text("title") ?? "", d.Text("type") == "show" ? "series" : "movie")),
        ];
    }

    protected override async Task<(IReadOnlyList<ServerEntry> Entries, int Total)> ListAsync(ServerLibrary library, string type, int start, int count, bool newest, CancellationToken ct)
    {
        var body = (await ReadAsync($"/library/sections/{Uri.EscapeDataString(library.Id)}/all?type={(type == "movie" ? 1 : 2)}&includeGuids=1&sort={(newest ? "addedAt:desc" : "titleSort")}" +
            $"&X-Plex-Container-Start={start}&X-Plex-Container-Size={count}", ct).ConfigureAwait(false)).At("MediaContainer");
        return ([.. body.List("Metadata").Where(m => m.Text("ratingKey") is not null).Select(m => new ServerEntry(m.Text("ratingKey")!, Guid(m, "imdb://"), Guid(m, "tmdb://")))], (int)(body.Number("totalSize") ?? 0));
    }

    private static string? Guid(JsonElement item, string scheme) =>
        item.List("Guid").Select(g => g.Text("id")).FirstOrDefault(g => g?.StartsWith(scheme, StringComparison.Ordinal) == true)?[scheme.Length..];

    protected override async Task<string?> FindEpisodeAsync(string series, int season, int number, CancellationToken ct)
    {
        var body = await ReadAsync($"/library/metadata/{Uri.EscapeDataString(series)}/allLeaves", ct).ConfigureAwait(false);
        return body.At("MediaContainer").List("Metadata").FirstOrDefault(e => e.Number("parentIndex") == season && e.Number("index") == number).Text("ratingKey");
    }

    protected override async Task<IReadOnlyList<StreamSource>> GetSourcesAsync(string id, CancellationToken ct)
    {
        var body = await ReadAsync($"/library/metadata/{Uri.EscapeDataString(id)}?includeGuids=1", ct).ConfigureAwait(false);
        List<StreamSource> found = [];
        foreach (var media in body.At("MediaContainer").List("Metadata").Take(1).SelectMany(m => m.List("Media")))
        {
            // A film in several parts would play only the first, so it is left out.
            if (media.List("Part").ToList() is not [var part] || part.Text("key") is not ['/', ..] key) continue;
            var resolution = media.Text("videoResolution");
            found.Add(Source(resolution is null ? null : int.TryParse(resolution, NumberStyles.None, CultureInfo.InvariantCulture, out _) ? $"{resolution}p" : resolution.ToUpperInvariant(),
                string.Join(", ", new[] { media.Text("videoCodec"), media.Text("audioCodec"), media.Text("container") }.OfType<string>().Select(t => t.ToUpperInvariant())),
                part.Text("file"), part.Number("size"), Server.Address + key,
                [.. part.List("Stream").Where(s => s.Number("streamType") == 3 && s.Text("key") is ['/', ..] && TextSubtitles.Contains(s.Text("codec")))
                    .Select(s => new SubtitleTrack(Server.Address + s.Text("key"), s.Text("languageCode") ?? "und", s.Text("displayTitle")))]));
        }
        return found;
    }
}
