using System.Text.Json;
using Fernlight.Core;

namespace Fernlight.Core.Tests;

public sealed class StoreTests : IDisposable
{
    private static readonly DateTimeOffset Now = new(2026, 1, 1, 0, 0, 0, TimeSpan.Zero);
    private static readonly MediaItem Film = new() { Id = "f", Type = "movie", Name = "Film" };
    private static readonly MediaItem Show = new() { Id = "s", Type = "series", Name = "Show" };
    private const long Hour = 3_600_000;

    private readonly string _folder = Directory.CreateTempSubdirectory("fernlight-").FullName;

    public void Dispose() => Directory.Delete(_folder, recursive: true);

    private static Episode Ep(int season, int number, DateTimeOffset? released = null) =>
        new() { Id = $"s:{season}:{number}", Title = $"T{number}", Season = season, Number = number, Released = released };

    private static PlaybackTarget Target(Episode e) => new(Show, e.Id, e);

    [Theory]
    [InlineData(500, Hour, false, false, false)]
    [InlineData(5_000, Hour, false, true, false)]
    [InlineData(Hour * 9 / 10, Hour, false, true, true)]
    [InlineData(10_000, 60_000, false, false, false)]
    [InlineData(60_000, 60_000, true, false, false)]
    [InlineData(0, 0, true, true, true)]
    public void Progress_thresholds(long position, long duration, bool ended, bool stored, bool complete)
    {
        Assert.Equal(stored, ProgressRules.ShouldStore(position, duration, ended));
        Assert.Equal(complete, ProgressRules.IsComplete(position, duration, ended));
    }

    [Fact]
    public void Progress_survives_a_restart_and_resumes()
    {
        var target = new PlaybackTarget(Film, "f");
        new ProgressStore(_folder).Record(target, 600_000, Hour, false, Now);

        var reopened = new ProgressStore(_folder);
        Assert.Equal(600_000, reopened.ResumePosition(target));
        Assert.Single(reopened.ContinueWatching());

        reopened.Record(target, Hour, Hour, true, Now.AddHours(1));
        Assert.Equal(0, reopened.ResumePosition(target));
        Assert.Empty(reopened.ContinueWatching());
    }

    [Fact]
    public void A_series_appears_once_in_continue_watching()
    {
        var store = new ProgressStore(_folder);
        store.Record(Target(Ep(1, 1)), 600_000, Hour, false, Now);
        store.Record(Target(Ep(1, 2)), 700_000, Hour, false, Now.AddMinutes(5));
        store.Record(new PlaybackTarget(Film, "f"), 700_000, Hour, false, Now.AddMinutes(1));

        Assert.Equal(["s:1:2", "f"], store.ContinueWatching().Select(e => e.VideoId));
    }

    [Fact]
    public void Play_picks_the_right_episode()
    {
        Episode[] episodes = [Ep(0, 1), Ep(1, 1), Ep(1, 2), Ep(2, 1), Ep(2, 2, Now.AddDays(7))];
        var store = new ProgressStore(_folder);
        Episode? Next() => ProgressRules.NextEpisode(episodes, store.For(Show), Now);

        Assert.Equal("s:1:1", Next()!.Id);
        store.Record(Target(episodes[2]), 600_000, Hour, false, Now);
        Assert.Equal("s:1:2", Next()!.Id);
        store.SetWatched(Target(episodes[2]), true, Now.AddMinutes(1));
        Assert.Equal("s:2:1", Next()!.Id);
        store.SetWatched(Target(episodes[3]), true, Now.AddMinutes(2));
        Assert.Equal("s:2:1", Next()!.Id); // The following episode is not out yet.
        Assert.Null(ProgressRules.EpisodeAfter(episodes, "s:2:1", Now));
        Assert.Equal("s:1:2", ProgressRules.EpisodeAfter(episodes, "s:1:1", Now)!.Id);
    }

    [Fact]
    public void Play_finds_the_right_episode_when_the_addon_does_not_list_the_last_one()
    {
        Episode[] episodes = [Listed(1), Listed(2), Listed(5)];
        var entry = new ProgressEntry { Item = Show, VideoId = "s:1:3", Season = 1, Number = 3, UpdatedAt = Now };

        Assert.Equal("s:1:3", ProgressRules.NextEpisode(episodes, [entry], Now)!.Id);
        Assert.Equal("s:1:5", ProgressRules.NextEpisode(episodes, [entry with { Completed = true }], Now)!.Id);
        Assert.Equal("s:1:5", ProgressRules.NextEpisode(episodes, [entry with { Number = 9, Completed = true }], Now)!.Id);

        static Episode Listed(int number) => new() { Id = $"s:1:{number}", Title = "", Season = 1, Number = number };
    }

    [Fact]
    public void Subtitle_style_and_track_list_match_what_mpv_expects()
    {
        var plain = new SubtitleStyle { SizePercent = 125, Color = 0xFFFF00, Raise = 20 }.MpvOptions().ToDictionary(o => o.Name, o => o.Value);
        Assert.Equal(("1.25", "#FFFFFF00", "54", "outline-and-shadow"), (plain["sub-scale"], plain["sub-color"], plain["sub-margin-y"], plain["sub-border-style"]));
        var boxed = new SubtitleStyle { BackgroundPercent = 100 }.MpvOptions().ToDictionary(o => o.Name, o => o.Value);
        Assert.Equal(("#FF000000", "background-box"), (boxed["sub-back-color"], boxed["sub-border-style"]));

        var tracks = MpvTrack.Parse("""
            [{"id":1,"type":"video","selected":true},{"id":1,"type":"audio","lang":"en","codec":"aac","selected":true,"external":false},
             {"id":2,"type":"sub","title":"Signs","external":true}]
            """);
        Assert.Equal([new MpvTrack(1, true, false, true, "en · aac"), new MpvTrack(2, false, true, false, "Signs")], tracks);
    }

    [Fact]
    public void What_an_older_file_does_not_mention_keeps_its_default()
    {
        var read = JsonSerializer.Deserialize("""{ "Theme": "Dark", "Subtitles": { "Bold": true } }""", StoredJson.For<AppSettings>())!;
        Assert.Equal(new AppSettings { Theme = "Dark", Subtitles = new SubtitleStyle { Bold = true }, Searches = read.Searches }, read);
        Assert.Empty(read.Searches);
        Assert.Equal(new Profile(), JsonSerializer.Deserialize("{}", StoredJson.For<Profile>()));
        var session = JsonSerializer.Deserialize("""
            { "Server": { "Url": "https://a.example", "Key": "k", "LinkUrl": "" }, "AccessToken": "", "RefreshToken": "", "ExpiresAt": "2026-01-01T00:00:00Z", "UserId": "u" }
            """, StoredJson.For<AccountSession>())!;
        Assert.Equal((1, "", 1, true), (session.Profile, session.ProfileName, session.AddonProfile, session.Server.OffersCode));
    }

    [Fact]
    public void Recent_searches_are_listed_once_and_can_be_turned_off()
    {
        var folder = Directory.CreateTempSubdirectory().FullName;
        var settings = new SettingsStore(folder);
        foreach (var query in Enumerable.Range(0, 12).Select(i => $"q{i}").Append("Q5")) settings.AddSearch(query);
        Assert.Equal(["Q5", "q11", "q10", "q9", "q8", "q7", "q6", "q4", "q3", "q2"], new SettingsStore(folder).Current.Searches);
        settings.Update(s => s with { RememberSearches = false });
        settings.AddSearch("new");
        Assert.Equal("Q5", settings.Current.Searches[0]);
    }

    [Fact]
    public void Library_toggles_and_persists()
    {
        Assert.True(new LibraryStore(_folder).Toggle(Film, Now));
        var reopened = new LibraryStore(_folder);
        Assert.True(reopened.Contains(Film));
        Assert.False(reopened.Toggle(Film, Now));
        Assert.Empty(new LibraryStore(_folder).Entries);
    }

    [Fact]
    public void A_damaged_file_is_kept_aside()
    {
        var path = Path.Combine(_folder, "library.json");
        File.WriteAllText(path, "[{ broken");
        Assert.Empty(new LibraryStore(_folder).Entries);
        Assert.Equal("[{ broken", File.ReadAllText(path + ".unreadable"));
    }

    [Fact]
    public async Task Addons_install_persist_and_answer()
    {
        var server = new FakeServer
        {
            ["/manifest.json"] = """
                {"id":"x","name":"Test","version":"1","types":["movie"],"resources":["catalog","meta","stream","subtitles"],
                 "catalogs":[{"type":"movie","id":"top","name":"Top"}]}
                """,
            ["/meta/movie/f.json"] = """{"meta":{"id":"f","type":"movie","name":"Film","runtime":"90 min"}}""",
            ["/subtitles/movie/f.json"] = """{"subtitles":[{"url":"https://a.example/f.srt","lang":"eng"}]}""",
        };
        var client = new AddonClient(new HttpClient(server));
        var store = new AddonStore(_folder, client);
        await store.InstallAsync("a.example");
        await Assert.ThrowsAsync<AddonException>(() => store.InstallAsync("https://a.example/manifest.json"));

        var reopened = new AddonStore(_folder, client);
        Assert.Empty(reopened.HomeCatalogs());
        await reopened.EnsureLoadedAsync();
        Assert.Equal("Top · Movies", Assert.Single(reopened.HomeCatalogs()).Title);
        Assert.Equal("90 min", (await reopened.GetDetailsAsync(Film))!.Runtime);
        Assert.Single(await reopened.GetSubtitlesAsync("movie", "f"));
        Assert.Single(reopened.SourcesFor(new PlaybackTarget(new MediaItem { Id = "x", Type = "movie", Name = "" }, "f")));
        Assert.Empty(reopened.SourcesFor(new PlaybackTarget(new MediaItem { Id = "x", Type = "series", Name = "" }, "s")));

        reopened.SetEnabled("https://a.example/manifest.json", false);
        Assert.Empty(reopened.HomeCatalogs());
        Assert.False(new AddonStore(_folder, client).All[0].Enabled);
    }

    [Fact]
    public async Task An_unreachable_addon_reports_why_and_stays_installed()
    {
        File.WriteAllText(Path.Combine(_folder, "addons.json"), """[{"ManifestUrl":"https://gone.example/manifest.json","Enabled":true}]""");
        var store = new AddonStore(_folder, new AddonClient(new HttpClient(new FakeServer())));
        await store.EnsureLoadedAsync();
        Assert.Equal("The add-on answered with error 404.", Assert.Single(store.All).Error);
    }
}
