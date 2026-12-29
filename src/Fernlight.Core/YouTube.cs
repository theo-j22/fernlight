using System.Net;
using System.Text.Json;
using System.Text.RegularExpressions;
using System.Xml;
using System.Xml.Linq;
using YoutubeExplode;
using YoutubeExplode.Channels;
using YoutubeExplode.Common;
using YoutubeExplode.Exceptions;
using YoutubeExplode.Playlists;
using YoutubeExplode.Search;
using YoutubeExplode.Videos;
using YoutubeExplode.Videos.Streams;

namespace Fernlight.Core;

/// <summary>Something found at YouTube.</summary>
public abstract record YouTubeItem(string Id, string Title, string? Picture)
{
    /// <summary>Its address on the website.</summary>
    public abstract string Page { get; }
}

public sealed record YouTubeVideo(string Id, string Title, string? Picture, string Channel, string? ChannelId = null, TimeSpan? Duration = null, DateTimeOffset? Published = null)
    : YouTubeItem(Id, Title, Picture)
{
    public override string Page => $"https://www.youtube.com/watch?v={Id}";

    /// <summary>YouTube gives neither a length nor a date for what is going on right now.</summary>
    public bool IsLive => Duration is null && Published is null;

    /// <summary>Files its progress apart from films and series, whose ids look different.</summary>
    public MediaItem Item => new() { Id = $"yt:{Id}", Type = YouTube.ItemType, Name = Title, Background = Picture, ReleaseInfo = Channel, Shape = ArtworkShape.Landscape };

    public PlaybackTarget Target => new(Item, Id);

    /// <summary>What was watched before. Its channel is only known by name.</summary>
    public static YouTubeVideo From(ProgressEntry entry) => new(entry.VideoId, entry.Item.Name, YouTube.Wide(entry.VideoId), entry.Item.ReleaseInfo ?? "",
        Duration: entry.DurationMs > 0 ? TimeSpan.FromMilliseconds(entry.DurationMs) : null);
}

public sealed record YouTubeChannel(string Id, string Title, string? Picture) : YouTubeItem(Id, Title, Picture)
{
    public override string Page => $"https://www.youtube.com/channel/{Id}";
}

public sealed record YouTubePlaylist(string Id, string Title, string? Picture, string? Channel) : YouTubeItem(Id, Title, Picture)
{
    public override string Page => $"https://www.youtube.com/playlist?list={Id}";
}

public enum YouTubeKind { Videos, Channels, Playlists }

/// <summary>A channel that a profile follows here. YouTube does not hear about it.</summary>
public sealed record FollowedChannel(string Owner, YouTubeChannel Channel);

/// <summary>Reads YouTube the way its website does, because the official access does not hand out videos.</summary>
/// <remarks>It stops working when YouTube changes something, until YoutubeExplode has followed.</remarks>
public sealed class YouTube(HttpClient http)
{
    public const string ItemType = "youtube";
    private const int FeedLimit = 60, FeedsAtOnce = 6;
    private static readonly TimeSpan FeedAge = TimeSpan.FromMinutes(10);
    private readonly Dictionary<string, (DateTimeOffset At, IReadOnlyList<YouTubeVideo> Videos)> _feeds = [];
    private const int Visitors = 4;
    private YoutubeClient _client = new(http);

    public static HttpClient CreateHttpClient() => CreateHttpClient(new SocketsHttpHandler
    {
        // YoutubeExplode keeps the cookies of each visitor itself. Kept here too, a new visitor would be the old one again.
        UseCookies = false,
        AutomaticDecompression = DecompressionMethods.All,
    });

    internal static HttpClient CreateHttpClient(HttpMessageHandler site) => new(new RefusalHandler(site)) { Timeout = TimeSpan.FromSeconds(30) };

    // Looking around

    public YouTubePages Search(string query, YouTubeKind kind) => new(ct => _client.Search.GetResultBatchesAsync(query, kind switch
    {
        YouTubeKind.Channels => SearchFilter.Channel,
        YouTubeKind.Playlists => SearchFilter.Playlist,
        _ => SearchFilter.Video,
    }, ct).Select(b => Convert(b.Items)));

    public YouTubePages Uploads(YouTubeChannel channel) => Videos($"UU{channel.Id[2..]}");

    public YouTubePages Videos(YouTubePlaylist playlist) => Videos(playlist.Id);

    private YouTubePages Videos(string playlist) => new(ct => _client.Playlists.GetVideoBatchesAsync(PlaylistId.Parse(playlist), ct).Select(b => Convert(b.Items)));

    public Task<YouTubeChannel> GetChannelAsync(string id, CancellationToken ct) => GuardAsync(async () =>
    {
        var channel = await _client.Channels.GetAsync(ChannelId.Parse(id), ct).ConfigureAwait(false);
        return new YouTubeChannel(channel.Id, channel.Title, Picture(channel.Thumbnails));
    }, ct);

    /// <summary>Whose video it is. Those in the history only know the name.</summary>
    public async Task<YouTubeChannel> GetChannelAsync(YouTubeVideo video, CancellationToken ct)
    {
        var id = video.ChannelId ?? await GuardAsync(async () => (string)(await _client.Videos.GetAsync(VideoId.Parse(video.Id), ct).ConfigureAwait(false)).Author.ChannelId, ct).ConfigureAwait(false);
        return await GetChannelAsync(id, ct).ConfigureAwait(false);
    }

    /// <summary>What an address at YouTube points to, or null if the text is something to search for.</summary>
    public Task<YouTubeItem?> FindAsync(string text, CancellationToken ct) => GuardAsync<YouTubeItem?>(async () =>
    {
        if (ReadAddress(text) is not { } address) return null;
        if (VideoId.TryParse(address) is { } video)
        {
            var found = await _client.Videos.GetAsync(video, ct).ConfigureAwait(false);
            return new YouTubeVideo(found.Id, found.Title, Wide(found.Id), found.Author.ChannelTitle, found.Author.ChannelId, found.Duration, found.UploadDate);
        }
        if (PlaylistId.TryParse(address) is { } playlist)
        {
            var found = await _client.Playlists.GetAsync(playlist, ct).ConfigureAwait(false);
            return new YouTubePlaylist(found.Id, found.Title, Picture(found.Thumbnails), found.Author?.ChannelTitle);
        }
        var channel = await _client.Channels.GetAsync(address, ct).ConfigureAwait(false);
        return new YouTubeChannel(channel.Id, channel.Title, Picture(channel.Thumbnails));
    }, ct);

    public static bool IsAddress(string text) => ReadAddress(text) is not null;

    /// <summary>The address in the text if it is one of YouTube's, always with https.</summary>
    internal static string? ReadAddress(string text)
    {
        text = text.Trim();
        if (text.Contains(' ')) return null;
        if (!text.Contains("://")) text = $"https://{text}";
        if (!Uri.TryCreate(text, UriKind.Absolute, out var address) || address.Scheme is not ("http" or "https")) return null;
        var host = address.IdnHost.ToLowerInvariant();
        return (host is "youtu.be" or "youtube.com" || host.EndsWith(".youtube.com", StringComparison.Ordinal)) && address.AbsolutePath.Length > 1
            ? $"https://{(host == "youtu.be" ? host : "www.youtube.com")}{address.PathAndQuery}" : null;
    }

    /// <summary>The latest videos of these channels, newest first, from the feeds that YouTube offers for this.</summary>
    public async Task<IReadOnlyList<YouTubeVideo>> GetLatestAsync(IReadOnlyList<YouTubeChannel> channels, CancellationToken ct)
    {
        ServiceException? problem = null;
        var found = new List<YouTubeVideo>();
        await Parallel.ForEachAsync(channels, new ParallelOptions { MaxDegreeOfParallelism = FeedsAtOnce, CancellationToken = ct }, async (channel, ct) =>
        {
            try
            {
                var videos = await GetFeedAsync(channel, ct).ConfigureAwait(false);
                lock (found) found.AddRange(videos);
            }
            catch (ServiceException error) { problem = error; }
        }).ConfigureAwait(false);
        // One channel without an answer should not hide the others.
        if (found.Count == 0 && problem is not null) throw problem;
        return [.. found.OrderByDescending(v => v.Published).Take(FeedLimit)];
    }

    /// <summary>Asks for the latest videos again, however new the last answer is.</summary>
    public void ForgetLatest()
    {
        lock (_feeds) _feeds.Clear();
    }

    private async Task<IReadOnlyList<YouTubeVideo>> GetFeedAsync(YouTubeChannel channel, CancellationToken ct)
    {
        lock (_feeds)
            if (_feeds.TryGetValue(channel.Id, out var known) && DateTimeOffset.UtcNow - known.At < FeedAge) return known.Videos;
        var videos = await GuardAsync(async () =>
            ReadFeed(await http.GetStringAsync($"https://www.youtube.com/feeds/videos.xml?channel_id={Uri.EscapeDataString(channel.Id)}", ct).ConfigureAwait(false), channel), ct).ConfigureAwait(false);
        lock (_feeds) _feeds[channel.Id] = (DateTimeOffset.UtcNow, videos);
        return videos;
    }

    internal static IReadOnlyList<YouTubeVideo> ReadFeed(string text, YouTubeChannel channel)
    {
        XNamespace atom = "http://www.w3.org/2005/Atom", yt = "http://www.youtube.com/xml/schemas/2015";
        List<YouTubeVideo> videos = [];
        foreach (var entry in XDocument.Parse(text).Descendants(atom + "entry"))
        {
            if (entry.Element(yt + "videoId")?.Value is not { } id || !Trailer.IsYouTubeId(id)) continue;
            DateTimeOffset? published = DateTimeOffset.TryParse(entry.Element(atom + "published")?.Value, System.Globalization.CultureInfo.InvariantCulture, out var at) ? at : null;
            videos.Add(new YouTubeVideo(id, entry.Element(atom + "title")?.Value ?? "", Wide(id), channel.Title, channel.Id, Published: published));
        }
        return videos;
    }

    // Playing

    /// <summary>Finds out how to play a video. Captions are kept in the folder while it is open.</summary>
    /// <param name="live">It has no length, as far as is known, so it may be going on right now.</param>
    public Task<YouTubePlayback> OpenAsync(string id, int height, bool live, string folder, CancellationToken ct) => GuardAsync(async () =>
    {
        var video = VideoId.Parse(id);
        if (live && await FindLiveAsync(video, ct).ConfigureAwait(false) is { } now) return now;
        List<YouTubeFormat> formats;
        try
        {
            var manifest = await GetManifestAsync(video, ct).ConfigureAwait(false);
            formats = [.. manifest.Streams.Select(YouTubeFormat.From)];
        }
        catch (VideoUnplayableException) when (!live)
        {
            // Whoever listed it may not have known that it is live.
            if (await FindLiveAsync(video, ct).ConfigureAwait(false) is { } later) return later;
            throw;
        }
        var captions = Array.Empty<YoutubeExplode.Videos.ClosedCaptions.ClosedCaptionTrackInfo>();
        try { captions = [.. (await _client.Videos.ClosedCaptions.GetManifestAsync(video, ct).ConfigureAwait(false)).Tracks]; }
        catch (Exception error) when (error is YoutubeExplodeException or HttpRequestException) { } // It plays without them.
        var client = _client;
        return new YouTubePlayback(http, formats, height, captions, (track, writer, ct) => client.Videos.ClosedCaptions.WriteToAsync(track, writer, cancellationToken: ct).AsTask(), folder);
    }, ct);

    /// <summary>A small picture without sound, to show while the mouse rests on a card. Null if there is none.</summary>
    public Task<YouTubePreview?> OpenPreviewAsync(string id, CancellationToken ct) => GuardAsync(async () =>
    {
        var manifest = await GetManifestAsync(VideoId.Parse(id), ct).ConfigureAwait(false);
        return YouTubePreview.Choose([.. manifest.Streams.Select(YouTubeFormat.From)]) is { } format ? new YouTubePreview(http, format) : null;
    }, ct);

    /// <summary>
    /// YouTube gives every new visitor a name, and now and then refuses all files to one of them. YoutubeExplode keeps the
    /// name for as long as it runs, so without a new one no video would play until Fernlight is started again.
    /// </summary>
    private async Task<StreamManifest> GetManifestAsync(VideoId video, CancellationToken ct)
    {
        for (var left = Visitors; ; left--)
        {
            var client = _client;
            try { return await client.Videos.Streams.GetManifestAsync(video, ct).ConfigureAwait(false); }
            catch (YouTubeRefusedException) when (left > 1)
            {
                // Another video may have asked for a new visitor meanwhile.
                Interlocked.CompareExchange(ref _client, new YoutubeClient(http), client);
            }
        }
    }

    private async Task<YouTubePlayback?> FindLiveAsync(VideoId video, CancellationToken ct)
    {
        try { return new YouTubePlayback(await _client.Videos.Streams.GetHttpLiveStreamUrlAsync(video, ct).ConfigureAwait(false)); }
        catch (YoutubeExplodeException) { return null; }
    }

    // Reading answers

    private static IReadOnlyList<YouTubeItem> Convert(IEnumerable<IBatchItem> items) =>
    [
        .. items.Select(i => (YouTubeItem?)(i switch
        {
            IVideo v => new YouTubeVideo(v.Id, v.Title, Wide(v.Id), v.Author.ChannelTitle, v.Author.ChannelId, v.Duration),
            ChannelSearchResult c => new YouTubeChannel(c.Id, c.Title, Picture(c.Thumbnails)),
            PlaylistSearchResult p => new YouTubePlaylist(p.Id, p.Title, Picture(p.Thumbnails), p.Author?.ChannelTitle),
            _ => null,
        })).OfType<YouTubeItem>(),
    ];

    /// <summary>Names of a video's pictures: 1280, 640 and 480 wide. The first is missing for some videos, the last for none.</summary>
    /// <remarks>The smaller ones have black bars above and below, which a wide card cuts off.</remarks>
    private static readonly string[] PictureNames = ["hq720.jpg", "sddefault.jpg", "hqdefault.jpg"];

    public static string Wide(string id) => $"https://i.ytimg.com/vi/{id}/{PictureNames[0]}";

    /// <summary>A picture that every video has, for Windows, which does not try another one.</summary>
    public static string Certain(string id) => $"https://i.ytimg.com/vi/{id}/{PictureNames[^1]}";

    /// <summary>The next one to try if a picture is missing, or null.</summary>
    internal static string? SmallerPicture(string url)
    {
        if (!url.StartsWith("https://i.ytimg.com/vi/", StringComparison.Ordinal)) return null;
        var index = Array.FindIndex(PictureNames, n => url.EndsWith($"/{n}", StringComparison.Ordinal));
        return index >= 0 && index + 1 < PictureNames.Length ? url[..^PictureNames[index].Length] + PictureNames[index + 1] : null;
    }

    private static string? Picture(IEnumerable<Thumbnail> pictures) =>
        pictures.MaxBy(p => p.Resolution.Area)?.Url is not { } url ? null : url.StartsWith("//", StringComparison.Ordinal) ? $"https:{url}" : url;

    // Problems

    internal static async Task<T> GuardAsync<T>(Func<Task<T>> ask, CancellationToken ct)
    {
        try { return await ask().ConfigureAwait(false); }
        catch (Exception error) when (Explain(error, ct) is { } explained) { throw explained; }
    }

    /// <summary>What to tell the user, or null for an error that has nothing to do with YouTube's answer.</summary>
    internal static ServiceException? Explain(Exception error, CancellationToken ct) => error switch
    {
        ServiceException => null,
        YouTubeRefusedException => new("YouTube refuses to send this video. Try again in a few minutes.", temporary: true),
        OperationCanceledException => ct.IsCancellationRequested ? null : new("YouTube took too long to answer.", temporary: true),
        RequestLimitExceededException or HttpRequestException { StatusCode: HttpStatusCode.TooManyRequests } =>
            new("YouTube does not answer this connection for now, because of too many requests. Try again later.", temporary: true),
        _ when error.Message.Contains("not a bot", StringComparison.OrdinalIgnoreCase) => new("YouTube wants this connection to sign in first, which Fernlight cannot do. Try again later.", temporary: true),
        VideoRequiresPurchaseException => new("This video has to be bought at YouTube."),
        PlaylistUnavailableException => new("This list is private or not there any more."),
        VideoUnplayableException => new(Reason(error.Message) is { } reason ? $"YouTube does not play this video here: {reason}" : "YouTube does not play this video here."),
        HttpRequestException { StatusCode: null } or IOException => new("YouTube could not be reached.", temporary: true),
        HttpRequestException { StatusCode: { } status } => new($"YouTube answered with error {(int)status}.", temporary: true),
        YoutubeExplodeException or JsonException or XmlException or InvalidOperationException or KeyNotFoundException or ArgumentException or FormatException or IndexOutOfRangeException =>
            new("YouTube's answer could not be read. It may have changed something, which a newer version of Fernlight has to follow."),
        _ => null,
    };

    private static string? Reason(string message)
    {
        var reason = Regex.Match(message, @"Reason: '?(?<text>.+?)'?\.*$").Groups["text"].Value.Trim();
        return reason.Length > 0 ? $"{reason.TrimEnd('.')}." : null;
    }
}

/// <summary>A list that YouTube hands out in parts.</summary>
public sealed class YouTubePages(Func<CancellationToken, IAsyncEnumerable<IReadOnlyList<YouTubeItem>>> open) : IAsyncDisposable
{
    private readonly HashSet<string> _seen = [];
    private IAsyncEnumerator<IReadOnlyList<YouTubeItem>>? _parts;

    /// <summary>The next items that were not there before, or null at the end. Goes on after a failure.</summary>
    /// <param name="ct">Must be the same one every time.</param>
    public async Task<IReadOnlyList<YouTubeItem>?> NextAsync(CancellationToken ct)
    {
        try
        {
            _parts ??= open(ct).GetAsyncEnumerator(ct);
            while (await _parts.MoveNextAsync().ConfigureAwait(false))
            {
                YouTubeItem[] fresh = [.. _parts.Current.Where(i => _seen.Add(i.Id))];
                if (fresh.Length > 0) return fresh;
            }
            return null;
        }
        catch (Exception error)
        {
            // It cannot go on after a failure, so the next try begins again and leaves out what it has seen.
            await DisposeAsync().ConfigureAwait(false);
            if (YouTube.Explain(error, ct) is { } explained) throw explained;
            throw;
        }
    }

    public async ValueTask DisposeAsync()
    {
        if (_parts is not { } parts) return;
        _parts = null;
        await parts.DisposeAsync().ConfigureAwait(false);
    }
}

/// <summary>The channels that are followed, for each profile.</summary>
public sealed class YouTubeFollows(string folder, Func<string> owner)
{
    private readonly Lock _gate = new();
    private readonly JsonFile<List<FollowedChannel>> _file = new(Path.Combine(folder, "youtube.json"));
    private List<FollowedChannel>? _all;

    public event Action? Changed;

    public IReadOnlyList<YouTubeChannel> Channels
    {
        get { lock (_gate) return [.. All.Where(f => f.Owner == owner()).Select(f => f.Channel).OrderBy(c => c.Title, StringComparer.CurrentCultureIgnoreCase)]; }
    }

    public bool Contains(string id)
    {
        lock (_gate) return All.Exists(f => f.Owner == owner() && f.Channel.Id == id);
    }

    /// <summary>Whether a video's channel is followed. One from the history only knows its channel by name.</summary>
    public bool Contains(YouTubeVideo video)
    {
        lock (_gate) return All.Exists(f => f.Owner == owner() && (video.ChannelId is { } id ? f.Channel.Id == id : f.Channel.Title == video.Channel));
    }

    public void Toggle(YouTubeChannel channel)
    {
        lock (_gate)
        {
            if (All.RemoveAll(f => f.Owner == owner() && f.Channel.Id == channel.Id) == 0) All.Add(new FollowedChannel(owner(), channel));
            _file.Save(All);
        }
        Changed?.Invoke();
    }

    private List<FollowedChannel> All => _all ??= _file.Load();
}

/// <summary>YouTube has a file, but does not give it to this visitor.</summary>
internal sealed class YouTubeRefusedException() : Exception("YouTube answered a request for a video file with error 403.");

/// <summary>Reports a refusal as such. YoutubeExplode takes it for a bad connection, and asks for every file five more times.</summary>
internal sealed class RefusalHandler(HttpMessageHandler site) : DelegatingHandler(site)
{
    protected override async Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken cancellationToken)
    {
        var response = await base.SendAsync(request, cancellationToken).ConfigureAwait(false);
        if (response.StatusCode != HttpStatusCode.Forbidden || request.RequestUri?.Host.EndsWith(".googlevideo.com", StringComparison.Ordinal) != true) return response;
        response.Dispose();
        throw new YouTubeRefusedException();
    }
}
