using System.Net;
using System.Net.Http.Headers;
using System.Text;
using System.Text.Json.Serialization;

namespace Fernlight.Core;

public enum DownloadState { Waiting, Running, Paused, Done, Failed }

/// <summary>A video that is, or will be, stored on this PC.</summary>
public sealed record Download
{
    public required string Id { get; init; }
    /// <summary>The account and profile it was saved with. Empty without an account.</summary>
    public string Owner { get; set; } = "";
    public required MediaItem Item { get; init; }
    public required string VideoId { get; init; }
    public Episode? Episode { get; init; }
    public required StreamSource Source { get; init; }
    /// <summary>Where the finished video belongs.</summary>
    public required string File { get; init; }
    public DownloadState State { get; init; }
    public long Bytes { get; init; }
    public long? Total { get; init; }
    public string? Problem { get; init; }
    public IReadOnlyList<SubtitleTrack> Subtitles { get; set; } = [];
    public DateTimeOffset AddedAt { get; init; }

    [JsonIgnore] public PlaybackTarget Target => new(Item, VideoId, Episode);
    [JsonIgnore] public long BytesPerSecond { get; init; }
    /// <summary>For torrents: how many others are connected.</summary>
    [JsonIgnore] public int? Peers { get; init; }
    [JsonIgnore] public double Fraction => State == DownloadState.Done ? 1 : Total is > 0 ? Math.Clamp((double)Bytes / Total.Value, 0, 1) : 0;
    [JsonIgnore] public bool IsActive => State is DownloadState.Waiting or DownloadState.Running;
    [JsonIgnore] public bool IsPlayable => State == DownloadState.Done && System.IO.File.Exists(File);

    /// <summary>The stored video, as a source for the player.</summary>
    public StreamSource Local() => new()
    {
        Kind = SourceKind.Direct,
        AddonName = "Saved on this PC",
        Url = new Uri(File).AbsoluteUri,
        FileName = Path.GetFileName(File),
        Group = Source.Group,
        Subtitles = [.. Subtitles.Where(s => System.IO.File.Exists(new Uri(s.Url).LocalPath))],
    };
}

/// <summary>The download cannot go on without the user.</summary>
public sealed class DownloadException(string message) : SourceException(message);

/// <summary>What the downloads need from the rest of the app.</summary>
public sealed record DownloadHelp
{
    /// <summary>The folder for new downloads.</summary>
    public required Func<string> Folder { get; init; }
    /// <summary>Turns a source into one with a link, if there is a way. Asked again for every attempt, because links expire.</summary>
    public Func<StreamSource, Episode?, CancellationToken, Task<StreamSource>> Resolve { get; init; } = (source, _, _) => Task.FromResult(source);
    public Func<Download, CancellationToken, Task<IReadOnlyList<SubtitleTrack>>> Subtitles { get; init; } = (_, _) => Task.FromResult<IReadOnlyList<SubtitleTrack>>([]);
    public Func<int, TimeSpan> RetryDelay { get; init; } = attempt => TimeSpan.FromSeconds(Math.Min(60, 1 << Math.Min(attempt, 6)));
}

/// <summary>
/// Saves videos in the background, two at a time. Everything unfinished is remembered and goes on the next time the app runs.
/// </summary>
public sealed class DownloadManager
{
    private const int AtOnce = 2, MaxAttempts = 30, MaxSubtitleBytes = 5 * 1024 * 1024;
    private const long SpareSpace = 512L * 1024 * 1024;
    private static readonly TimeSpan Silence = TimeSpan.FromSeconds(60);
    private static readonly string[] Unsavable = ["application/vnd.apple.mpegurl", "application/x-mpegurl", "audio/mpegurl", "audio/x-mpegurl", "application/dash+xml"];

    private readonly Lock _gate = new();
    private readonly JsonFile<List<Download>> _file;
    private readonly HttpClient _http;
    private readonly DownloadHelp _help;
    private readonly string _torrents;
    private readonly List<Download> _all;
    private readonly Dictionary<string, Job> _jobs = [];
    private bool _stopping;

    /// <summary>Holds a running download's figures, which change too often to store.</summary>
    private sealed class Job
    {
        public CancellationTokenSource Cancel { get; } = new();
        public Task Task = Task.CompletedTask;
        public long Bytes, Speed;
        public long? Total;
        public int? Peers;
        public string? Problem;
    }

    public DownloadManager(string root, HttpClient http, DownloadHelp help)
    {
        (_http, _help) = (http, help);
        _torrents = Path.Combine(root, "saving");
        _file = new(Path.Combine(root, "downloads.json"));
        // What was running when the app ended goes on.
        _all = [.. _file.Load().Select(d => d.State == DownloadState.Running ? d with { State = DownloadState.Waiting } : d)];
    }

    /// <summary>Raised on any thread when a download is added, removed or changes its state. Progress has to be asked for.</summary>
    public event Action? Changed;

    /// <summary>Raised on any thread when a video is complete.</summary>
    public event Action<Download>? Finished;

    /// <summary>Newest first, with the latest figures.</summary>
    public IReadOnlyList<Download> All
    {
        get { lock (_gate) return [.. _all.Select(Now)]; }
    }

    public bool HasActive
    {
        get { lock (_gate) return _all.Exists(d => d.IsActive); }
    }

    public void Start() => Pump();

    /// <summary>The finished download of a film or episode.</summary>
    public Download? Find(PlaybackTarget target, string owner)
    {
        lock (_gate) return _all.Find(d => d.Owner == owner && d.Target.Key == target.Key && d.IsPlayable);
    }

    /// <summary>All downloads of a film or series, finished or not.</summary>
    public IReadOnlyList<Download> For(MediaItem item, string owner)
    {
        lock (_gate) return [.. _all.Where(d => d.Owner == owner && d.Item.Id == item.Id).Select(Now)];
    }

    /// <summary>
    /// The saved episodes that follow without a gap, for the time when no add-on can say what comes next.
    /// </summary>
    public IReadOnlyList<Episode> Following(Download download)
    {
        if (download.Episode is not { Number: { } number } first) return [];
        List<Episode> list = [first];
        lock (_gate)
        {
            while (_all.Find(d => d.Owner == download.Owner && d.Item.Id == download.Item.Id && d.IsPlayable
                && d.Episode is { } e && e.Season == first.Season && e.Number == number + 1)?.Episode is { } next)
            {
                list.Add(next);
                number++;
            }
        }
        return list;
    }

    /// <summary>Why a source cannot be saved, or null if it is worth trying.</summary>
    public static string? WhyNot(StreamSource source) =>
        source.Torrent is not null ? null
        : source.ServerId is not null ? null
        : source.Kind != SourceKind.Direct || !Uri.TryCreate(source.Url, UriKind.Absolute, out var uri) || uri.Scheme is not ("http" or "https") ? "This kind of source cannot be saved."
        : Path.GetExtension(uri.AbsolutePath).ToLowerInvariant() is ".m3u8" or ".mpd" ? "This is a live-style stream in many pieces, which cannot be saved yet."
        : null;

    /// <summary>Queues a video. An earlier download of the same film or episode is replaced.</summary>
    public Download Add(PlaybackTarget target, StreamSource source, string owner, DateTimeOffset now)
    {
        if (WhyNot(source) is { } reason) throw new DownloadException(reason);
        Download added;
        lock (_gate)
        {
            foreach (var old in _all.Where(d => d.Owner == owner && d.Target.Key == target.Key).ToList()) Drop(old);
            added = new Download
            {
                Id = Guid.NewGuid().ToString("N"),
                Owner = owner,
                Item = target.Item,
                VideoId = target.VideoId,
                Episode = target.Episode is { } episode ? episode with { Streams = [] } : null,
                Source = source,
                File = FreePath(Path.Combine(_help.Folder(), FileNameFor(target, source))),
                Total = source.SizeBytes,
                AddedAt = now,
            };
            _all.Insert(0, added);
            Save();
        }
        Pump();
        return added;
    }

    public void Pause(string id) => Set(id, d => d.State is DownloadState.Done or DownloadState.Failed ? d : d with { State = DownloadState.Paused, Problem = null }, stop: true);

    /// <summary>Goes on after a pause or a failure.</summary>
    public void Resume(string id) => Set(id, d => d.State is DownloadState.Paused or DownloadState.Failed ? d with { State = DownloadState.Waiting, Problem = null } : d, stop: false);

    /// <summary>Stops it if need be, and deletes the video.</summary>
    public void Remove(string id)
    {
        lock (_gate)
        {
            if (_all.Find(d => d.Id == id) is not { } download) return;
            Drop(download);
            Save();
        }
        Pump();
    }

    /// <summary>Ends all transfers, which go on at the next start.</summary>
    public async Task StopAsync()
    {
        Task[] tasks;
        lock (_gate)
        {
            _stopping = true;
            foreach (var job in _jobs.Values) job.Cancel.Cancel();
            tasks = [.. _jobs.Values.Select(j => j.Task)];
        }
        await Task.WhenAll(tasks).ConfigureAwait(false);
    }

    private Download Now(Download download) => _jobs.TryGetValue(download.Id, out var job) && download.State == DownloadState.Running
        ? download with { Bytes = job.Bytes, Total = job.Total ?? download.Total, BytesPerSecond = job.Speed, Peers = job.Peers, Problem = job.Problem }
        : download;

    private void Set(string id, Func<Download, Download> change, bool stop)
    {
        lock (_gate)
        {
            var index = _all.FindIndex(d => d.Id == id);
            if (index < 0) return;
            _all[index] = change(Now(_all[index]));
            if (stop && _jobs.TryGetValue(id, out var job)) job.Cancel.Cancel();
            Save();
        }
        Pump();
    }

    /// <summary>Forgets a download. Its files go once nothing writes to them any more.</summary>
    private void Drop(Download download)
    {
        _all.Remove(download);
        if (_jobs.TryGetValue(download.Id, out var job))
        {
            job.Cancel.Cancel();
            _ = job.Task.ContinueWith(_ => DeleteFiles(download), TaskScheduler.Default);
        }
        else DeleteFiles(download);
    }

    private void Save()
    {
        try { _file.Save(_all); }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException) { }
    }

    private void Pump()
    {
        lock (_gate)
        {
            // One that is still stopping keeps its place, so that nobody else writes to its file.
            while (!_stopping && _jobs.Count < AtOnce && _all.FindLast(d => d.State == DownloadState.Waiting && !_jobs.ContainsKey(d.Id)) is { } next)
            {
                var job = _jobs[next.Id] = new Job { Bytes = next.Bytes, Total = next.Total };
                _all[_all.IndexOf(next)] = next with { State = DownloadState.Running, Problem = null };
                job.Task = Task.Run(() => RunAsync(next, job));
            }
            Save();
        }
        Changed?.Invoke();
    }

    private async Task RunAsync(Download download, Job job)
    {
        Func<Download, Download> end;
        Download? done = null;
        try
        {
            Directory.CreateDirectory(Path.GetDirectoryName(download.File)!);
            await FetchAsync(download, job).ConfigureAwait(false);
            var size = new FileInfo(download.File).Length;
            var subtitles = await SaveSubtitlesAsync(download, job.Cancel.Token).ConfigureAwait(false);
            end = d => done = d with { State = DownloadState.Done, Bytes = size, Total = size, Subtitles = subtitles };
        }
        catch (OperationCanceledException) { end = d => d with { Bytes = job.Bytes, Total = job.Total ?? d.Total }; }
        catch (Exception e) when (e is SourceException or IOException or UnauthorizedAccessException or HttpRequestException)
        {
            end = d => d with { State = DownloadState.Failed, Problem = e.Message, Bytes = job.Bytes, Total = job.Total ?? d.Total };
        }
        catch (Exception e)
        {
            // Nobody waits for this task, so an unexpected error has to show up in the list.
            end = d => d with { State = DownloadState.Failed, Problem = $"Something went wrong. {e.Message}", Bytes = job.Bytes };
        }

        lock (_gate)
        {
            _jobs.Remove(download.Id);
            var index = _all.FindIndex(d => d.Id == download.Id);
            // After a pause or while the app closes the state has been decided already.
            if (index >= 0)
            {
                var state = _all[index].State;
                var next = end(_all[index]);
                _all[index] = state == DownloadState.Paused && next.State == DownloadState.Failed ? next with { State = state, Problem = null } : next;
            }
        }
        Pump();
        if (done is not null) Finished?.Invoke(done);
    }

    private async Task FetchAsync(Download download, Job job)
    {
        if (File.Exists(download.File)) return; // The app ended between the video and its subtitles.
        var (ct, part) = (job.Cancel.Token, download.File + ".part");
        for (var attempt = 0; ;)
        {
            var before = job.Bytes;
            try
            {
                var source = await _help.Resolve(download.Source, download.Episode, ct).ConfigureAwait(false);
                job.Problem = null;
                if (source.Torrent is { } link && source.Url is null) await SaveTorrentAsync(download, link, job).ConfigureAwait(false);
                else
                {
                    await CopyWebAsync(source, part, job).ConfigureAwait(false);
                    File.Move(part, download.File, overwrite: true);
                }
                return;
            }
            // A timeout ends as a cancellation that the user did not ask for.
            catch (Exception e) when (!ct.IsCancellationRequested && e is HttpRequestException or IOException or OperationCanceledException or ServiceException { IsTemporary: true })
            {
                attempt = job.Bytes > before ? 1 : attempt + 1;
                if (IsFull(e)) throw new DownloadException("There is not enough space on the drive.");
                if (attempt > MaxAttempts) throw new DownloadException("The connection was lost and did not come back.");
                (job.Speed, job.Problem) = (0, "The connection was lost. Trying again.");
                await Task.Delay(_help.RetryDelay(attempt), ct).ConfigureAwait(false);
            }
        }
    }

    private static bool IsFull(Exception e) => e is IOException && (e.HResult & 0xFFFF) is 0x70 or 0x27;

    private static void CheckSpace(string path, long needed)
    {
        if (new DriveInfo(Path.GetPathRoot(Path.GetFullPath(path))!).AvailableFreeSpace < needed + SpareSpace)
            throw new DownloadException($"This video needs {needed / 1e9:0.0} GB more free space on the drive.");
    }

    private async Task SaveTorrentAsync(Download download, TorrentLink link, Job job)
    {
        var folder = Path.Combine(_torrents, download.Id);
        var file = await TorrentVideo.SaveAsync(link, download.Source.FileName, download.Episode, folder, (bytes, total, speed, peers) =>
        {
            (job.Bytes, job.Total, job.Speed, job.Peers) = (bytes, total, speed, peers);
        }, needed => CheckSpace(folder, needed), job.Cancel.Token).ConfigureAwait(false);
        // Another drive means copying, which must not leave half a file under the final name.
        await Task.Run(() => File.Move(file, download.File + ".part", overwrite: true)).ConfigureAwait(false);
        File.Move(download.File + ".part", download.File, overwrite: true);
        DeleteFolder(folder);
    }

    /// <summary>Goes on from what an earlier attempt has left, if the server allows it.</summary>
    private async Task CopyWebAsync(StreamSource source, string part, Job job)
    {
        var ct = job.Cancel.Token;
        if (WhyNot(source) is { } reason) throw new DownloadException(reason);
        var have = File.Exists(part) ? new FileInfo(part).Length : 0;
        var response = await AskAsync(source, have, ct).ConfigureAwait(false);
        var total = response.Content.Headers.ContentRange?.Length;
        if (have > 0 && (response.StatusCode != HttpStatusCode.PartialContent || response.Content.Headers.ContentRange?.From != have || (job.Total is { } known && total is not null && total != known && known != source.SizeBytes)))
        {
            // The server starts from the beginning, or offers a different file than before.
            var again = response.StatusCode != HttpStatusCode.OK;
            have = 0;
            if (again)
            {
                response.Dispose();
                response = await AskAsync(source, 0, ct).ConfigureAwait(false);
            }
        }
        using (response)
        {
            if (!response.IsSuccessStatusCode)
            {
                var code = (int)response.StatusCode;
                if (code is 408 or 429 or >= 500) throw new HttpRequestException($"Error {code}");
                throw new DownloadException($"The link does not work any more (error {code}). Remove it and choose another source.");
            }
            if (response.Content.Headers.ContentType?.MediaType?.ToLowerInvariant() is { } type)
            {
                if (Unsavable.Contains(type)) throw new DownloadException("This is a live-style stream in many pieces, which cannot be saved yet.");
                if (type is "text/html" or "application/json") throw new DownloadException("The link leads to a web page instead of a video.");
            }
            total = have > 0 ? response.Content.Headers.ContentRange?.Length : response.Content.Headers.ContentLength;
            job.Total = total;
            if (total is { } size) CheckSpace(part, size - have);

            await using var from = await response.Content.ReadAsStreamAsync(ct).ConfigureAwait(false);
            await using var to = new FileStream(part, have > 0 ? FileMode.Append : FileMode.Create, FileAccess.Write, FileShare.Read, 1 << 16, useAsync: true);
            var meter = new Meter(job);
            job.Bytes = have;
            var buffer = new byte[1 << 18];
            using var limit = CancellationTokenSource.CreateLinkedTokenSource(ct);
            while (true)
            {
                limit.CancelAfter(Silence);
                var read = await from.ReadAsync(buffer, limit.Token).ConfigureAwait(false);
                if (read == 0) break;
                await to.WriteAsync(buffer.AsMemory(0, read), ct).ConfigureAwait(false);
                job.Bytes += read;
                meter.Count(read);
            }
            // A connection that ends early must not pass for a complete video.
            if (total is { } whole && job.Bytes < whole) throw new IOException("The connection ended early.");
        }
    }

    private async Task<HttpResponseMessage> AskAsync(StreamSource source, long from, CancellationToken ct)
    {
        using var request = new HttpRequestMessage(HttpMethod.Get, source.Url);
        foreach (var (name, value) in source.RequestHeaders) request.Headers.TryAddWithoutValidation(name, value);
        if (from > 0) request.Headers.Range = new RangeHeaderValue(from, null);
        using var limit = CancellationTokenSource.CreateLinkedTokenSource(ct);
        limit.CancelAfter(Silence);
        return await _http.SendAsync(request, HttpCompletionOption.ResponseHeadersRead, limit.Token).ConfigureAwait(false);
    }

    /// <summary>Measures the speed over a few seconds.</summary>
    private sealed class Meter(Job job)
    {
        private long _since = Environment.TickCount64, _bytes;

        public void Count(int bytes)
        {
            _bytes += bytes;
            var elapsed = Environment.TickCount64 - _since;
            if (elapsed < 2000) return;
            job.Speed = _bytes * 1000 / elapsed;
            (_since, _bytes) = (Environment.TickCount64, 0);
        }
    }

    // Subtitles

    /// <summary>Puts them next to the video, where other players find them too. The video does not depend on them.</summary>
    private async Task<IReadOnlyList<SubtitleTrack>> SaveSubtitlesAsync(Download download, CancellationToken ct)
    {
        List<SubtitleTrack> saved = [];
        using var limit = CancellationTokenSource.CreateLinkedTokenSource(ct);
        limit.CancelAfter(TimeSpan.FromMinutes(2));
        try
        {
            foreach (var track in await _help.Subtitles(download, limit.Token).ConfigureAwait(false))
            {
                if (await ReadSubtitleAsync(track.Url, limit.Token).ConfigureAwait(false) is not var (bytes, extension)) continue;
                var language = Clean(track.Language);
                var path = $"{Path.ChangeExtension(download.File, null)}.{(language.Length > 0 ? language : "und")}.{saved.Count + 1}{extension}";
                await File.WriteAllBytesAsync(path, bytes, ct).ConfigureAwait(false);
                saved.Add(track with { Url = new Uri(path).AbsoluteUri });
            }
        }
        catch (Exception e) when (!ct.IsCancellationRequested && e is OperationCanceledException or IOException or UnauthorizedAccessException or AddonException) { }
        return saved;
    }

    private async Task<(byte[] Bytes, string Extension)?> ReadSubtitleAsync(string url, CancellationToken ct)
    {
        if (!Uri.TryCreate(url, UriKind.Absolute, out var uri) || uri.Scheme is not ("http" or "https")) return null;
        try
        {
            using var limit = CancellationTokenSource.CreateLinkedTokenSource(ct);
            limit.CancelAfter(TimeSpan.FromSeconds(20));
            using var response = await _http.GetAsync(uri, HttpCompletionOption.ResponseHeadersRead, limit.Token).ConfigureAwait(false);
            if (!response.IsSuccessStatusCode || response.Content.Headers.ContentLength > MaxSubtitleBytes) return null;
            await using var stream = await response.Content.ReadAsStreamAsync(limit.Token).ConfigureAwait(false);
            using var memory = new MemoryStream();
            var buffer = new byte[1 << 14];
            for (int read; (read = await stream.ReadAsync(buffer, limit.Token).ConfigureAwait(false)) > 0;)
            {
                memory.Write(buffer, 0, read);
                if (memory.Length > MaxSubtitleBytes) return null;
            }
            var bytes = memory.ToArray();
            var start = Encoding.Latin1.GetString(bytes, 0, Math.Min(bytes.Length, 4096)).Replace("\0", "");
            var extension = start.Contains("WEBVTT") ? ".vtt" : start.Contains("[Script Info]") ? ".ass" : start.Contains("-->") ? ".srt" : null;
            return extension is null ? null : (bytes, extension);
        }
        catch (Exception e) when (!ct.IsCancellationRequested && e is HttpRequestException or IOException or OperationCanceledException) { return null; }
    }

    /// <summary>All that came with the source, then a few in the wished languages, and one in each other language.</summary>
    public static IReadOnlyList<SubtitleTrack> ChooseSubtitles(IReadOnlyList<SubtitleTrack> own, IReadOnlyList<SubtitleTrack> found, string wished)
    {
        const int limit = 20, perWish = 3;
        var wishes = wished.Split(',', StringSplitOptions.TrimEntries | StringSplitOptions.RemoveEmptyEntries);
        var groups = found.GroupBy(s => s.Language, StringComparer.OrdinalIgnoreCase).ToList();
        var first = groups.Where(g => IsWished(g.Key)).SelectMany(g => g.Take(perWish));
        var rest = groups.Where(g => !IsWished(g.Key)).Select(g => g.First());
        return [.. own.Concat(first).Concat(rest).DistinctBy(s => s.Url).Take(limit)];

        // "en" also stands for "eng" and "English".
        bool IsWished(string language) => wishes.Any(w => language.StartsWith(w, StringComparison.OrdinalIgnoreCase) || w.StartsWith(language, StringComparison.OrdinalIgnoreCase));
    }

    // Names and files

    /// <summary>For example "Title\Title S01E02 Episode.mkv".</summary>
    public static string FileNameFor(PlaybackTarget target, StreamSource source)
    {
        var title = Clean(target.Item.Name) is { Length: > 0 } known ? known : "Video";
        var name = target.Episode is { } e
            ? $"{title} {(e.Season is { } s ? $"S{s:00}" : "")}{(e.Number is { } n ? $"E{n:00}" : "")} {Clean(e.Title)}".Trim()
            : title;
        var extension = new[] { source.FileName, Uri.TryCreate(source.Url, UriKind.Absolute, out var uri) ? Uri.UnescapeDataString(uri.AbsolutePath) : null }
            .Select(f => Path.GetExtension(f)?.ToLowerInvariant()).FirstOrDefault(TorrentVideo.IsVideo) ?? ".mkv";
        return Path.Combine(title, (name.Length > 120 ? name[..120].TrimEnd(' ', '.') : name) + extension);
    }

    /// <summary>Leaves only what Windows accepts in a file name.</summary>
    private static string Clean(string text)
    {
        var clean = new string([.. text.Select(c => c < ' ' || "<>:\"/\\|?*".Contains(c) ? ' ' : c)]);
        clean = string.Join(' ', clean.Split(' ', StringSplitOptions.RemoveEmptyEntries)).Trim(' ', '.');
        if (clean.Length > 80) clean = clean[..80].TrimEnd(' ', '.');
        var stem = clean.Split('.')[0].ToUpperInvariant();
        return stem is "CON" or "PRN" or "AUX" or "NUL" || (stem.Length == 4 && stem[..3] is "COM" or "LPT" && char.IsDigit(stem[^1])) ? $"_{clean}" : clean;
    }

    private string FreePath(string path)
    {
        var (stem, extension) = (Path.ChangeExtension(path, null), Path.GetExtension(path));
        for (var i = 2; File.Exists(path) || File.Exists(path + ".part") || _all.Exists(d => d.File.Equals(path, StringComparison.OrdinalIgnoreCase)); i++) path = $"{stem} ({i}){extension}";
        return path;
    }

    private void DeleteFiles(Download download)
    {
        if (TryDelete(download)) return;
        // Windows does not delete a file while a player still has it open, which can take a moment to end.
        _ = Task.Run(async () =>
        {
            for (var i = 0; i < 20 && !TryDelete(download); i++) await Task.Delay(1000).ConfigureAwait(false);
        });
    }

    private bool TryDelete(Download download)
    {
        DeleteFolder(Path.Combine(_torrents, download.Id));
        try
        {
            if (!Directory.Exists(Path.GetDirectoryName(download.File))) return true;
            File.Delete(download.File);
            File.Delete(download.File + ".part");
            foreach (var track in download.Subtitles) File.Delete(new Uri(track.Url).LocalPath);
            // Only the title's own folder, and only if nothing else is in it.
            if (Path.GetDirectoryName(download.File) is { } folder && Directory.Exists(folder) && !Directory.EnumerateFileSystemEntries(folder).Any()) Directory.Delete(folder);
            return true;
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException) { return false; }
    }

    private static void DeleteFolder(string folder)
    {
        try { if (Directory.Exists(folder)) Directory.Delete(folder, recursive: true); }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException) { }
    }
}
