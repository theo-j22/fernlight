using System.Net;
using System.Net.Http.Headers;
using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;

namespace Fernlight.Core;

public sealed record DebridFile(string Url, string? Name, long? Size);

/// <summary>
/// A service that has already downloaded many torrents and hands them out as ordinary links, so that this PC never
/// joins the torrent. Only torrents that the service has ready are used. Nothing is queued there.
/// </summary>
public abstract class Debrid(HttpClient http, string key)
{
    public abstract string Name { get; }

    /// <summary>Which of these torrents are ready, or null if the service cannot tell.</summary>
    public virtual Task<IReadOnlySet<string>?> FindReadyAsync(IReadOnlyList<string> hashes, CancellationToken ct) => Task.FromResult<IReadOnlySet<string>?>(null);

    /// <summary>The link to the wanted video, or null if the torrent is not ready.</summary>
    public abstract Task<DebridFile?> GetAsync(TorrentLink link, string? hint, Episode? episode, CancellationToken ct);

    public static Debrid? From(Connections connections, HttpClient http) =>
        connections.Key("debrid:torbox") is { } torbox ? new TorBox(http, torbox)
        : connections.Key("debrid:premiumize") is { } premiumize ? new Premiumize(http, premiumize)
        : connections.Key("debrid:realdebrid") is { } real ? new RealDebrid(http, real)
        : null;

    protected static string Magnet(TorrentLink link) =>
        $"magnet:?xt=urn:btih:{link.InfoHash}{string.Concat(link.Trackers.Select(t => $"&tr={Uri.EscapeDataString(t)}"))}";

    protected static int Pick(IReadOnlyList<(string Path, long Length)> files, TorrentLink link, string? hint, Episode? episode) =>
        // The numbers of the files can differ from those in the torrent, so names come first.
        TorrentVideo.Choose(files, hint is null && episode is null ? link.FileIndex : null, hint, episode, sure: true)
            ?? throw new ServiceException("This torrent does not say clearly which of its files is the right one. Choose another source.");

    protected HttpRequestMessage Request(HttpMethod method, string url, HttpContent? content = null) =>
        new(method, url) { Content = content, Headers = { Authorization = new AuthenticationHeaderValue("Bearer", key) } };

    protected Task<(HttpStatusCode Status, JsonElement Body)> SendAsync(HttpRequestMessage request, CancellationToken ct) => ServiceHttp.SendAsync(http, Name, request, ct);
    protected Task<JsonElement> ReadAsync(HttpRequestMessage request, CancellationToken ct) => ServiceHttp.ReadAsync(http, Name, request, ct);

    protected static FormUrlEncodedContent Form(params IEnumerable<(string Name, string Value)> fields) => new(fields.Select(f => KeyValuePair.Create(f.Name, f.Value)));
}

internal sealed class TorBox(HttpClient http, string key) : Debrid(http, key)
{
    private const string Api = "https://api.torbox.app/v1/api/torrents";
    private readonly string _key = key;

    public override string Name => "TorBox";

    public override async Task<IReadOnlySet<string>?> FindReadyAsync(IReadOnlyList<string> hashes, CancellationToken ct)
    {
        var body = new JsonObject { ["hashes"] = new JsonArray([.. hashes.Select(h => (JsonNode)h.ToLowerInvariant())]) };
        var answer = await ReadAsync(Request(HttpMethod.Post, $"{Api}/checkcached?format=object", new StringContent(body.ToJsonString(), Encoding.UTF8, "application/json")), ct).ConfigureAwait(false);
        var data = answer.At("data");
        return data.ValueKind == JsonValueKind.Object ? data.EnumerateObject().Select(p => p.Name).ToHashSet(StringComparer.OrdinalIgnoreCase) : new HashSet<string>();
    }

    public override async Task<DebridFile?> GetAsync(TorrentLink link, string? hint, Episode? episode, CancellationToken ct)
    {
        var form = new MultipartFormDataContent
        {
            { new StringContent(Magnet(link)), "magnet" },
            { new StringContent("true"), "add_only_if_cached" },
            { new StringContent("false"), "allow_zip" },
        };
        var (status, created) = await SendAsync(Request(HttpMethod.Post, $"{Api}/createtorrent", form), ct).ConfigureAwait(false);
        if (status == HttpStatusCode.Conflict || created.Text("error") == "DOWNLOAD_NOT_CACHED") return null;
        ServiceHttp.Check(Name, status);
        if ((created.At("data").Text("torrent_id") ?? created.At("data").Text("id")) is not { } id) return null;

        var found = await ReadAsync(Request(HttpMethod.Get, $"{Api}/mylist?id={Uri.EscapeDataString(id)}&bypass_cache=true"), ct).ConfigureAwait(false);
        var files = found.At("data").List("files").ToList();
        if (files.Count == 0) return null;
        var file = files[Pick([.. files.Select(f => (f.Text("name") ?? f.Text("short_name") ?? "", (long)(f.Number("size") ?? 0)))], link, hint, episode)];

        // This one request takes the key in the address and not in a header.
        var address = $"{Api}/requestdl?token={Uri.EscapeDataString(_key)}&torrent_id={Uri.EscapeDataString(id)}&file_id={file.Text("id")}&zip_link=false&redirect=false";
        var answer = await ReadAsync(new HttpRequestMessage(HttpMethod.Get, address), ct).ConfigureAwait(false);
        return answer.Text("data") is { } url ? new DebridFile(url, file.Text("short_name") ?? Path.GetFileName(file.Text("name")), (long?)file.Number("size")) : null;
    }
}

internal sealed class Premiumize(HttpClient http, string key) : Debrid(http, key)
{
    private const string Api = "https://www.premiumize.me/api";

    public override string Name => "Premiumize";

    public override async Task<IReadOnlySet<string>?> FindReadyAsync(IReadOnlyList<string> hashes, CancellationToken ct)
    {
        var answer = await ReadAsync(Request(HttpMethod.Post, $"{Api}/cache/check", Form(hashes.Select(h => ("items[]", h)))), ct).ConfigureAwait(false);
        Check(answer);
        return answer.List("response").Zip(hashes).Where(p => p.First.ValueKind == JsonValueKind.True).Select(p => p.Second).ToHashSet(StringComparer.OrdinalIgnoreCase);
    }

    public override async Task<DebridFile?> GetAsync(TorrentLink link, string? hint, Episode? episode, CancellationToken ct)
    {
        var answer = await ReadAsync(Request(HttpMethod.Post, $"{Api}/transfer/directdl", Form(("src", Magnet(link)))), ct).ConfigureAwait(false);
        if (answer.Text("status") == "error" && answer.Text("message") is { } message &&
            (message.Contains("cache", StringComparison.OrdinalIgnoreCase) || message.Contains("not found", StringComparison.OrdinalIgnoreCase))) return null;
        Check(answer);
        var files = answer.List("content").Where(f => f.Text("link") is not null).ToList();
        if (files.Count == 0) return null;
        var file = files[Pick([.. files.Select(f => (f.Text("path") ?? "", (long)(f.Number("size") ?? 0)))], link, hint, episode)];
        return new DebridFile(file.Text("link")!, Path.GetFileName(file.Text("path")), (long?)file.Number("size"));
    }

    /// <summary>It reports failures inside a successful answer.</summary>
    private void Check(JsonElement answer)
    {
        if (answer.Text("status") == "error") throw new ServiceException($"{Name}: {answer.Text("message") ?? "unknown error"}");
    }
}

/// <summary>Real-Debrid cannot say beforehand what is ready, so the torrent is added and removed again if it is not.</summary>
internal sealed class RealDebrid(HttpClient http, string key) : Debrid(http, key)
{
    private const string Api = "https://api.real-debrid.com/rest/1.0";

    public override string Name => "Real-Debrid";

    public override async Task<DebridFile?> GetAsync(TorrentLink link, string? hint, Episode? episode, CancellationToken ct)
    {
        var added = await ReadAsync(Request(HttpMethod.Post, $"{Api}/torrents/addMagnet", Form(("magnet", Magnet(link)))), ct).ConfigureAwait(false);
        if (added.Text("id") is not { } id) return null;
        var ready = false;
        try
        {
            var files = (await InfoAsync().ConfigureAwait(false)).List("files").ToList();
            if (files.Count == 0) return null;
            var file = files[Pick([.. files.Select(f => (f.Text("path") ?? "", (long)(f.Number("bytes") ?? 0)))], link, hint, episode)];
            var (status, _) = await SendAsync(Request(HttpMethod.Post, $"{Api}/torrents/selectFiles/{id}", Form(("files", file.Text("id") ?? ""))), ct).ConfigureAwait(false);
            ServiceHttp.Check(Name, status);
            var info = await InfoAsync().ConfigureAwait(false);
            if (info.Text("status") != "downloaded" || info.List("links").FirstOrDefault() is not { ValueKind: JsonValueKind.String } part) return null;
            var answer = await ReadAsync(Request(HttpMethod.Post, $"{Api}/unrestrict/link", Form(("link", part.GetString()!))), ct).ConfigureAwait(false);
            if (answer.Text("download") is not { } url) return null;
            ready = true;
            return new DebridFile(url, answer.Text("filename"), (long?)answer.Number("filesize"));
        }
        finally
        {
            if (!ready)
            {
                try { await SendAsync(Request(HttpMethod.Delete, $"{Api}/torrents/delete/{id}"), CancellationToken.None).ConfigureAwait(false); }
                catch (ServiceException) { }
            }
        }

        Task<JsonElement> InfoAsync() => ReadAsync(Request(HttpMethod.Get, $"{Api}/torrents/info/{id}"), ct);
    }
}

/// <summary>Turns what an add-on or media server names into something that can be played, just before it is needed.</summary>
public sealed class SourceResolver(HttpClient http, Func<Connections> connections, Func<bool> allowTorrents, Func<bool> useDebrid, TimeProvider? time = null)
{
    private static readonly TimeSpan LinkAge = TimeSpan.FromMinutes(15), CheckLimit = TimeSpan.FromSeconds(5);
    private readonly TimeProvider _time = time ?? TimeProvider.System;
    private readonly Lock _gate = new();
    private readonly Dictionary<string, (DebridFile File, DateTimeOffset At)> _links = [];

    public Debrid? Debrid => useDebrid() ? Core.Debrid.From(connections(), http) : null;

    /// <summary>Marks the torrents that the debrid service has ready.</summary>
    public async Task<IReadOnlyList<StreamSource>> MarkAsync(IReadOnlyList<StreamSource> sources, CancellationToken ct)
    {
        var hashes = sources.Select(s => s.Torrent?.InfoHash).OfType<string>().Distinct(StringComparer.OrdinalIgnoreCase).Take(100).ToList();
        if (hashes.Count == 0 || Debrid is not { } debrid) return sources;
        using var limit = CancellationTokenSource.CreateLinkedTokenSource(ct);
        limit.CancelAfter(CheckLimit);
        try
        {
            if (await debrid.FindReadyAsync(hashes, limit.Token).ConfigureAwait(false) is not { } ready) return sources;
            return [.. sources.Select(s => s.Torrent is { } link && ready.Contains(link.InfoHash) ? s with { ReadyAt = debrid.Name } : s)];
        }
        catch (Exception e) when (!ct.IsCancellationRequested && e is ServiceException or OperationCanceledException) { return sources; }
    }

    /// <summary>Playing this could join the torrent from this PC, which the user has to agree to.</summary>
    public bool NeedsConsent(StreamSource source) => source is { Torrent: not null, ReadyAt: null } && !allowTorrents();

    /// <summary>Returns a source with a link, or the torrent itself if it has to be downloaded here.</summary>
    public async Task<StreamSource> ResolveAsync(StreamSource source, Episode? episode, CancellationToken ct)
    {
        if (source.ServerId is not null) return ServerClient.Authorize(source, connections());
        if (source.Torrent is not { } link || source.Url is not null) return source;
        if (Debrid is { } debrid)
        {
            var key = $"{debrid.Name} {link.InfoHash} {link.FileIndex} {source.FileName} {episode?.Season} {episode?.Number}";
            DebridFile? file;
            lock (_gate) file = _links.TryGetValue(key, out var known) && _time.GetUtcNow() - known.At < LinkAge ? known.File : null;
            try { file ??= await debrid.GetAsync(link, source.FileName, episode, ct).ConfigureAwait(false); }
            // Without a debrid promise the torrent itself is as good.
            catch (ServiceException) when (source.ReadyAt is null && allowTorrents()) { }
            if (file is not null)
            {
                lock (_gate) _links.TryAdd(key, (file, _time.GetUtcNow()));
                return source with { Kind = SourceKind.Direct, Url = file.Url, Torrent = null, FileName = file.Name ?? source.FileName, SizeBytes = file.Size ?? source.SizeBytes, RequestHeaders = new Dictionary<string, string>() };
            }
            // Joining a torrent after promising not to would be a nasty surprise.
            if (source.ReadyAt is not null || !allowTorrents()) throw new ServiceException($"{debrid.Name} does not have this torrent ready. Choose another source.");
        }
        else if (source.ReadyAt is { } service && !allowTorrents()) throw new ServiceException($"{service} is not connected any more. Choose another source.");
        return source;
    }

    /// <summary>A link that did not work must not be used again.</summary>
    public void Forget()
    {
        lock (_gate) _links.Clear();
    }
}
