using System.Net;
using System.Text.Json;
using System.Text.Json.Nodes;
using Fernlight.Core;

namespace Fernlight.Core.Tests;

public class FollowTests
{
    private static readonly DateTimeOffset Now = new(2026, 12, 22, 12, 0, 0, TimeSpan.Zero);

    private static MediaItem Series(string id) => new() { Id = id, Type = "series", Name = id };

    [Fact]
    public void Reads_collections_and_keeps_them_when_stored()
    {
        var collections = MediaCollection.Read(JsonNode.Parse("""
            [{"collections_json":[
              {"id":"a","title":"Mine","pinToTop":true,"folders":[
                {"id":"f","title":"Action","tileShape":"LANDSCAPE","coverEmoji":"*","sources":[
                  {"provider":"addon","addonId":"x","type":"movie","catalogId":"top","genre":"None"},
                  {"provider":"tmdb","tmdbSourceType":"NETWORK","tmdbId":213,"mediaType":"MOVIE","filters":{"year":2020,"withWatchProviders":"8"}}]},
                {"id":"old","title":"Old","catalogSources":[{"addonId":"x","type":"series","catalogId":"top","genre":"Drama"}]}]},
              {"id":"empty","title":"Nothing","folders":[]}, 5]}]
            """));
        var stored = JsonSerializer.Deserialize(JsonSerializer.Serialize(new Connections { Collections = collections }, StoredJson.Default.Connections), StoredJson.Default.Connections)!;
        var one = Assert.Single(stored.Collections);
        Assert.True(one.PinToTop);
        Assert.Equal(ArtworkShape.Landscape, one.Folders[0].Shape);
        Assert.Null(one.Folders[0].Sources[0].Genre);
        var network = one.Folders[0].Sources[1];
        Assert.True(network.IsSeries);
        Assert.Equal(("213", "2020", "US"), (network.TmdbId, network.Filters["first_air_date_year"], network.Filters["watch_region"]));
        Assert.Equal("Drama", one.Folders[1].Sources[0].Genre);
        Assert.Empty(MediaCollection.Read(null));
        Assert.Empty(MediaCollection.Read(JsonNode.Parse("""[{"collections_json":null}]""")));
    }

    [Fact]
    public async Task Tmdb_folder_pages_and_sorts()
    {
        var web = new Web(path => path switch
        {
            "/3/discover/tv" => """{"page":1,"total_pages":2,"results":[{"id":1,"name":"One","poster_path":"/1.jpg","first_air_date":"2021-02-03"}]}""",
            "/3/person/9/combined_credits" => $$"""{"crew":[{{string.Join(',', Enumerable.Range(1, 25).Select(i => $$"""{"id":{{i}},"title":"T{{i}}","poster_path":"/p.jpg","job":"Director","media_type":"movie","vote_average":{{i}}}"""))}},{"id":99,"title":"Written","job":"Writer","media_type":"movie","poster_path":"/p.jpg"}]}""",
            _ => $$"""{"imdb_id":"tt{{path.Split('/')[3]}}"}""",
        });
        var tmdb = new Tmdb(new HttpClient(web), () => new Connections { Keys = { ["tmdb"] = "secret" } });

        var network = await tmdb.GetFolderAsync(new FolderSource { Provider = "tmdb", TmdbKind = "NETWORK", TmdbId = "213", IsSeries = true, Filters = { ["with_genres"] = "1,2" } }, 0, default);
        Assert.Equal(("tt1", "series", 1), (network.Items[0].Id, network.Items[0].Type, network.NextSkip));
        Assert.Contains(web.Asked, a => a.Contains("with_networks=213") && a.Contains("with_genres=1%2C2") && a.Contains("page=1"));

        var director = new FolderSource { Provider = "tmdb", TmdbKind = "DIRECTOR", TmdbId = "9", SortBy = "vote_average.desc" };
        var first = await tmdb.GetFolderAsync(director, 0, default);
        Assert.Equal((20, "tt25", 1), (first.Items.Count, first.Items[0].Id, first.NextSkip));
        var last = await tmdb.GetFolderAsync(director, 1, default);
        Assert.Equal((5, null), (last.Items.Count, last.NextSkip));
        await Assert.ThrowsAsync<ServiceException>(() => tmdb.GetFolderAsync(new FolderSource { Provider = "tmdb", TmdbKind = "LIST" }, 0, default));
    }

    [Fact]
    public void Follows_recent_and_saved_series_once()
    {
        ProgressEntry Watched(string id, int daysAgo) => new() { Item = Series(id), VideoId = id, UpdatedAt = Now.AddDays(-daysAgo) };
        var followed = EpisodeCalendar.Followed(
            [new(Series("saved"), Now), new(Series("both"), Now), new(new MediaItem { Id = "film", Type = "movie", Name = "" }, Now)],
            [Watched("both", 3), Watched("both", 2), Watched("old", 100)], Now);
        Assert.Equal(["both", "saved"], followed.Select(f => f.Id));
    }

    [Fact]
    public async Task Calendar_is_in_order_and_counts_failures()
    {
        var asked = 0;
        var calendar = new EpisodeCalendar((item, _) =>
        {
            Interlocked.Increment(ref asked);
            if (item.Id == "bad") throw new AddonException("no");
            return Task.FromResult<MediaDetails?>(new MediaDetails
            {
                Item = item,
                Episodes = [Out(item.Id, 200), Out(item.Id, 3), Out(item.Id, -2), Out(item.Id, -100), new Episode { Id = "undated", Title = "" }],
            });
        });
        var (episodes, failed) = await calendar.GetAsync([Series("a"), Series("bad")], default);
        Assert.Equal(1, failed);
        Assert.Equal([-2, 3], episodes.Select(e => (int)Math.Round((e.At - DateTimeOffset.UtcNow).TotalDays)));
        await calendar.GetAsync([Series("a")], default);
        Assert.Equal(2, asked);

        static Episode Out(string id, int days) => new() { Id = $"{id}{days}", Title = "", Released = DateTimeOffset.UtcNow.AddDays(days) };
    }

    [Fact]
    public void A_day_without_a_time_stays_that_day()
    {
        var west = TimeZoneInfo.CreateCustomTimeZone("w", TimeSpan.FromHours(-8), "w", "w");
        Airing At(DateTimeOffset at) => new(Series("a"), new Episode { Id = "a", Title = "" }, at);
        Assert.Equal(new DateOnly(2026, 12, 24), At(new(2026, 12, 24, 0, 0, 0, TimeSpan.Zero)).Day(west));
        Assert.Equal(new DateOnly(2026, 12, 23), At(new(2026, 12, 24, 1, 0, 0, TimeSpan.Zero)).Day(west));
    }

    private sealed class Web(Func<string, string> answer) : HttpMessageHandler
    {
        public List<string> Asked { get; } = [];

        protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken ct)
        {
            lock (Asked) Asked.Add(request.RequestUri!.PathAndQuery);
            return Task.FromResult(new HttpResponseMessage(HttpStatusCode.OK) { Content = new StringContent(answer(request.RequestUri!.AbsolutePath)) });
        }
    }
}
