using System.Net;
using Fernlight.Core;

namespace Fernlight.Core.Tests;

public class TraktTests
{
    private static readonly PlaybackTarget Film = new(new MediaItem { Id = "tt1", Type = "movie", Name = "Film" }, "tt1");
    private static readonly PlaybackTarget Part = new(new MediaItem { Id = "tmdb:7", Type = "series", Name = "Series" }, "v", new Episode { Id = "v", Title = "", Season = 2, Number = 3 });
    private const string Token = """{"access_token":"new","refresh_token":"next","expires_in":600000}""";

    private readonly Web _web = new();
    private readonly Memory _vault = new();
    private string _owner = "me";

    private TraktClient Client() => new(new HttpClient(_web), _vault, () => _owner);

    private void SignIn(int minutesLeft = 600) => _vault.Value = new()
    {
        ["me"] = new TraktLink { ClientId = "id", ClientSecret = "secret", AccessToken = "old", RefreshToken = "once", ExpiresAt = DateTimeOffset.UtcNow.AddMinutes(minutesLeft) },
    };

    [Fact]
    public async Task Signs_in_with_a_code_for_one_profile()
    {
        var polls = 0;
        _web.Answer = (path, _) => path switch
        {
            "/oauth/device/code" => (200, """{"device_code":"d","user_code":"AB12","verification_url":"https://trakt.tv/activate","expires_in":600,"interval":1}"""),
            "/oauth/device/token" => ++polls == 1 ? (400, "") : (200, Token),
            _ => (200, """{"user":{"username":"someone"}}"""),
        };
        var trakt = Client();
        var code = await trakt.StartAsync("id", default);
        Assert.Equal("AB12", code.Shown);
        await trakt.FinishAsync("id", "secret", code, default);
        Assert.True(trakt.IsConnected);
        Assert.Equal("someone", _vault.Value!["me"].User);
        _owner = "other";
        Assert.False(trakt.IsConnected);
    }

    [Fact]
    public async Task Renews_the_token_once_for_many_requests()
    {
        SignIn(minutesLeft: 1);
        _web.Answer = (path, _) => path == "/oauth/token" ? (200, Token) : (200, "[]");
        await Client().GetWatchlistAsync(default);
        Assert.Single(_web.Asked, a => a.Path == "/oauth/token");
        Assert.Equal("next", _vault.Value!["me"].RefreshToken);
        Assert.All(_web.Asked.Where(a => a.Path != "/oauth/token"), a => Assert.Equal("new", a.Token));
    }

    [Fact]
    public async Task Forgets_a_sign_in_that_Trakt_has_ended()
    {
        SignIn();
        _web.Answer = (path, _) => path == "/oauth/token" ? (400, "") : (401, "");
        var trakt = Client();
        await Assert.ThrowsAsync<ServiceException>(() => trakt.GetWatchlistAsync(default));
        Assert.False(trakt.IsConnected);
        Assert.Equal("id", trakt.Link!.ClientId);
    }

    [Fact]
    public async Task Reports_only_what_lasts_and_stops_once()
    {
        SignIn();
        var trakt = Client();
        trakt.Report("start", Part, 0);
        trakt.Report("pause", Part, 1);
        trakt.Report("start", Part, 1);
        trakt.Report("stop", Part, 95);
        trakt.Report("pause", Part, 95); // The player also pauses at the end.
        await trakt.FlushAsync();
        var sent = Assert.Single(_web.Asked);
        Assert.Equal("/scrobble/stop", sent.Path);
        Assert.Equal("""{"show":{"ids":{"tmdb":7}},"episode":{"season":2,"number":3},"progress":95}""", sent.Body);

        trakt.Report("start", Film, 0);
        await trakt.FlushAsync();
        Assert.Equal(("/scrobble/start", """{"movie":{"ids":{"imdb":"tt1"}},"progress":0}"""), (_web.Asked[1].Path, _web.Asked[1].Body));
        trakt.Report("start", new PlaybackTarget(new MediaItem { Id = "kitsu:5", Type = "movie", Name = "Unknown" }, "x"), 0);
        await trakt.FlushAsync();
        Assert.Equal(2, _web.Asked.Count);
    }

    [Fact]
    public async Task Adds_an_episode_to_the_history()
    {
        SignIn();
        var trakt = Client();
        trakt.AddToHistory(Part);
        await trakt.FlushAsync();
        Assert.Matches("""^\{"shows":\[\{"ids":\{"tmdb":7\},"seasons":\[\{"number":2,"episodes":\[\{"number":3,"watched_at":"2[-0-9T:.]+Z"\}\]\}\]\}\]\}$""", Assert.Single(_web.Asked).Body);
    }

    [Fact]
    public async Task Reads_the_watchlist_and_a_public_list()
    {
        SignIn();
        _web.Answer = (path, _) => path.Contains("/shows/")
            ? (200, """[{"listed_at":"2026-02-01","show":{"title":"B","ids":{"tmdb":5}}},{"listed_at":"2026-01-01","show":{"title":"No id","ids":{}}}]""")
            : (200, """[{"listed_at":"2026-01-01","movie":{"title":"A","year":2020,"ids":{"imdb":"tt9","tmdb":4},"images":{"poster":["media.trakt.tv/a.webp"]}}}]""");
        var trakt = Client();
        var list = await trakt.GetWatchlistAsync(default);
        Assert.Equal([("tmdb:5", "series"), ("tt9", "movie")], list.Select(i => (i.Id, i.Type)));
        Assert.Equal(("https://media.trakt.tv/a.webp", "2020"), (list[1].Poster, list[1].ReleaseInfo));

        var page = await trakt.GetListAsync(new FolderSource { Provider = "trakt", TraktListId = "12" }, 0, default);
        Assert.Equal(("tt9", null), (Assert.Single(page.Items).Id, page.NextSkip));
        _owner = "other";
        await Assert.ThrowsAsync<ServiceException>(() => trakt.GetListAsync(new FolderSource { Provider = "trakt", TraktListId = "12" }, 0, default));
    }

    private sealed class Memory : IVault<Dictionary<string, TraktLink>>
    {
        public Dictionary<string, TraktLink>? Value { get; set; }
        public Dictionary<string, TraktLink>? Load() => Value;
        public void Save(Dictionary<string, TraktLink>? value) => Value = value;
    }

    private sealed class Web : HttpMessageHandler
    {
        public Func<string, string, (int, string)> Answer { get; set; } = (_, _) => (201, "{}");
        public List<(string Path, string Body, string? Token)> Asked { get; } = [];

        protected override async Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken ct)
        {
            var body = request.Content is null ? "" : await request.Content.ReadAsStringAsync(ct);
            (int Status, string Text) answer;
            lock (Asked)
            {
                Asked.Add((request.RequestUri!.AbsolutePath, body, request.Headers.Authorization?.Parameter));
                answer = Answer(request.RequestUri.AbsolutePath, body);
            }
            return new HttpResponseMessage((HttpStatusCode)answer.Status) { Content = new StringContent(answer.Text) };
        }
    }
}
