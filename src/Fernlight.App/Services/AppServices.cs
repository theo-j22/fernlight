using Fernlight.Core;

namespace Fernlight.App.Services;

public sealed class AppServices
{
    public AppServices()
    {
        Client = new AddonClient(AddonClient.CreateHttpClient());
        Addons = new AddonStore(DataFolder, Client);
        Library = new LibraryStore(DataFolder);
        Progress = new ProgressStore(DataFolder);
        Settings = new SettingsStore(DataFolder);
        Sources = new SourceMemory(DataFolder);
        Images = new ImageCache(Path.Combine(DataFolder, "images"), ImageCache.CreateHttpClient());
        _ = Task.Run(Images.Trim);
        _ = Task.Run(() => TorrentVideo.CleanUp(TorrentFolder));
        CastHttp = new HttpClient { Timeout = TimeSpan.FromSeconds(8), MaxResponseContentBufferSize = 1024 * 1024 };
        StreamHttp = new HttpClient { Timeout = Timeout.InfiniteTimeSpan };
        AccountHttp = AddonClient.CreateHttpClient();
        Account = new AccountClient(AccountHttp, new Vault<AccountSession>(Path.Combine(DataFolder, "session.bin"), StoredJson.Default.AccountSession));
        Sync = new SyncService(DataFolder, Account, Library, Progress, Addons);
        Connected = new ConnectionService(Account, new Vault<Connections>(Path.Combine(DataFolder, "connected.bin"), StoredJson.Default.Connections),
            new Vault<Dictionary<string, Connections>>(Path.Combine(DataFolder, "services.bin"), StoredJson.Default.DictionaryStringConnections));
        SignIn = new ServiceSignIn(ServiceHttp);
        Sync.StatusChanged += () => _ = Connected.PullAsync();
        Resolver = new SourceResolver(ServiceHttp, () => Connected.Current, () => Settings.Current.AllowTorrents, () => Settings.Current.UseDebrid);
        Skips = new SkipTimes(ServiceHttp);
        Ratings = new Ratings(ServiceHttp, () => Connected.Current, () => Settings.Current.RatingSites);
        Tmdb = new Tmdb(ServiceHttp, () => Connected.Current);
        Trakt = new TraktClient(ServiceHttp, new Vault<Dictionary<string, TraktLink>>(Path.Combine(DataFolder, "trakt.bin"), StoredJson.Default.DictionaryStringTraktLink), () => Owner);
        Upcoming = new UpcomingEpisodes(ServiceHttp, Tmdb, Trakt);
        Calendar = new EpisodeCalendar((item, ct) => Addons.GetDetailsAsync(item, ct));
        Addons.OwnSources = target => [.. Servers.Where(s => s.CanHave(target.Item.Type)).Select(s => new SourceProvider(s.Server.Name, ct => s.FindAsync(target, ct)))];
        PluginHttp = new PluginWeb(() => Connected.Current.Key("tmdb"));
        Plugins = new PluginStore(DataFolder, AccountHttp, Account, new PluginRuntime(PluginHttp, () => Connected.Current.Key("tmdb")), () => Owner, FindTmdbIdAsync);
        Sync.StatusChanged += () => _ = Task.Run(() => Plugins.RefreshAsync());
        Addons.PluginSources = Plugins.SourcesFor;
        Addons.CheckSources = Resolver.MarkAsync;
        Library.Edited += (entry, added) =>
        {
            if (added && entry.Status is null) _ = PlaceInListAsync(entry.Item);
        };
        Progress.Recorded += entry => _ = PlaceInListAsync(entry.Item);
        var youTube = YouTube.CreateHttpClient();
        YouTube = new YouTube(youTube);
        YouTubeSuggestions = new YouTubeSuggestions(youTube);
        YouTubeFollows = new YouTubeFollows(DataFolder, () => Owner);
        Downloads = new DownloadManager(DataFolder, StreamHttp, new DownloadHelp
        {
            Folder = () => DownloadFolder,
            Resolve = Resolver.ResolveAsync,
            Subtitles = FindSubtitlesAsync,
        });
    }

    /// <remarks>FERNLIGHT_DATA names another folder, so that a test does not touch the user's own data.</remarks>
    public static string DataFolder { get; } = Environment.GetEnvironmentVariable("FERNLIGHT_DATA") is { Length: > 0 } other ? other :
        Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "Fernlight");

    public static string Version { get; } = typeof(AppServices).Assembly.GetName().Version?.ToString(3) ?? "0.0.0";

    /// <summary>Holds a torrent's video while it plays.</summary>
    public static string TorrentFolder { get; } = Path.Combine(DataFolder, "torrents");

    /// <summary>Holds the captions of a YouTube video while it plays.</summary>
    public static string CaptionFolder { get; } = Path.Combine(DataFolder, "captions");

    public AddonClient Client { get; }
    public AddonStore Addons { get; }
    public LibraryStore Library { get; }
    public ProgressStore Progress { get; }
    public SettingsStore Settings { get; }
    public SourceMemory Sources { get; }

    /// <summary>What was begun and not finished, with YouTube if the user wants it together.</summary>
    public IReadOnlyList<ProgressEntry> ContinueWatching() => Progress.ContinueWatching(Settings.Current.UnifyYouTube);

    /// <summary>Raised when the user has removed a next episode from Continue watching.</summary>
    public event Action? NextHidden;

    public void HideNext(ProgressEntry next)
    {
        Settings.Update(s => s with { HiddenNext = [next.Key, .. s.HiddenNext.Take(199)] });
        NextHidden?.Invoke();
    }

    /// <summary>Videos saved on this PC.</summary>
    public DownloadManager Downloads { get; }

    public string DownloadFolder => Settings.Current.DownloadFolder is { Length: > 0 } chosen ? chosen
        : Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.MyVideos, Environment.SpecialFolderOption.DoNotVerify), "Fernlight");

    /// <summary>Whose downloads are shown: every profile has its own.</summary>
    public string Owner => Connected.Owner;

    private async Task<IReadOnlyList<SubtitleTrack>> FindSubtitlesAsync(Download download, CancellationToken ct)
    {
        await Addons.EnsureLoadedAsync().ConfigureAwait(false);
        var found = await Addons.GetSubtitlesAsync(download.Item.Type, download.VideoId, ct).ConfigureAwait(false);
        return DownloadManager.ChooseSubtitles(download.Source.Subtitles, found, Settings.Current.SubtitleLanguage);
    }

    public PluginStore Plugins { get; }
    /// <summary>Carries the web requests of plugins, apart from everything else.</summary>
    private PluginWeb PluginHttp { get; }

    /// <summary>From TMDB if it is connected, or else from an add-on that says it.</summary>
    private async Task<string?> FindTmdbIdAsync(MediaItem item, CancellationToken ct)
    {
        if (Connected.Current.Key("tmdb") is not null && await Tmdb.FindIdAsync(item, ct).ConfigureAwait(false) is { } id) return id;
        try { return (await Addons.GetDetailsAsync(item, ct).ConfigureAwait(false))?.TmdbId; }
        catch (AddonException) { return null; }
    }

    private readonly HashSet<string> _placing = [];

    /// <summary>Moves a title of the library to the list it belongs in now that something was watched.</summary>
    private async Task PlaceInListAsync(MediaItem item)
    {
        if (!Library.Contains(item)) return;
        lock (_placing)
            if (!_placing.Add(item.Key)) return;
        // Marking a season comes as many changes at once.
        await Task.Delay(500).ConfigureAwait(false);
        lock (_placing) _placing.Remove(item.Key);

        var progress = Progress.For(item);
        var all = false;
        if (item.Type == "series" && progress.MaxBy(p => p.UpdatedAt) is { Completed: true })
        {
            using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(15));
            try
            {
                await Addons.EnsureLoadedAsync().ConfigureAwait(false);
                all = LibraryLists.AllWatched((await Addons.GetDetailsAsync(item, limit.Token).ConfigureAwait(false))?.Episodes ?? [], progress, DateTimeOffset.Now);
            }
            catch (Exception error) when (error is AddonException or OperationCanceledException) { }
        }
        try
        {
            if (Library.Find(item) is { } entry && LibraryLists.After(entry, progress, all) is var (status, at)) Library.SetStatus(entry.Item, status, at);
        }
        catch (IOException error) { Log.Write(error); }
    }

    public ImageCache Images { get; }
    /// <summary>Talks to TVs on the home network.</summary>
    public HttpClient CastHttp { get; }
    /// <summary>Carries video to them, for as long as it lasts.</summary>
    public HttpClient StreamHttp { get; }
    public HttpClient AccountHttp { get; }
    public AccountClient Account { get; }
    public SyncService Sync { get; }

    /// <summary>Talks to connected services such as debrid and media servers.</summary>
    public HttpClient ServiceHttp { get; } = CreateServiceHttp();
    public ConnectionService Connected { get; }
    public ServiceSignIn SignIn { get; }
    public SourceResolver Resolver { get; }
    public SkipTimes Skips { get; }
    public Ratings Ratings { get; }
    public Tmdb Tmdb { get; }
    public TraktClient Trakt { get; }
    public UpcomingEpisodes Upcoming { get; }
    public EpisodeCalendar Calendar { get; }
    public YouTube YouTube { get; }
    public YouTubeSuggestions YouTubeSuggestions { get; }
    public YouTubeFollows YouTubeFollows { get; }
    public IEnumerable<ServerClient> Servers => Connected.Current.Servers.Select(s => ServerClient.For(s, ServiceHttp)).OfType<ServerClient>();

    private static HttpClient CreateServiceHttp()
    {
        var client = new HttpClient();
        client.DefaultRequestHeaders.UserAgent.ParseAdd($"Fernlight/{Version}");
        return client;
    }
}

internal static class Log
{
    private static readonly Lock Gate = new();

    public static string FilePath { get; } = Path.Combine(AppServices.DataFolder, "fernlight.log");

    public static void Write(Exception error)
    {
        try
        {
            lock (Gate)
            {
                Directory.CreateDirectory(AppServices.DataFolder);
                File.AppendAllText(FilePath, $"{DateTimeOffset.Now:O} {error}{Environment.NewLine}");
            }
        }
        catch (IOException)
        {
            // Logging must never be the thing that takes the app down.
        }
    }
}
