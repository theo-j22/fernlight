using System.Net;
using System.Net.Http.Headers;

namespace Fernlight.Core.Tests;

public class DownloadTests : IDisposable
{
    private static readonly DateTimeOffset Now = new(2026, 12, 22, 12, 0, 0, TimeSpan.Zero);
    private readonly string _root = Directory.CreateTempSubdirectory("downloads").FullName;
    private readonly Server _server = new();

    private string Videos => Path.Combine(_root, "videos");

    public void Dispose() => Directory.Delete(_root, recursive: true);

    private DownloadManager Manager(DownloadHelp? help = null) => new(_root, new HttpClient(_server), (help ?? new DownloadHelp { Folder = () => Videos }) with
    {
        RetryDelay = _ => TimeSpan.FromMilliseconds(5),
    });

    private static PlaybackTarget Film(string id = "tt1", string name = "A: Film?") => new(new MediaItem { Id = id, Type = "movie", Name = name }, id);
    private static PlaybackTarget Part(int number) => new(new MediaItem { Id = "tt9", Type = "series", Name = "Show" }, $"tt9:1:{number}",
        new Episode { Id = $"tt9:1:{number}", Title = $"Part {number}", Season = 1, Number = number });
    private static StreamSource Link(string path = "film.mp4") => new() { Kind = SourceKind.Direct, AddonName = "Test", Url = $"https://files.example/{path}" };

    private static async Task<Download> WaitAsync(DownloadManager manager, string id, Func<Download, bool> until)
    {
        for (var i = 0; i < 1000; i++, await Task.Delay(10))
            if (manager.All.FirstOrDefault(d => d.Id == id) is { } found && until(found)) return found;
        throw new TimeoutException($"Still {manager.All.FirstOrDefault(d => d.Id == id)}");
    }

    [Fact]
    public async Task Saves_a_video_with_its_subtitles_and_deletes_both()
    {
        var manager = Manager(new DownloadHelp
        {
            Folder = () => Videos,
            Subtitles = (_, _) => Task.FromResult<IReadOnlyList<SubtitleTrack>>([new("https://files.example/a.srt", "eng"), new("https://files.example/gone.srt", "ger")]),
        });
        _server.Files["a.srt"] = "1\n00:00:01,000 --> 00:00:02,000\nHi"u8.ToArray();
        var target = Film();
        var added = manager.Add(target, Link(), "", Now);
        var done = await WaitAsync(manager, added.Id, d => d.State == DownloadState.Done);

        Assert.Equal(Path.Combine(Videos, "A Film", "A Film.mp4"), done.File);
        Assert.Equal(_server.Files["film.mp4"], File.ReadAllBytes(done.File));
        var local = manager.Find(target, "")!.Local();
        Assert.Equal(new Uri(done.File).AbsoluteUri, local.Url);
        Assert.EndsWith("A%20Film.eng.1.srt", Assert.Single(local.Subtitles).Url);
        Assert.Null(manager.Find(target, "someone else"));
        Assert.NotNull(Manager().Find(target, "")); // Also after a restart.

        manager.Remove(added.Id);
        Assert.Empty(manager.All);
        Assert.Empty(Directory.GetFileSystemEntries(Videos));
    }

    [Fact]
    public async Task Goes_on_where_the_connection_broke()
    {
        _server.BreakAfter = 300_000;
        var manager = Manager();
        var done = await WaitAsync(manager, manager.Add(Film(), Link(), "", Now).Id, d => d.State == DownloadState.Done);
        Assert.Equal(_server.Files["film.mp4"], File.ReadAllBytes(done.File));
        Assert.True(_server.Starts.Count > 1);
        Assert.Equal(300_000, _server.Starts[1]);
    }

    [Fact]
    public async Task Starts_over_when_the_server_cannot_resume()
    {
        _server.BreakAfter = 700_000;
        _server.IgnoresRanges = true;
        var manager = Manager();
        var id = manager.Add(Film(), Link(), "", Now).Id;
        await WaitAsync(manager, id, d => d.Problem is not null);
        _server.BreakAfter = null;
        var done = await WaitAsync(manager, id, d => d.State == DownloadState.Done);
        Assert.Equal(_server.Files["film.mp4"], File.ReadAllBytes(done.File));
    }

    [Theory]
    [InlineData("gone.mp4", null, "does not work any more")]
    [InlineData("film.mp4", "text/html", "web page")]
    [InlineData("film.mp4", "application/vnd.apple.mpegurl", "many pieces")]
    public async Task Says_why_it_cannot_go_on(string path, string? type, string problem)
    {
        _server.ContentType = type;
        var manager = Manager();
        var failed = await WaitAsync(manager, manager.Add(Film(), Link(path), "", Now).Id, d => d.State == DownloadState.Failed);
        Assert.Contains(problem, failed.Problem);
        Assert.False(File.Exists(failed.File));
    }

    [Fact]
    public async Task Pauses_goes_on_and_survives_a_restart()
    {
        _server.Hold = new SemaphoreSlim(0);
        var manager = Manager();
        var id = manager.Add(Film(), Link(), "", Now).Id;
        await WaitAsync(manager, id, d => d.Bytes > 0);
        manager.Pause(id);
        var paused = await WaitAsync(manager, id, d => d.State == DownloadState.Paused);
        Assert.False(manager.HasActive);
        await Task.Delay(50);
        Assert.Equal(DownloadState.Paused, manager.All[0].State);
        Assert.True(File.Exists(paused.File + ".part"));

        manager.Resume(id);
        await WaitAsync(manager, id, d => d.State == DownloadState.Running);
        await manager.StopAsync();
        _server.Hold = null;
        var next = Manager();
        Assert.True(next.HasActive);
        next.Start();
        var done = await WaitAsync(next, id, d => d.State == DownloadState.Done);
        Assert.Equal(_server.Files["film.mp4"], File.ReadAllBytes(done.File));
    }

    [Fact]
    public async Task Runs_two_at_a_time_in_order_and_replaces_the_same_title()
    {
        _server.Hold = new SemaphoreSlim(0);
        var manager = Manager();
        var ids = Enumerable.Range(1, 3).Select(i => manager.Add(Film($"tt{i}", $"Film {i}"), Link(), "", Now.AddSeconds(i)).Id).ToList();
        Assert.Equal([DownloadState.Running, DownloadState.Running, DownloadState.Waiting], ids.Select(id => manager.All.Single(d => d.Id == id).State));
        manager.Remove(ids[0]);
        await WaitAsync(manager, ids[2], d => d.State == DownloadState.Running);
        var again = manager.Add(Film("tt2", "Film 2"), Link(), "", Now);
        Assert.Equal(2, manager.All.Count);
        Assert.DoesNotContain(manager.All, d => d.Id == ids[1]);
        Assert.NotEqual(ids[1], again.Id);
        await manager.StopAsync();
    }

    [Fact]
    public async Task Resolves_links_again_for_each_attempt()
    {
        var asked = 0;
        var manager = Manager(new DownloadHelp
        {
            Folder = () => Videos,
            Resolve = (source, _, _) => ++asked == 1 ? throw new HttpRequestException("offline") : Task.FromResult(source with { Url = "https://files.example/film.mp4" }),
        });
        var torrent = new StreamSource { Kind = SourceKind.Torrent, AddonName = "Test", FileName = "x.avi", Torrent = new TorrentLink(new string('a', 40), []) };
        var done = await WaitAsync(manager, manager.Add(Film(), torrent, "", Now).Id, d => d.State == DownloadState.Done);
        Assert.Equal(2, asked);
        Assert.EndsWith(".avi", done.File);
    }

    [Fact]
    public async Task Saves_a_torrent()
    {
        await using var seed = await Seed.StartAsync();
        var manager = Manager();
        var source = new StreamSource { Kind = SourceKind.Torrent, AddonName = "Test", Torrent = seed.Link };
        var done = await WaitAsync(manager, manager.Add(Film(), source, "", Now).Id, d => d.State is DownloadState.Done or DownloadState.Failed);
        Assert.Null(done.Problem);
        Assert.Equal(seed.Video, File.ReadAllBytes(done.File));
        Assert.Empty(Directory.GetDirectories(Path.Combine(_root, "saving")));
    }

    [Fact]
    public async Task Lists_saved_episodes_that_follow_without_a_gap()
    {
        var manager = Manager();
        foreach (var number in (int[])[1, 2, 4]) await WaitAsync(manager, manager.Add(Part(number), Link(), "", Now).Id, d => d.State == DownloadState.Done);
        Assert.Equal([1, 2], manager.Following(manager.Find(Part(1), "")!).Select(e => e.Number!.Value));
        Assert.Equal(3, manager.For(Part(1).Item, "").Count);
        Assert.EndsWith(Path.Combine("Show", "Show S01E04 Part 4.mp4"), manager.Find(Part(4), "")!.File);
    }

    [Fact]
    public void Names_are_safe_and_live_streams_are_refused()
    {
        Assert.Equal(Path.Combine("_CON", "_CON.mkv"), DownloadManager.FileNameFor(Film(name: "CON"), Link("x")));
        Assert.Equal(Path.Combine("Video", "Video.mkv"), DownloadManager.FileNameFor(Film(name: "../.."), Link("x.exe")));
        Assert.NotNull(DownloadManager.WhyNot(Link("live/index.m3u8?x=1")));
        Assert.NotNull(DownloadManager.WhyNot(Link() with { Url = "file:///c:/x.mkv" }));
        Assert.Null(DownloadManager.WhyNot(Link()));
    }

    [Fact]
    public void Prefers_wished_subtitles()
    {
        SubtitleTrack[] found = [.. new[] { "eng", "eng", "ger", "eng", "eng", "ger", "fre" }.Select((l, i) => new SubtitleTrack($"https://a.example/{i}", l))];
        var chosen = DownloadManager.ChooseSubtitles([new("https://a.example/own", "jpn")], found, "en");
        Assert.Equal(["jpn", "eng", "eng", "eng", "ger", "fre"], chosen.Select(s => s.Language));
    }

    private sealed class Server : HttpMessageHandler
    {
        public Dictionary<string, byte[]> Files { get; } = new() { ["film.mp4"] = Enumerable.Range(0, 1_000_000).Select(i => (byte)(i * 7 / 3)).ToArray() };
        public List<long> Starts { get; } = [];
        public int? BreakAfter;
        public bool IgnoresRanges;
        public string? ContentType;
        public SemaphoreSlim? Hold;

        protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken ct)
        {
            var name = request.RequestUri!.AbsolutePath.TrimStart('/');
            if (!Files.TryGetValue(name, out var file)) return Task.FromResult(new HttpResponseMessage(HttpStatusCode.NotFound));
            var from = IgnoresRanges ? 0 : request.Headers.Range?.Ranges.First().From ?? 0;
            if (name == "film.mp4") lock (Starts) Starts.Add(from);
            var content = new StreamContent(new Slow(file, from, BreakAfter is { } n ? Math.Min(file.Length, from + n) : file.Length, Hold));
            content.Headers.ContentLength = file.Length - from;
            if (ContentType is not null) content.Headers.ContentType = new MediaTypeHeaderValue(ContentType);
            if (from > 0) content.Headers.ContentRange = new ContentRangeHeaderValue(from, file.Length - 1, file.Length);
            return Task.FromResult(new HttpResponseMessage(from > 0 ? HttpStatusCode.PartialContent : HttpStatusCode.OK) { Content = content });
        }
    }

    /// <summary>Breaks off at the given place, and waits after the first piece if told to.</summary>
    private sealed class Slow(byte[] file, long from, long until, SemaphoreSlim? hold) : MemoryStream
    {
        private long _done;

        public override async ValueTask<int> ReadAsync(Memory<byte> buffer, CancellationToken cancellationToken = default)
        {
            if (_done > 0 && hold is not null) await hold.WaitAsync(cancellationToken);
            var at = from + _done;
            if (at >= until) return until < file.Length ? throw new IOException("broken") : 0;
            var count = (int)Math.Min(Math.Min(buffer.Length, 100_000), until - at);
            file.AsSpan((int)at, count).CopyTo(buffer.Span);
            _done += count;
            return count;
        }
    }
}
