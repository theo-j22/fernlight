using System.Net;
using System.Text.RegularExpressions;
using MonoTorrent;
using MonoTorrent.Client;

namespace Fernlight.Core;

/// <summary>What an add-on says about a torrent. The file is its number in the torrent, if the add-on knows it.</summary>
public sealed partial record TorrentLink(string InfoHash, IReadOnlyList<string> Trackers, int? FileIndex = null)
{
    /// <summary>Reads a magnet link. Returns null for anything else.</summary>
    public static TorrentLink? FromMagnet(string? url) =>
        url is not null && MagnetLink.TryParse(url, out var magnet) && magnet?.InfoHashes.V1 is { } hash
            ? new TorrentLink(hash.ToHex(), Web(magnet.AnnounceUrls ?? [])) : null;

    /// <summary>Reads the fields of a stream. Sources are written as "tracker:udp://..." or "dht:...".</summary>
    public static TorrentLink? FromStream(string? infoHash, IEnumerable<string> sources, int? fileIndex) =>
        infoHash is not null && Hash().IsMatch(infoHash)
            ? new TorrentLink(infoHash, Web(sources.Select(s => s.StartsWith("tracker:", StringComparison.OrdinalIgnoreCase) ? s[8..] : "")), fileIndex) : null;

    private static IReadOnlyList<string> Web(IEnumerable<string> trackers) =>
        [.. trackers.Where(t => Uri.TryCreate(t, UriKind.Absolute, out var uri) && uri.Scheme is "udp" or "http" or "https").Distinct()];

    [GeneratedRegex("^[0-9a-fA-F]{40}$")]
    private static partial Regex Hash();
}

public sealed class TorrentException(string message) : SourceException(message);

/// <summary>
/// Downloads one video of a torrent in the order it is watched, and hands it to a player through an address on this PC.
/// Like any torrent program it also uploads parts to others, for as long as it is open. The files are deleted afterwards.
/// </summary>
public sealed partial class TorrentVideo : IAsyncDisposable
{
    private const int UploadLimit = 1024 * 1024; // Bytes per second, so that it does not fill the connection.
    private const long SpareSpace = 512L * 1024 * 1024;
    private static readonly TimeSpan SearchTime = TimeSpan.FromSeconds(90);
    private static readonly string[] VideoTypes = [".mkv", ".mp4", ".avi", ".m4v", ".mov", ".webm", ".ts", ".m2ts", ".mpg", ".mpeg", ".wmv", ".flv", ".ogv"];

    private readonly string _folder;
    private readonly FileStream _inUse;
    private readonly ClientEngine _engine;
    private readonly SemaphoreSlim _reading = new(1, 1);
    private TorrentManager? _torrent;
    private Stream? _file;
    private View? _view;
    private MediaRelay? _relay;
    private bool _closed;

    /// <summary>Files are kept in a folder of their own inside the given one.</summary>
    public TorrentVideo(string folder)
    {
        _folder = Path.Combine(folder, Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(_folder);
        _inUse = new FileStream(Path.Combine(_folder, "in-use"), FileMode.Create, FileAccess.Write, FileShare.None);
        _engine = CreateEngine(_folder);
    }

    private static ClientEngine CreateEngine(string folder) => new(new EngineSettingsBuilder
    {
        CacheDirectory = Path.Combine(folder, "cache"),
        // Connects to others but does not wait for them, so neither the firewall nor the router has to be opened.
        ListenEndPoints = [],
        AllowPortForwarding = false,
        AllowLocalPeerDiscovery = false,
        DhtEndPoint = new IPEndPoint(IPAddress.Any, 0),
        MaximumUploadRate = UploadLimit,
    }.ToSettings());

    /// <summary>The address for the player, once open.</summary>
    public string? Url => _relay?.Url;
    public string? FileName { get; private set; }
    public int Peers => _torrent?.OpenConnections ?? 0;
    public long BytesPerSecond => _torrent?.Monitor.DownloadRate ?? 0;

    /// <summary>Finds others who have the torrent and gets ready to play. Hint is the file name that the add-on gave.</summary>
    public async Task OpenAsync(TorrentLink link, string? hint, Episode? episode, CancellationToken ct)
    {
        try
        {
            var torrent = _torrent = await _engine.AddStreamingAsync(Magnet(link), _folder).ConfigureAwait(false);
            var file = await FindVideoAsync(torrent, link, hint, episode, _folder, ct).ConfigureAwait(false);
            if (new DriveInfo(Path.GetFullPath(_folder)).AvailableFreeSpace < file.Length + SpareSpace)
                throw new TorrentException($"This video needs {file.Length / 1e9:0.0} GB of free space on this PC while it plays.");

            FileName = Path.GetFileName(file.Path);
            _file = await torrent.StreamProvider!.CreateStreamAsync(file, prebuffer: false, ct).ConfigureAwait(false);
            ct.ThrowIfCancellationRequested();
            _relay = new MediaRelay(IPAddress.Loopback, IPAddress.Loopback, () => _view = new View(this, _view), "application/octet-stream");
        }
        catch (Exception e) when (e is MonoTorrent.TorrentException or IOException or UnauthorizedAccessException or InvalidOperationException)
        {
            throw new TorrentException($"This torrent could not be opened. {e.Message}");
        }
    }

    private static MagnetLink Magnet(TorrentLink link) => new(InfoHash.FromHex(link.InfoHash), announceUrls: [.. link.Trackers]);

    /// <summary>Starts the torrent and leaves out every file except the video.</summary>
    private static async Task<ITorrentManagerFile> FindVideoAsync(TorrentManager torrent, TorrentLink link, string? hint, Episode? episode, string folder, CancellationToken ct)
    {
        await torrent.StartAsync().ConfigureAwait(false);
        using (var limit = CancellationTokenSource.CreateLinkedTokenSource(ct))
        {
            limit.CancelAfter(SearchTime);
            try { await torrent.WaitForMetadataAsync(limit.Token).ConfigureAwait(false); }
            catch (OperationCanceledException) when (!ct.IsCancellationRequested)
            {
                throw new TorrentException("Nobody who shares this torrent could be reached.");
            }
        }

        var files = torrent.Files;
        if (Choose([.. files.Select(f => (f.Path, f.Length))], link.FileIndex, hint, episode) is not { } index)
            throw new TorrentException("This torrent has no video that can be played.");
        var file = files[index];
        // The names come from strangers.
        if (!Path.GetFullPath(file.FullPath).StartsWith(Path.GetFullPath(folder) + Path.DirectorySeparatorChar, StringComparison.Ordinal))
            throw new TorrentException("This torrent has an unsafe file name.");
        foreach (var other in files.Where(f => f != file)) await torrent.SetFilePriorityAsync(other, Priority.DoNotDownload).ConfigureAwait(false);
        return file;
    }

    public delegate void SaveProgress(long bytes, long total, long bytesPerSecond, int peers);

    /// <summary>
    /// Downloads the whole video into the folder and returns its path. What is there from an earlier attempt is used again.
    /// </summary>
    /// <param name="checkSpace">Gets the number of bytes still missing, and throws if they do not fit.</param>
    public static async Task<string> SaveAsync(TorrentLink link, string? hint, Episode? episode, string folder, SaveProgress report, Action<long> checkSpace, CancellationToken ct)
    {
        for (var attempt = 1; ; attempt++)
        {
            try { return await SaveOnceAsync(link, hint, episode, folder, report, checkSpace, ct).ConfigureAwait(false); }
            // MonoTorrent now and then trips over a timer of its own that has just ended. What is on disk stays good.
            catch (ObjectDisposedException) when (attempt < SaveAttempts) { ct.ThrowIfCancellationRequested(); }
            catch (Exception e) when (e is MonoTorrent.TorrentException or InvalidOperationException)
            {
                throw new TorrentException($"This torrent could not be saved. {e.Message}");
            }
        }
    }

    private const int SaveAttempts = 3;

    private static async Task<string> SaveOnceAsync(TorrentLink link, string? hint, Episode? episode, string folder, SaveProgress report, Action<long> checkSpace, CancellationToken ct)
    {
        Directory.CreateDirectory(folder);
        using var engine = CreateEngine(folder);
        try
        {
            var torrent = await engine.AddAsync(Magnet(link), folder).ConfigureAwait(false);
            var file = await FindVideoAsync(torrent, link, hint, episode, folder, ct).ConfigureAwait(false);
            for (var spaceChecked = false; ; await Task.Delay(500, ct).ConfigureAwait(false))
            {
                if (torrent.State == TorrentState.Error)
                    throw new TorrentException($"The torrent stopped. {torrent.Error?.Exception.Message}");
                // First it checks what is already there.
                if (torrent.State == TorrentState.Hashing) continue;
                var bytes = (long)(file.BitField.PercentComplete / 100 * file.Length);
                if (!spaceChecked) checkSpace(file.Length - bytes);
                spaceChecked = true;
                report(bytes, file.Length, torrent.Monitor.DownloadRate, torrent.OpenConnections);
                ct.ThrowIfCancellationRequested();
                if (file.BitField.AllTrue) break;
            }
            await engine.StopAllAsync(TimeSpan.FromSeconds(5)).ConfigureAwait(false);
            return file.FullPath;
        }
        finally
        {
            try { await engine.StopAllAsync(TimeSpan.FromSeconds(3)).ConfigureAwait(false); }
            catch (Exception e) when (e is MonoTorrent.TorrentException or IOException or InvalidOperationException or OperationCanceledException) { }
        }
    }

    internal static bool IsVideo(string? extension) => VideoTypes.Contains(extension, StringComparer.OrdinalIgnoreCase);

    /// <summary>Picks the add-on's file if it is a video, else the named one, the episode, or the largest video.</summary>
    /// <param name="sure">Gives up instead of taking the largest video when another could be the episode.</param>
    public static int? Choose(IReadOnlyList<(string Path, long Length)> files, int? index, string? hint, Episode? episode, bool sure = false)
    {
        var videos = Enumerable.Range(0, files.Count)
            .Where(i => IsVideo(Path.GetExtension(files[i].Path))).ToList();
        if (videos.Count == 0) return null;
        if (index is { } known && videos.Contains(known)) return known;
        var named = videos.FindIndex(i => hint is not null && Name(i).Equals(hint, StringComparison.OrdinalIgnoreCase));
        if (named >= 0) return videos[named];
        if (episode is { Season: { } season, Number: { } number })
        {
            var matching = videos.Where(i => EpisodeCode().Matches(Name(i))
                .Any(m => int.Parse(m.Groups[1].Value) == season && int.Parse(m.Groups[2].Value) == number)).ToList();
            if (matching.Count > 0) videos = matching;
            else if (sure && videos.Count > 1) return null;
        }
        return videos.MaxBy(i => files[i].Length);

        string Name(int i) => files[i].Path.Split('/', '\\')[^1];
    }

    public async ValueTask DisposeAsync()
    {
        if (_closed) return;
        _closed = true;
        _relay?.Dispose();
        _view?.Dispose();
        try { await _engine.StopAllAsync(TimeSpan.FromSeconds(3)).ConfigureAwait(false); }
        catch (Exception e) when (e is MonoTorrent.TorrentException or IOException or InvalidOperationException or OperationCanceledException) { }
        if (_file is not null) await _file.DisposeAsync().ConfigureAwait(false);
        _engine.Dispose();
        await _inUse.DisposeAsync().ConfigureAwait(false);
        Delete(_folder);
    }

    /// <summary>Removes what an app that ended early has left behind, but nothing that is still in use.</summary>
    public static void CleanUp(string folder)
    {
        if (!Directory.Exists(folder)) return;
        foreach (var old in Directory.GetDirectories(folder)) Delete(old);
    }

    private static void Delete(string folder)
    {
        try
        {
            File.Delete(Path.Combine(folder, "in-use")); // Fails while another copy of the app has it open.
            Directory.Delete(folder, recursive: true);
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException) { }
    }

    [GeneratedRegex(@"[sS](\d{1,2})[ ._-]*[eE](\d{1,3})|\b(?<1>\d{1,2})x(?<2>\d{2,3})\b")]
    private static partial Regex EpisodeCode();

    /// <summary>
    /// One request of the player. The torrent allows a single stream, which has to follow the newest request: that is
    /// where the user has just jumped to.
    /// </summary>
    private sealed class View : Stream
    {
        private readonly TorrentVideo _video;
        private readonly CancellationTokenSource _replaced = new();

        public View(TorrentVideo video, View? older)
        {
            _video = video;
            older?._replaced.Cancel();
        }

        public override long Length => _video._file!.Length;
        public override long Position { get; set; }
        public override bool CanRead => true;
        public override bool CanSeek => true;
        public override bool CanWrite => false;

        public override async ValueTask<int> ReadAsync(Memory<byte> buffer, CancellationToken cancellationToken = default)
        {
            using var either = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken, _replaced.Token);
            await _video._reading.WaitAsync(either.Token).ConfigureAwait(false);
            try
            {
                var file = _video._file!;
                if (file.Position != Position) file.Position = Position;
                var read = await file.ReadAsync(buffer, either.Token).ConfigureAwait(false);
                Position += read;
                return read;
            }
            finally { _video._reading.Release(); }
        }

        protected override void Dispose(bool disposing)
        {
            _replaced.Cancel();
            base.Dispose(disposing);
        }

        public override int Read(byte[] buffer, int offset, int count) => throw new NotSupportedException();
        public override long Seek(long offset, SeekOrigin origin) => throw new NotSupportedException();
        public override void SetLength(long value) => throw new NotSupportedException();
        public override void Write(byte[] buffer, int offset, int count) => throw new NotSupportedException();
        public override void Flush() { }
    }
}
