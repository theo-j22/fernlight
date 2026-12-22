namespace Fernlight.Core.Tests;

public class SourceChoiceTests
{
    private static readonly PlaybackTarget Film = new(new MediaItem { Id = "tt1", Type = "movie", Name = "Film" }, "tt1");

    private static StreamSource Source(string name, string addon = "A", string? group = null, bool torrent = false) => new()
    {
        Kind = torrent ? SourceKind.Torrent : SourceKind.Direct, AddonName = addon, Name = name, Group = group, Url = torrent ? null : "https://a.example/" + name,
        Torrent = torrent ? new TorrentLink(new string('a', 40), ["udp://t.example:1"], 2) : null,
    };

    private static string? Pick(SourceWish wish, params StreamSource[] sources) => new SourcePicker(wish, 1).Add(0, sources)?.Name;

    [Fact]
    public void Wishes_are_tried_in_order_and_may_exclude_words()
    {
        var wish = new SourceWish(SourceMode.Match, "4k hevc, 1080p -cam", false);
        Assert.Equal("2160p HEVC", Pick(wish, Source("1080p"), Source("4K x264"), Source("2160p HEVC")));
        Assert.Equal("1080p", Pick(wish, Source("1080p CAM"), Source("1080p"), Source("4K x264")));
        Assert.Null(Pick(wish, Source("720p")));
        Assert.Null(Pick(wish with { Words = "" }, Source("1080p")));
    }

    [Fact]
    public void Torrents_need_permission_and_the_next_episode_resembles_the_last()
    {
        var first = new SourceWish(SourceMode.First, "", false);
        Assert.Equal("b", Pick(first, Source("a", torrent: true), Source("b")));
        Assert.Equal("a", Pick(first with { AllowTorrents = true }, Source("a", torrent: true), Source("b")));

        var next = new SourceWish(SourceMode.Ask, "", false, Source("x 1080p", "B", "g"));
        Assert.Equal("grouped", Pick(next, Source("y 1080p", "B"), Source("grouped", group: "g")));
        Assert.Equal("y 1080p", Pick(next, Source("a 1080p"), Source("z 720p", "B"), Source("y 1080p", "B")));
        Assert.Equal("a", Pick(next, Source("a"), Source("b")));
        Assert.Null(Pick(next with { Like = null }, Source("a")));
    }

    [Fact]
    public void Waits_for_add_ons_that_come_earlier_in_the_list()
    {
        var picker = new SourcePicker(new SourceWish(SourceMode.First, "", false), 3);
        Assert.Null(picker.Add(1, [Source("second")]));
        Assert.Equal("second", picker.Choose()!.Name);
        Assert.Equal("first", picker.Add(0, [Source("first")])!.Name);
    }

    [Fact]
    public void Remembers_a_whole_source_for_a_while()
    {
        var folder = Directory.CreateTempSubdirectory().FullName;
        var now = DateTimeOffset.UtcNow;
        var torrent = Source("t", torrent: true);
        new SourceMemory(folder).Remember(Film, torrent with { RequestHeaders = new Dictionary<string, string> { ["Referer"] = "r" } }, now);
        var memory = new SourceMemory(folder);
        var found = memory.Find(Film, TimeSpan.FromHours(1), now)!;
        Assert.Equal((torrent.Torrent!.InfoHash, 2, "r"), (found.Torrent!.InfoHash, found.Torrent.FileIndex!.Value, found.RequestHeaders["Referer"]));
        Assert.Equal(torrent.Torrent.Trackers, found.Torrent.Trackers);
        Assert.Null(memory.Find(Film, TimeSpan.FromHours(1), now.AddHours(2)));
        memory.Forget(Film);
        Assert.Null(new SourceMemory(folder).Find(Film, TimeSpan.FromHours(1), now));
    }
}
