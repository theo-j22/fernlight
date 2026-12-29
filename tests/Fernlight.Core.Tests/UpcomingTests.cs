using System.Net;

namespace Fernlight.Core.Tests;

public class UpcomingTests
{
    private static readonly DateTimeOffset Now = new(2026, 12, 29, 12, 0, 0, TimeSpan.Zero);
    private static readonly MediaItem Series = new() { Id = "tt5", Type = "series", Name = "Show" };
    private readonly Web _web = new();
    private readonly Connections _connections = new();
    private readonly MemoryVault<Dictionary<string, TraktLink>> _trakt = new();

    private static Episode At(int season, int number, int? days, string id = "") =>
        new() { Id = id, Title = $"{season}x{number}", Season = season, Number = number, Released = days is { } d ? Now.AddDays(d) : null };

    private Task<Upcoming?> Ask(params Episode[] known)
    {
        var http = new HttpClient(_web);
        return new UpcomingEpisodes(http, new Tmdb(http, () => _connections), new TraktClient(http, _trakt, () => "me"), new Clock()).GetAsync(Series, known, default);
    }

    [Fact]
    public void Adds_what_comes_after_the_last_episode()
    {
        Episode[] known = [At(0, 1, -50, "s"), At(2, 7, -7, "a"), At(2, 8, null, "b")];
        var coming = UpcomingEpisodes.Missing(Series, known, [At(2, 6, 1), At(2, 7, 1), At(2, 8, 3), At(2, 9, 10), At(2, 9, 11), At(3, 1, 90), At(0, 2, 5), At(2, 5, -3)], Now);
        Assert.Equal(["tt5:2:8", "tt5:2:9", "tt5:3:1"], coming.Select(e => e.Id));
        var all = UpcomingEpisodes.Merge(known, coming);
        Assert.Equal(["s", "a", "b", "tt5:2:9", "tt5:3:1"], all.Select(e => e.Id));
        Assert.Equal(Now.AddDays(3), all[2].Released);
    }

    [Fact]
    public void Leaves_out_episodes_that_are_counted_in_another_way()
    {
        Assert.Empty(UpcomingEpisodes.Missing(Series, [At(22, 60, -7)], [At(22, 1150, 5), At(24, 1, 5), At(23, 1160, 9)], Now));
        Assert.Equal("tt5:1:1", Assert.Single(UpcomingEpisodes.Missing(Series, [], [At(1, 1, 5)], Now)).Id);
    }

    [Fact]
    public async Task Asks_TVmaze_without_an_account()
    {
        _web.Answers["/lookup/shows"] = """{"id":67,"url":"https://www.tvmaze.com/shows/67/show","_links":{"nextepisode":{"href":"x"}}}""";
        _web.Answers["/shows/67/episodes"] = """[{"season":1,"number":1,"name":"Old","airstamp":"2026-12-01T01:00:00+00:00"},{"season":1,"number":null,"name":"Special","airstamp":"2027-01-02T01:00:00+00:00"},{"season":1,"number":2,"name":"New","airstamp":"2027-01-08T01:00:00+00:00","image":{"medium":"https://p.test/a.jpg"}}]""";
        var found = await Ask(At(1, 1, -28, "tt5:1:1"));
        var episode = Assert.Single(found!.Episodes);
        Assert.Equal(("TVmaze", "https://www.tvmaze.com/shows/67/show"), (found.Source, found.Page!.AbsoluteUri));
        Assert.Equal(("tt5:1:2", "New", "https://p.test/a.jpg", new DateTimeOffset(2027, 1, 8, 1, 0, 0, TimeSpan.Zero)), (episode.Id, episode.Title, episode.Thumbnail, episode.Released));
        Assert.All(_web.Asked, h => Assert.Equal("api.tvmaze.com", h));
        Assert.Null(await Ask(At(1, 1, -28), At(1, 2, 10)));
    }

    [Fact]
    public async Task Prefers_the_services_that_are_connected()
    {
        _connections.Keys["tmdb"] = "secret";
        _web.Answers["/3/find/tt5"] = """{"tv_results":[{"id":9}]}""";
        _web.Answers["/3/tv/9"] = """{"seasons":[{"season_number":0},{"season_number":1},{"season_number":2},{"season_number":3}]}""";
        _web.Answers["/3/tv/9/season/2"] = """{"episodes":[{"season_number":2,"episode_number":2,"name":"Two","air_date":"2027-01-05","still_path":"/s.jpg"},{"season_number":2,"episode_number":3,"name":"Three","air_date":""}]}""";
        _web.Answers["/3/tv/9/season/3"] = """{"episodes":[]}""";
        var found = await Ask(At(1, 9, -300), At(2, 1, -2));
        Assert.Equal(("TMDB", "Two"), (found!.Source, Assert.Single(found.Episodes).Title));

        _connections.Keys.Clear();
        _trakt.Save(new() { ["me"] = new TraktLink { ClientId = "id", ClientSecret = "s", AccessToken = "t", RefreshToken = "r", ExpiresAt = DateTimeOffset.UtcNow.AddYears(1) } });
        _web.Answers["/shows/tt5/seasons"] = """[{"number":2,"episodes":[{"season":2,"number":2,"title":"Trakt's","first_aired":"2027-01-05T02:00:00.000Z"}]}]""";
        found = await Ask(At(2, 1, -2));
        Assert.Equal(("Trakt", "Trakt's"), (found!.Source, Assert.Single(found.Episodes).Title));
    }

    private sealed class Clock : TimeProvider
    {
        public override DateTimeOffset GetUtcNow() => Now;
    }

    private sealed class Web : HttpMessageHandler
    {
        public Dictionary<string, string> Answers { get; } = [];
        public List<string> Asked { get; } = [];

        protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken ct)
        {
            lock (Asked) Asked.Add(request.RequestUri!.Host);
            var known = Answers.TryGetValue(request.RequestUri!.AbsolutePath, out var answer);
            return Task.FromResult(new HttpResponseMessage(known ? HttpStatusCode.OK : HttpStatusCode.NotFound) { Content = new StringContent(answer ?? "") });
        }
    }
}
