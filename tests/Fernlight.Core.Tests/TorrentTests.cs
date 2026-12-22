using System.Net;
using System.Net.Http.Headers;
using System.Net.Sockets;
using MonoTorrent;
using MonoTorrent.Client;

namespace Fernlight.Core.Tests;

public class TorrentTests
{
    private const string Hash = "0123456789abcdef0123456789ABCDEF01234567";

    [Fact]
    public void Links_keep_the_hash_trackers_and_file()
    {
        var link = TorrentLink.FromStream(Hash, ["tracker:udp://a.example:80/announce", "dht:" + Hash, "tracker:file:///c:/x"], 3)!;
        Assert.Equal((Hash, 3), (link.InfoHash, link.FileIndex));
        Assert.Equal(["udp://a.example:80/announce"], link.Trackers);
        Assert.Null(TorrentLink.FromStream("not a hash", [], null));
        Assert.Equal(Hash.ToUpperInvariant(), TorrentLink.FromMagnet($"magnet:?xt=urn:btih:{Hash}&tr=http%3A%2F%2Fa.example%2Fannounce")!.InfoHash.ToUpperInvariant());
        Assert.Null(TorrentLink.FromMagnet("https://a.example"));
    }

    [Fact]
    public void Chooses_a_video_and_never_another_kind_of_file()
    {
        (string, long)[] files = [("Show/readme.exe", 900), ("Show/Show.S01E01.mkv", 50), ("Show/show 1x02.mp4", 40), ("Show/Extras.mkv", 70)];
        Assert.Equal(1, TorrentVideo.Choose(files, 1, null, null));
        Assert.Equal(3, TorrentVideo.Choose(files, 0, null, null));
        Assert.Equal(2, TorrentVideo.Choose(files, null, "SHOW 1x02.mp4", null));
        Assert.Equal(1, TorrentVideo.Choose(files, null, null, new Episode { Id = "", Title = "", Season = 1, Number = 1 }));
        Assert.Equal(2, TorrentVideo.Choose(files, null, null, new Episode { Id = "", Title = "", Season = 1, Number = 2 }));
        Assert.Null(TorrentVideo.Choose([("a.exe", 1)], 0, "a.exe", null));
    }

    /// <summary>Everything on this PC: one program shares a file, a tracker names it, and the player's side reads it.</summary>
    [Fact]
    public async Task Plays_from_another_program_and_cleans_up()
    {
        await using var seed = await Seed.StartAsync();
        var (root, video) = (seed.Root, seed.Video);
        var folder = Path.Combine(root, "torrents");
        var playing = new TorrentVideo(folder);
        using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(60));
        await playing.OpenAsync(seed.Link, null, null, limit.Token);
        Assert.Equal("film.mkv", playing.FileName);

        using var http = new HttpClient();
        // First the end, as a player does to find the index, then the whole from the start.
        Assert.Equal(video[5_900_000..], await ReadAsync(5_900_000));
        Assert.Equal(video, await ReadAsync(0));
        TorrentVideo.CleanUp(folder); // Must leave alone what is in use, on Windows by its lock.
        await playing.DisposeAsync();
        Assert.Empty(Directory.GetDirectories(folder));

        async Task<byte[]> ReadAsync(long from)
        {
            using var request = new HttpRequestMessage(HttpMethod.Get, playing.Url) { Headers = { Range = new RangeHeaderValue(from, null) } };
            using var response = await http.SendAsync(request, limit.Token);
            Assert.Equal(HttpStatusCode.PartialContent, response.StatusCode);
            return await response.Content.ReadAsByteArrayAsync(limit.Token);
        }
    }

    [Fact]
    public async Task Saves_the_whole_video_and_can_go_on_after_a_stop()
    {
        await using var seed = await Seed.StartAsync();
        var folder = Path.Combine(seed.Root, "saving");
        using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(60));

        using (var stop = new CancellationTokenSource())
        {
            await Assert.ThrowsAnyAsync<OperationCanceledException>(() =>
                TorrentVideo.SaveAsync(seed.Link, null, null, folder, (bytes, _, _, _) => stop.Cancel(), _ => { }, stop.Token));
        }
        var last = 0L;
        var missing = -1L;
        var path = await TorrentVideo.SaveAsync(seed.Link, null, null, folder, (bytes, total, _, _) => (last, _) = (bytes, total), needed => missing = needed, limit.Token);
        Assert.Equal(seed.Video, await File.ReadAllBytesAsync(path));
        Assert.Equal(seed.Video.Length, last);
        Assert.InRange(missing, 0, seed.Video.Length);
    }
}

/// <summary>Another program on this PC that shares a film, and a tracker that names it.</summary>
internal sealed class Seed : IAsyncDisposable
{
    private readonly HttpListener _tracker = new();
    private ClientEngine _engine = null!;

    public string Root { get; } = Directory.CreateTempSubdirectory("torrent").FullName;
    public byte[] Video { get; } = new byte[6_000_000];
    public TorrentLink Link { get; private set; } = null!;

    public static async Task<Seed> StartAsync()
    {
        var seed = new Seed();
        await seed.ShareAsync();
        return seed;
    }

    private async Task ShareAsync()
    {
        var shared = Directory.CreateDirectory(Path.Combine(Root, "shared", "Film")).FullName;
        new Random(1).NextBytes(Video);
        await File.WriteAllBytesAsync(Path.Combine(shared, "film.mkv"), Video);
        await File.WriteAllBytesAsync(Path.Combine(shared, "other.bin"), new byte[3_000_000]);

        var (port, trackerPort) = (FreePort(), FreePort());
        _tracker.Prefixes.Add($"http://127.0.0.1:{trackerPort}/");
        _tracker.Start();
        _ = AnswerAsync(_tracker, port);

        var torrent = Torrent.Load(await new TorrentCreator(TorrentType.V1Only).CreateAsync(new TorrentFileSource(shared)));
        Link = new TorrentLink(torrent.InfoHashes.V1!.ToHex(), [$"http://127.0.0.1:{trackerPort}/announce"]);
        _engine = new ClientEngine(new EngineSettingsBuilder
        {
            CacheDirectory = Path.Combine(Root, "seeder"), AllowPortForwarding = false, AllowLocalPeerDiscovery = false, DhtEndPoint = null,
            ListenEndPoints = new() { ["ipv4"] = new IPEndPoint(IPAddress.Loopback, port) },
        }.ToSettings());
        var seeding = await _engine.AddAsync(torrent, Path.Combine(Root, "shared"));
        await seeding.HashCheckAsync(autoStart: true);
    }

    public async ValueTask DisposeAsync()
    {
        await _engine.StopAllAsync();
        _engine.Dispose();
        _tracker.Close();
        Directory.Delete(Root, recursive: true);
    }

    private static async Task AnswerAsync(HttpListener tracker, int port)
    {
        try
        {
            while (true)
            {
                var context = await tracker.GetContextAsync();
                byte[] answer = [.. "d8:intervali60e5:peers6:"u8, 127, 0, 0, 1, (byte)(port >> 8), (byte)port, .. "e"u8];
                await context.Response.OutputStream.WriteAsync(answer);
                context.Response.Close();
            }
        }
        catch (Exception e) when (e is HttpListenerException or ObjectDisposedException) { }
    }

    private static int FreePort()
    {
        using var probe = new TcpListener(IPAddress.Loopback, 0);
        probe.Start();
        return ((IPEndPoint)probe.LocalEndpoint).Port;
    }
}
