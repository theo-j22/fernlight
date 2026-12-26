using System.Text;
using System.Text.Json;
using Fernlight.Core;

namespace Fernlight.Core.Tests;

public class Version6Tests : IDisposable
{
    private static readonly DateTimeOffset Now = new(2026, 12, 26, 12, 0, 0, TimeSpan.Zero);
    private readonly string _folder = Directory.CreateTempSubdirectory("fernlight").FullName;

    public void Dispose() => Directory.Delete(_folder, recursive: true);

    private static JsonElement Json(string text) => JsonDocument.Parse(text).RootElement;
    private static MediaItem Series(string id) => new() { Id = id, Type = "series", Name = id };
    private static Episode Ep(int season, int number, int daysAgo = 10) =>
        new() { Id = $"{season}:{number}", Title = $"E{number}", Season = season, Number = number, Released = Now.AddDays(-daysAgo) };

    [Theory]
    [InlineData("Opening 1 - Song title", "Skip intro")]
    [InlineData("OP2: Gurenge", "Skip intro")]
    [InlineData("OP", "Skip intro")]
    [InlineData("Ending – Another song", "Skip credits")]
    [InlineData("ED 2", "Skip credits")]
    [InlineData("Operation Mincemeat", null)]
    [InlineData("Opening the door", null)]
    [InlineData("Editor's note", null)]
    [InlineData("Ending it all", null)]
    public void Chapters_named_after_songs_can_be_skipped(string name, string? label) =>
        Assert.Equal(label, Chapter.Skip([new(0, name), new(90_000, "Part A")], 10)?.Label);

    [Fact]
    public void The_last_chapter_ends_with_the_video()
    {
        Chapter[] chapters = [new(0, "Film"), new(6_000_000, "End credits")];
        Assert.Null(Chapter.Skip(chapters, 6_100_000));
        Assert.Equal(("Skip credits", 6_700_000), Chapter.Skip(chapters, 6_100_000, 6_700_000));
        Assert.Null(Chapter.Skip(chapters, 6_100_000, 7_500_000));
    }

    [Fact]
    public void Addons_decide_what_is_on_home()
    {
        var manifest = AddonParser.Manifest("""
            {"id":"a","name":"A","catalogs":[
              {"type":"movie","id":"plain"},
              {"type":"movie","id":"hidden","showInHome":false},
              {"type":"movie","id":"genre","extra":[{"name":"genre","isRequired":true,"options":["Drama"],"default":"Drama"}]},
              {"type":"movie","id":"ask","extra":[{"name":"genre","isRequired":true,"options":["Drama"]}]}]}
            """);
        Assert.Equal(["plain", "genre"], manifest.Catalogs.Where(c => c.IsForHome).Select(c => c.Id));
        Assert.True(manifest.Catalogs[1].IsBrowsable);
        Assert.Equal("Drama", manifest.Catalogs[2].DefaultGenre);
    }

    [Fact]
    public void Trailers_come_from_addons_and_tmdb()
    {
        var details = AddonParser.Details("""{"meta":{"id":"tt1","type":"movie","name":"M","trailers":[{"source":"abcdefghijk","type":"Trailer"},{"source":"../../evil"}],"trailerStreams":[{"title":"M","ytId":"abcdefghijk"}]}}""", "A")!;
        Assert.Equal("https://www.youtube.com/watch?v=abcdefghijk", Assert.Single(details.Trailers).Page.AbsoluteUri);

        var tmdb = Tmdb.Trailers(Json("""{"videos":{"results":[{"site":"YouTube","type":"Teaser","key":"teaser_____","name":"T"},{"site":"YouTube","type":"Trailer","key":"trailer____","name":"Main","official":true},{"site":"Vimeo","type":"Trailer","key":"vimeo______"},{"site":"YouTube","type":"Clip","key":"clip_______"}]}}"""));
        Assert.Equal(["Main", "T"], tmdb.Select(t => t.Name));
    }

    [Fact]
    public void Lists_are_kept_and_follow_what_is_watched()
    {
        var library = new LibraryStore(_folder);
        var show = Series("tt1");
        List<LibraryEntry> edits = [];
        library.Edited += (e, _) => edits.Add(e);
        library.SetStatus(show, WatchStatus.OnHold, Now);
        library.SetStatus(show, WatchStatus.OnHold, Now.AddDays(1));
        Assert.Single(edits);
        Assert.Equal(WatchStatus.OnHold, new LibraryStore(_folder).Find(show)!.List);

        // The account knows the title but not the list.
        library.Replace([new LibraryEntry(show, Now)]);
        var entry = library.Find(show)!;
        Assert.Equal(WatchStatus.OnHold, entry.List);

        ProgressEntry Seen(int number, DateTimeOffset at) => new() { Item = show, VideoId = "x", Season = 1, Number = number, Completed = true, UpdatedAt = at };
        Assert.Null(LibraryLists.After(entry, [Seen(1, Now.AddDays(-1))], false));
        Assert.Equal((WatchStatus.Watching, Now.AddDays(1)), LibraryLists.After(entry, [Seen(1, Now.AddDays(1))], false));
        Assert.Equal(WatchStatus.Completed, LibraryLists.After(entry, [Seen(1, Now.AddDays(1))], true)!.Value.Status);
        Assert.Equal(WatchStatus.OnHold, LibraryLists.FromWire("HOLD"));
        Assert.Null(LibraryLists.FromWire("rewatching"));

        Episode[] episodes = [Ep(1, 1), Ep(1, 2), Ep(1, 3, -5), Ep(0, 1)];
        Assert.True(LibraryLists.AllWatched(episodes, [Seen(1, Now), Seen(2, Now)], Now));
        Assert.False(LibraryLists.AllWatched(episodes, [Seen(1, Now)], Now));
    }

    [Fact]
    public void The_library_can_be_searched_and_sorted()
    {
        LibraryEntry Of(string name, string year, string rating, int day) => new(new MediaItem { Id = name, Type = "movie", Name = name, ReleaseInfo = year, Rating = rating }, Now.AddDays(day));
        LibraryEntry[] all = [Of("Big Fish", "2003", "8.0", 0), Of("Alien", "1979", "8.5", 1), Of("Big Night", "1996-1997", "7.3", 2)];
        string[] Names(string text, LibraryOrder order) => [.. LibraryView.Of(all, null, null, text, order).Select(e => e.Item.Name)];
        Assert.Equal(["Big Night", "Alien", "Big Fish"], Names("", LibraryOrder.Added));
        Assert.Equal(["Big Fish", "Big Night"], Names("BIG", LibraryOrder.Name));
        Assert.Equal(["Alien", "Big Night", "Big Fish"], Names("", LibraryOrder.Oldest));
        Assert.Equal(["Alien", "Big Fish", "Big Night"], Names("", LibraryOrder.Rating));
        Assert.Equal(2, LibraryView.Of(all, "movie", WatchStatus.Planned, "", LibraryOrder.Added, e => e.Item.Name == "Alien").Count);
    }

    [Fact]
    public void Several_episodes_are_marked_at_once()
    {
        var progress = new ProgressStore(_folder);
        var show = Series("tt1");
        Episode[] episodes = [Ep(1, 1), Ep(1, 2), Ep(1, 3), Ep(1, 4, -3), Ep(0, 1)];
        var changes = 0;
        progress.Changed += () => changes++;
        var some = ProgressRules.UpTo(episodes, episodes[2], Now);
        Assert.Equal(3, some.Count);
        progress.SetWatched([.. some.Select(e => new PlaybackTarget(show, e.Id, e))], true, Now);
        Assert.Equal(1, changes);
        Assert.Equal(3, progress.All.Count(p => p.Completed));
        Assert.Equal(3, progress.All.MaxBy(p => p.UpdatedAt)!.Number);
        progress.SetWatched([new PlaybackTarget(show, "1:1", episodes[0])], false, Now);
        Assert.Equal(2, new ProgressStore(_folder).All.Count);
    }

    [Fact]
    public void Windows_come_back_onto_a_screen_that_is_there()
    {
        var place = new WindowPlace(3000, -50, 1600, 1000, true);
        Assert.Equal(new WindowPlace(320, 0, 1600, 1000, true), place.Within(new Box(0, 0, 1920, 1040)));
        Assert.Equal(new WindowPlace(0, 0, 1280, 700, true), place.Within(new Box(0, 0, 1280, 700)));
    }

    [Fact]
    public void Ratings_follow_the_chosen_order()
    {
        var body = Json("""{"ratings":[{"source":"imdb","value":8.1},{"source":"trakt","value":80},{"source":"tmdb","value":79}]}""");
        Assert.Equal(["IMDb", "Trakt", "TMDB"], Ratings.Read(body).Select(s => s.Site));
        Assert.Equal(["TMDB", "IMDb"], Ratings.Read(body, ["tmdb", "gone", "imdb"]).Select(s => s.Site));
    }

    [Fact]
    public void A_month_shows_whole_weeks()
    {
        var days = EpisodeCalendar.MonthPage(new DateOnly(2026, 12, 26), DayOfWeek.Monday);
        Assert.Equal((new DateOnly(2026, 11, 30), new DateOnly(2027, 1, 3), 35), (days[0], days[^1], days.Count));
        Assert.Equal(28, EpisodeCalendar.MonthPage(new DateOnly(2027, 2, 1), DayOfWeek.Monday).Count);
        Assert.Equal(new DateOnly(2026, 11, 29), EpisodeCalendar.MonthPage(new DateOnly(2026, 12, 1), DayOfWeek.Sunday)[0]);
    }

    [Fact]
    public void Only_new_episodes_are_announced()
    {
        var show = Series("tt1");
        Airing At(int number, double hours) => new(show, Ep(1, number), Now.AddHours(hours));
        Airing[] all = [At(1, -100), At(2, -5), At(3, -1), At(4, 2)];
        Assert.Equal([2, 3], EpisodeCalendar.News(all, default, [], Now).Select(a => a.Episode.Number!.Value));
        Assert.Equal([3], EpisodeCalendar.News(all, Now.AddHours(-2), [], Now).Select(a => a.Episode.Number!.Value));
        Assert.Empty(EpisodeCalendar.News(all, Now.AddHours(-2), [new() { Item = show, VideoId = "x", Season = 1, Number = 3, Completed = true }], Now));
        Assert.True(At(1, 0).IsPremiere);
        Assert.False(At(2, 0).IsPremiere);
    }

    [Fact]
    public void Newer_versions_are_found()
    {
        const string page = "https://github.com/theo-j22/fernlight/releases/tag/v0.7.0";
        Assert.Equal(new NewVersion("0.7.0", new Uri(page)), Updates.Read(Json($$"""{"tag_name":"v0.7.0","html_url":"{{page}}"}"""), "0.6.0"));
        Assert.Null(Updates.Read(Json($$"""{"tag_name":"v0.6.0","html_url":"{{page}}"}"""), "0.6.0+abc"));
        Assert.Null(Updates.Read(Json("""{"tag_name":"v0.7.0","html_url":"https://example.com/x"}"""), "0.6.0"));
        Assert.Null(Updates.Read(default, "0.6.0"));
        Assert.Equal(new Version(1, 2, 0), Updates.Parse("1.2-beta"));
    }

    [Theory]
    [InlineData(23.976, 60, new[] { 23, 24, 59, 60 }, 23)]
    [InlineData(24, 60, new[] { 23, 24, 59, 60 }, 24)]
    [InlineData(23.976, 60, new[] { 60, 120 }, 120)]
    [InlineData(23.976, 120, new[] { 60, 120 }, null)]
    [InlineData(25, 60, new[] { 50, 60, 100 }, 100)]
    [InlineData(25, 60, new[] { 60, 120 }, null)]
    [InlineData(29.97, 60, new[] { 50, 60 }, null)]
    [InlineData(0, 60, new[] { 50, 60 }, null)]
    public void Refresh_rates_suit_the_video(double video, int now, int[] rates, int? expected) => Assert.Equal(expected, RefreshRates.Choose(video, now, rates));

    [Fact]
    public void Sources_are_sorted()
    {
        IReadOnlyList<SourceTag> Tags(string name) => SourceTag.Of(new StreamSource { Kind = SourceKind.Direct, AddonName = "A", Name = name });
        Assert.Equal((5, 3, 0), (SourceTag.Rank(Tags("4K HDR")), SourceTag.Rank(Tags("1080p")), SourceTag.Rank(Tags("Film"))));
        Assert.True(SourceTag.GoesBefore(SourceOrder.Quality, (5, 1), (3, 9)));
        Assert.True(SourceTag.GoesBefore(SourceOrder.Smallest, (0, 5), (0, 0)));
        Assert.False(SourceTag.GoesBefore(SourceOrder.Largest, (0, 0), (0, 5)));
        Assert.False(SourceTag.GoesBefore(SourceOrder.AddonOrder, (5, 5), (0, 0)));
        Assert.Equal(["Quality:4K", "Picture:HDR"], Tags("4K HDR").Where(t => t.IsBadge).Select(t => t.Key));
    }

    [Fact]
    public void Other_players_say_how_far_they_are()
    {
        Assert.Equal(OtherPlayerKind.Vlc, OtherPlayers.KindOf(@"C:\Program Files\VideoLAN\VLC\vlc.exe"));
        Assert.Equal(OtherPlayerKind.Mpv, OtherPlayers.KindOf(@"C:\apps\mpvnet.exe"));
        Assert.Equal(OtherPlayerKind.Unknown, OtherPlayers.KindOf(@"C:\apps\mpc-hc64.exe"));
        Assert.Equal((30_250, 121_000), OtherPlayers.ReadVlc("""{"state":"playing","time":30,"length":121,"position":0.25}"""));
        Assert.Null(OtherPlayers.ReadVlc("""{"state":"stopped","time":0,"length":-1}"""));
        Assert.Null(OtherPlayers.ReadVlc("<html>"));
        Assert.Equal((2, 12.5), OtherPlayers.ReadMpv("""{"data":12.5,"request_id":2,"error":"success"}"""));
        Assert.Null(OtherPlayers.ReadMpv("""{"event":"file-loaded"}"""));
        Assert.Contains("--start=61.5", OtherPlayers.MpvArguments("https://a/b", "T", 61_500, "p"));
        Assert.Equal(":start-time=61.5", OtherPlayers.VlcArguments("https://a/b", "T", 61_500, 1, "x")[^1]);
    }

    [Fact]
    public void Start_arguments_are_understood()
    {
        Assert.Equal(@"C:\a b.mkv", OpenRequest.Read([@"C:\a b.mkv"])!.File);
        Assert.Equal("tt1_s1e2", OpenRequest.Read(["--resume", "tt1_s1e2"])!.ResumeKey);
        Assert.Null(OpenRequest.Read([]));
        Assert.Null(OpenRequest.Read(["----AppNotificationActivated:"]));
        Assert.Equal("""
            "a \"b\" c\\"
            """, OpenRequest.Quote("a \"b\" c\\"));
        Assert.True(OpenRequest.IsVideo("A.MKV"));
        Assert.True(OpenRequest.IsSubtitle("a.srt"));
    }

    [Fact]
    public void Subtitle_times_are_read()
    {
        Cue[] expected = [new(1_500, 3_000), new(3_661_000, 3_662_250)];
        Assert.Equal(expected, Cue.Read(Encoding.UTF8.GetBytes("1\r\n00:00:01,500 --> 00:00:03,000\r\nHi\r\n\r\n2\r\n01:01:01,000 --> 01:01:02,250\r\nThere")));
        Assert.Equal(expected, Cue.Read(Encoding.UTF8.GetBytes("WEBVTT\n\n00:01.500 --> 00:03.000 align:start\nHi\n\n01:01:01.000 --> 01:01:02.250\nThere")));
        Assert.Equal(expected, Cue.Read(Encoding.UTF8.GetBytes("Dialogue: 0,0:00:01.50,0:00:03.00,Default,,0,0,0,,Hi\nDialogue: 0,1:01:01.00,1:01:02.25,Default,,0,0,0,,There")));
    }

    [Theory]
    [InlineData(2_500)]
    [InlineData(-17_000)]
    [InlineData(0)]
    public void Late_or_early_subtitles_are_found(int delay)
    {
        var random = new Random(5);
        // Four minutes from minute ten on, with speech at uneven moments over music.
        List<Cue> speech = [];
        for (var at = 540_000L; at < 900_000;)
        {
            var length = random.Next(900, 4_500);
            speech.Add(new(at, at + length));
            at += length + random.Next(300, 7_000);
        }
        var samples = Sound(speech, random, speechLevel: 2_500);
        Cue[] shown = [.. speech.Select(c => new Cue(c.FromMs - delay + random.Next(-150, 150), c.ToMs - delay + random.Next(0, 500)))];
        Assert.InRange(SubtitleSync.FindDelay(samples, 600_000, shown)!.Value, delay - 250, delay + 250);
    }

    [Fact]
    public void Subtitles_of_something_else_are_not_shifted()
    {
        var random = new Random(9);
        List<Cue> speech = [], other = [];
        foreach (var list in (List<Cue>[])[speech, other])
            for (var at = 500_000L; at < 920_000; at += random.Next(1_500, 9_000)) list.Add(new(at, at + random.Next(700, 1_400)));
        Assert.Null(SubtitleSync.FindDelay(Sound(speech, random, 2_500), 600_000, other));
        Assert.Null(SubtitleSync.FindDelay(new short[SubtitleSync.SampleRate * 20], 600_000, other));
    }

    private static short[] Sound(List<Cue> speech, Random random, double speechLevel)
    {
        var samples = new short[SubtitleSync.SampleRate * 240];
        var next = 0;
        for (var i = 0; i < samples.Length; i++)
        {
            var at = 600_000 + i * 1000L / SubtitleSync.SampleRate;
            var music = 900 * Math.Sin(i * 0.05) + 500 * Math.Sin(i * 0.31) + random.Next(-300, 300);
            var talks = Talks(at);
            // Syllables.
            var voice = talks ? speechLevel * (0.55 + 0.45 * Math.Sin(i * 0.004)) * (Math.Sin(i * 0.8) + 0.5 * random.NextDouble()) : 0;
            samples[i] = (short)Math.Clamp(music + voice, short.MinValue, short.MaxValue);
        }
        return samples;

        bool Talks(long at)
        {
            while (next < speech.Count && speech[next].ToMs <= at) next++;
            return next < speech.Count && at >= speech[next].FromMs;
        }
    }
}
