namespace Fernlight.Core.Tests;

public class HomeAndChapterTests
{
    [Fact]
    public void Chapters_with_telling_names_can_be_skipped()
    {
        var chapters = Chapter.Parse("""[{"title":"Previously on Show","time":0},{"title":"Opening","time":30.5},{"time":120},{"title":"Credits","time":900},{"title":"Preview","time":960}]""");
        Assert.Equal(("Skip recap", 30_500), Chapter.Skip(chapters, 0));
        Assert.Equal(("Skip intro", 120_000), Chapter.Skip(chapters, 31_000));
        Assert.Null(Chapter.Skip(chapters, 130_000));
        Assert.Equal("Chapter 3", chapters[2].Name);
        Assert.Equal(("Skip credits", 960_000), Chapter.Skip(chapters, 900_000));
        Assert.Null(Chapter.Skip(chapters, 970_000));
        Assert.Null(Chapter.Skip([new(0, "Opening"), new(3_000_000, "End")], 10));
    }

    [Fact]
    public void A_finished_episode_is_followed_by_the_next_one()
    {
        var now = DateTimeOffset.UtcNow;
        var show = new MediaItem { Id = "tt2", Type = "series", Name = "Show" };
        Episode[] episodes = [new() { Id = "a", Title = "A", Season = 1, Number = 1 }, new() { Id = "b", Title = "B", Season = 1, Number = 2 }];
        ProgressEntry Done(int number, DateTimeOffset at) => new() { Item = show, VideoId = "x", Season = 1, Number = number, Completed = true, UpdatedAt = at };

        var done = Assert.Single(ProgressRules.FinishedSeries([Done(1, now), new() { Item = show with { Id = "film", Type = "movie" }, VideoId = "film", Completed = true }]));
        var next = ProgressRules.UpNext(done, episodes, [done], now)!;
        Assert.Equal(("b", 2, now, false), (next.VideoId, next.Number!.Value, next.UpdatedAt, next.Completed));
        Assert.Null(ProgressRules.UpNext(Done(2, now), episodes, [], now));
        Assert.Null(ProgressRules.UpNext(done, episodes, [done, Done(2, now.AddDays(-1))], now));
    }

    [Fact]
    public void The_slideshow_mixes_the_rows_and_needs_large_pictures()
    {
        static MediaItem Title(string id) => new() { Id = id, Type = "movie", Name = id, Poster = "https://a.example/small" };
        MediaItem[] many = [.. Enumerable.Range(0, 40).Select(n => Title($"m{n}"))];
        var chosen = SlideChoice.Pick([many, [Title("few"), many[0]], []], new Random(1));
        Assert.Equal(12, chosen.Count);
        Assert.Equal(12, chosen.Select(i => i.Key).Distinct().Count());
        Assert.Contains(chosen, i => i.Id == "few");
        Assert.Empty(SlideChoice.Pick([], new Random(1)));

        Assert.Null(SlideChoice.Complete(many[0], null));
        var found = Title("other") with { Background = "https://a.example/large", Description = "Text" };
        var slide = SlideChoice.Complete(many[0], new MediaDetails { Item = found, Logo = "https://a.example/logo" })!;
        Assert.Equal(("m0", "https://a.example/large", "Text"), (slide.Item.Id, slide.Item.Background, slide.Item.Description));
        Assert.NotNull(slide.Logo);

        var folder = Directory.CreateTempSubdirectory().FullName;
        var file = new JsonFile<RememberedSlides>(Path.Combine(folder, "slides.json"));
        Assert.Empty(file.Load().Slides);
        file.Save(RememberedSlides.Of("me", "rows", [slide with { Episodes = [new() { Id = "e", Title = "E" }], Genres = ["Drama"] }]));
        var stored = file.Load();
        Assert.Equal(("me", "rows"), (stored.Owner, stored.Rows));
        var back = Assert.Single(stored.Slides);
        Assert.Equal((slide.Item, "Drama", 0), (back.Item, Assert.Single(back.Genres), back.Episodes.Count));
        Directory.Delete(folder, true);
    }

    [Fact]
    public void Home_rows_keep_the_users_order_and_new_ones_come_last()
    {
        var addon = new InstalledAddon("https://a.example/manifest.json", true) { Manifest = new AddonManifest { Id = "a", Name = "A", Version = "1" } };
        CatalogRef Catalog(string id) => new(addon, new AddonCatalog("movie", id, id, []));
        CatalogRef[] catalogs = [Catalog("x"), Catalog("y"), Catalog("z")];
        HomeRow[] rows = [new("gone"), new(HomeRow.KeyOf(catalogs[2]), "Mine"), new(HomeRow.KeyOf(catalogs[0]), Hidden: true)];
        var arranged = HomeRow.Arrange(catalogs, rows);
        Assert.Equal(["z", "x", "y"], arranged.Select(a => a.Catalog.Catalog.Id));
        Assert.Equal((true, "Mine"), (arranged[1].Row.Hidden, arranged[0].Row.Name));
    }
}
