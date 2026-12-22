using System.Net;
using System.Text.Json;
using System.Text.Json.Nodes;

namespace Fernlight.Core.Tests;

public class ServiceTests
{
    private static readonly TorrentLink Link = new("0123456789abcdef0123456789abcdef01234567", ["udp://a.example:80"]);
    private static readonly StreamSource Torrent = new() { Kind = SourceKind.Torrent, AddonName = "Add-on", Torrent = Link };
    private static readonly Episode Second = new() { Id = "tt5:1:2", Title = "Two", Season = 1, Number = 2 };
    private static readonly PlaybackTarget Film = new(new MediaItem { Id = "tt7", Type = "movie", Name = "Film" }, "tt7");
    private static readonly PlaybackTarget Part = new(new MediaItem { Id = "tt5", Type = "series", Name = "Show" }, Second.Id, Second);

    private readonly Fake _web = new();
    private HttpClient Http => new(_web);

    private SourceResolver Resolver(string service, bool torrents = false) =>
        new(Http, () => new Connections { Keys = { [$"debrid:{service}"] = "secret" } }, () => torrents, () => true);

    [Fact]
    public void Reads_what_the_account_holds()
    {
        var keys = ConnectionService.ReadKeys(JsonNode.Parse("""
            [{"provider":"debrid:torbox","credential_json":{"api_key":" k1 "}},{"provider":"animeskip","credential_json":{"client_id":"c"}},
             {"provider":"tmdb","credential_json":{"api_key":""}},{"provider":"odd","credential_json":null}]
            """));
        Assert.Equal(["animeskip", "debrid:torbox"], keys.Keys.Order());
        Assert.Equal("k1", keys["debrid:torbox"]);

        var servers = ConnectionService.ReadServers(JsonNode.Parse("""
            [{"servers_json":[
              {"id":"a","provider_id":"jellyfin","name":"Home","address":"http://10.0.0.2:8096/","remote_user_id":"u","token":"t",
               "libraries":[{"id":"1","name":"Films","kind":"movie","selected":true},{"id":"2","name":"Shows","kind":"series","selected":false}]},
              {"id":"b","provider_id":"plex","address":"https://b.example","token":"t","enabled":false},
              {"id":"c","provider_id":"plex","address":"file:///c:/","token":"t"}]}]
            """));
        var server = Assert.Single(servers);
        Assert.Equal(("http://10.0.0.2:8096", "Films"), (server.Address, Assert.Single(server.Libraries).Name));
        Assert.DoesNotContain("token", server.ToString(), StringComparison.OrdinalIgnoreCase);
        Assert.Empty(ConnectionService.ReadServers(null));
    }

    [Fact]
    public async Task TorBox_marks_and_resolves_what_it_has()
    {
        _web.Answers["POST /v1/api/torrents/checkcached"] = """{"success":true,"data":{"HASH":{"name":"x"}}}""".Replace("HASH", Link.InfoHash);
        _web.Answers["POST /v1/api/torrents/createtorrent"] = """{"success":true,"data":{"torrent_id":12}}""";
        _web.Answers["GET /v1/api/torrents/mylist"] = """{"data":{"files":[{"id":3,"name":"Show/Show.S01E01.mkv","short_name":"Show.S01E01.mkv","size":9},{"id":4,"name":"Show/Show.S01E02.mkv","short_name":"Show.S01E02.mkv","size":5}]}}""";
        _web.Answers["GET /v1/api/torrents/requestdl"] = """{"data":"https://cdn.example/file"}""";
        var resolver = Resolver("torbox");

        var marked = Assert.Single(await resolver.MarkAsync([Torrent], default));
        Assert.Equal("TorBox", marked.ReadyAt);
        Assert.False(resolver.NeedsConsent(marked));
        Assert.Contains(new SourceTag(TagGroup.Kind, "TorBox"), SourceTag.Of(marked));

        var found = await resolver.ResolveAsync(marked, Second, default);
        Assert.Equal(("https://cdn.example/file", "Show.S01E02.mkv", null), (found.Url, found.FileName, found.Torrent));
        Assert.Contains("file_id=4", _web.Asked[^1]);
        var asked = _web.Asked.Count;
        await resolver.ResolveAsync(marked, Second, default); // The link is still fresh.
        Assert.Equal(asked, _web.Asked.Count);
    }

    [Fact]
    public async Task A_torrent_is_only_joined_with_consent_and_without_a_promise()
    {
        _web.Statuses["POST /v1/api/torrents/createtorrent"] = HttpStatusCode.Conflict;
        Assert.True(Resolver("torbox").NeedsConsent(Torrent));
        await Assert.ThrowsAsync<ServiceException>(() => Resolver("torbox").ResolveAsync(Torrent, null, default));
        await Assert.ThrowsAsync<ServiceException>(() => Resolver("torbox", torrents: true).ResolveAsync(Torrent with { ReadyAt = "TorBox" }, null, default));
        Assert.NotNull((await Resolver("torbox", torrents: true).ResolveAsync(Torrent, null, default)).Torrent);
    }

    [Fact]
    public async Task Premiumize_answers_errors_inside_success()
    {
        _web.Answers["POST /api/cache/check"] = """{"status":"success","response":[true]}""";
        _web.Answers["POST /api/transfer/directdl"] = """{"status":"success","content":[{"path":"a/film.mkv","size":7,"link":"https://p.example/1"},{"path":"a/x.txt","size":1,"link":"https://p.example/2"}]}""";
        var resolver = Resolver("premiumize");
        Assert.Equal("Premiumize", (await resolver.MarkAsync([Torrent], default))[0].ReadyAt);
        Assert.Equal("https://p.example/1", (await resolver.ResolveAsync(Torrent, null, default)).Url);
        _web.Answers["POST /api/cache/check"] = """{"status":"error","message":"no"}""";
        Assert.Null((await Resolver("premiumize").MarkAsync([Torrent], default))[0].ReadyAt);
    }

    [Theory]
    [InlineData("downloaded", true)]
    [InlineData("queued", false)]
    public async Task RealDebrid_removes_what_is_not_ready(string status, bool ready)
    {
        _web.Answers["POST /rest/1.0/torrents/addMagnet"] = """{"id":"R1"}""";
        _web.Answers["GET /rest/1.0/torrents/info/R1"] = $$"""{"status":"{{status}}","files":[{"id":1,"path":"/film.mkv","bytes":5}],"links":["https://r.example/l"]}""";
        _web.Statuses["POST /rest/1.0/torrents/selectFiles/R1"] = HttpStatusCode.NoContent;
        _web.Statuses["DELETE /rest/1.0/torrents/delete/R1"] = HttpStatusCode.NoContent;
        _web.Answers["POST /rest/1.0/unrestrict/link"] = """{"download":"https://r.example/film","filename":"film.mkv","filesize":5}""";
        var work = Resolver("realdebrid").ResolveAsync(Torrent, null, default);
        if (ready) Assert.Equal("https://r.example/film", (await work).Url);
        else await Assert.ThrowsAsync<ServiceException>(() => work);
        Assert.Equal(!ready, _web.Asked.Exists(a => a.StartsWith("DELETE")));
    }

    [Fact]
    public void An_unclear_file_is_not_guessed_for_debrid()
    {
        (string, long)[] files = [("Pack/first part.mkv", 9), ("Pack/second part.mkv", 5)];
        Assert.Null(TorrentVideo.Choose(files, null, null, Second, sure: true));
        Assert.Equal(0, TorrentVideo.Choose(files, null, null, Second));
        Assert.Equal(0, TorrentVideo.Choose(files[..1], null, null, Second, sure: true));
    }

    [Theory]
    [InlineData("jellyfin", "", "ApiKey")]
    [InlineData("emby", "/emby", "api_key")]
    public async Task Finds_an_episode_on_jellyfin_and_emby(string kind, string root, string parameter)
    {
        var items = kind == "emby" ? "/emby/Users/u/Items" : "/Items";
        _web.Answers[$"GET {items}"] = """{"TotalRecordCount":2,"Items":[{"Id":"s1","ProviderIds":{"Imdb":"tt4"}},{"Id":"s2","ProviderIds":{"Imdb":"tt5"}}]}""";
        _web.Answers[$"GET {root}/Shows/s2/Episodes"] = """{"Items":[{"Id":"e1","ParentIndexNumber":1,"IndexNumber":1},{"Id":"e2","ParentIndexNumber":1,"IndexNumber":2}]}""";
        _web.Answers[$"GET {items}/e2"] = """
            {"MediaSources":[{"Id":"m1","Name":"Show 2","Path":"/tv/Show 2.mkv","Container":"mkv","Size":77,"MediaStreams":[
              {"Type":"Video","Width":1920,"Height":1080,"DisplayTitle":"1080p H264"},
              {"Type":"Subtitle","IsExternal":true,"IsTextSubtitleStream":true,"Index":4,"Codec":"subrip","Language":"eng"}]}]}
            """;
        var server = Server(kind, "series");
        var source = Assert.Single(await ServerClient.For(server, Http)!.FindAsync(Part, default));
        Assert.Equal(("1080p Show 2", "Show 2.mkv", 77L), (source.Name, source.FileName, source.SizeBytes));
        Assert.DoesNotContain("secret", source.Url);
        Assert.DoesNotContain("secret", JsonSerializer.Serialize(source, StoredJson.Default.StreamSource));

        var ready = ServerClient.Authorize(source, new Connections { Servers = [server] });
        Assert.EndsWith($"{root}/Videos/e2/stream?static=true&mediaSourceId=m1&{parameter}=secret", ready.Url);
        Assert.EndsWith($"/Subtitles/4/0/Stream.srt?{parameter}=secret", Assert.Single(ready.Subtitles).Url);
        Assert.Throws<ServiceException>(() => ServerClient.Authorize(source, new Connections()));
        Assert.Null(DownloadManager.WhyNot(source));
    }

    [Fact]
    public async Task Finds_a_film_on_plex_and_lists_the_newest()
    {
        _web.Answers["GET /library/sections/L/all"] = """{"MediaContainer":{"totalSize":2,"Metadata":[{"ratingKey":"9","Guid":[{"id":"tmdb://1"},{"id":"imdb://tt7"}]},{"ratingKey":"10"}]}}""";
        _web.Answers["GET /library/metadata/9"] = """
            {"MediaContainer":{"Metadata":[{"Media":[{"videoResolution":"4k","videoCodec":"hevc","container":"mkv","Part":[{"key":"/library/parts/3/1/file.mkv","file":"/f/film.mkv","size":8,
              "Stream":[{"streamType":3,"key":"/library/streams/5","codec":"srt","languageCode":"eng"},{"streamType":3,"codec":"pgs"}]}]}]}]}}
            """;
        var server = Server("plex", "movie");
        var client = ServerClient.For(server, Http)!;
        var source = Assert.Single(await client.FindAsync(Film, default));
        Assert.Equal("4K", source.Name);
        Assert.EndsWith("/library/parts/3/1/file.mkv?X-Plex-Token=secret", ServerClient.Authorize(source, new Connections { Servers = [server] }).Url);
        Assert.Single(source.Subtitles);
        Assert.Equal([("movie", "tt7")], await client.LatestAsync(server.Libraries[0], 5, default));
        Assert.Empty(await client.FindAsync(Part, default));
        Assert.Null(ServerClient.For(Server("silo", "movie"), Http));
    }

    private static MediaServer Server(string kind, string library) => new()
    {
        Id = $"{kind}-{Guid.NewGuid():N}", Kind = kind, Name = "Home", Address = "http://10.0.0.2:8096", UserId = "u", Token = "secret", Libraries = [new("L", "All", library)],
    };

    [Theory]
    [InlineData(3840, 1600, "4K")]
    [InlineData(1920, 800, "1080p")]
    [InlineData(1440, 1080, "1080p")]
    [InlineData(2560, 1440, "1440p")]
    [InlineData(1280, 536, "720p")]
    [InlineData(720, 576, "576p")]
    [InlineData(null, 480, "480p")]
    [InlineData(null, null, null)]
    public void Names_the_nearest_standard_size(int? width, int? height, string? name) => Assert.Equal(name, ServerClient.Quality(width, height));

    [Fact]
    public async Task Reads_skip_times()
    {
        _web.Answers["GET /segments"] = """{"intro":{"start_sec":10,"end_sec":70.5,"start_ms":10000,"end_ms":70500},"recap":null,"outro":{"start_ms":100000,"end_ms":null},"post_credits":null}""";
        var parts = await new SkipTimes(Http).GetAsync(Part, default);
        Assert.Equal([new("Skip intro", 10_000, 70_500), new("Skip credits", 100_000, null)], parts);
        Assert.Contains("imdb_id=tt5&season=1&episode=2", _web.Asked[^1]);
        Assert.Equal(("Skip intro", 70_500), SkipPart.At(parts, 20_000, 120_000));
        Assert.Null(SkipPart.At(parts, 80_000, 120_000));
        Assert.Equal(("Skip credits", 120_000), SkipPart.At(parts, 100_000, 120_000));
        await new SkipTimes(Http).GetAsync(Film, default);
        Assert.Contains("is_movie=true", _web.Asked[^1]);
        _web.Statuses["GET /segments"] = HttpStatusCode.NotFound;
        Assert.Empty(await new SkipTimes(Http).GetAsync(Film, default));
    }

    [Fact]
    public async Task Reads_ratings_and_more_details()
    {
        _web.Answers["GET /imdb/movie/tt7/"] = """{"ratings":[{"source":"imdb","value":8.1},{"source":"tomatoes","value":93},{"source":"metacritic","value":null},{"source":"new","value":1}]}""";
        _web.Answers["GET /3/find/tt7"] = """{"movie_results":[{"id":70}]}""";
        _web.Answers["GET /3/movie/70"] = """
            {"tagline":"Go","credits":{"cast":[{"name":"A","character":"B","profile_path":"/a.jpg"}]},
             "release_dates":{"results":[{"iso_3166_1":"US","release_dates":[{"certification":""},{"certification":"PG-13"}]}]},
             "recommendations":{"results":[{"id":71,"title":"Next","poster_path":"/n.jpg","release_date":"2020-01-01"},{"id":72,"title":"No picture"}]}}
            """;
        _web.Answers["GET /3/movie/71/external_ids"] = """{"imdb_id":"tt8"}""";
        var connections = new Connections { Keys = { ["mdblist"] = "secret", ["tmdb"] = "secret" } };
        Assert.Equal([new("IMDb", "8.1"), new("Rotten Tomatoes", "93%")], await new Ratings(Http, () => connections).GetAsync(Film.Item, default));
        var more = (await new Tmdb(Http, () => connections).GetAsync(Film.Item, default))!;
        Assert.Equal(("Go", "PG-13"), (more.Tagline, more.AgeRating));
        Assert.Equal(new Person("A", "B", "https://image.tmdb.org/t/p/w185/a.jpg"), Assert.Single(more.Cast));
        var similar = Assert.Single(more.Similar);
        Assert.Equal(("tt8", "2020"), (similar.Id, similar.ReleaseInfo));
        Assert.Null(await new Tmdb(Http, () => new Connections()).GetAsync(Film.Item, default));
    }

    [Fact]
    public void Keeps_own_services_apart_from_the_account()
    {
        var own = new MemoryVault<Dictionary<string, Connections>>();
        ConnectionService Create() => new(new AccountClient(Http, new MemoryVault<AccountSession>()), new MemoryVault<Connections>(), own);
        var service = Create();
        var changes = 0;
        service.Changed += () => changes++;
        service.SetKey("tmdb", "secret");
        var (first, second) = (Server("jellyfin", "movie"), Server("plex", "movie"));
        service.AddServers([first, second]);
        service.AddServers([first with { Name = "New" }]);
        Assert.Equal(3, changes);

        service = Create();
        Assert.Equal("secret", service.Current.Key("tmdb"));
        Assert.Equal(["Home", "New"], service.Current.Servers.Select(s => s.Name));
        Assert.Empty(service.FromAccount.Keys);
        service.SetKey("tmdb", null);
        service.RemoveServer(first.Id);
        Assert.Null(Create().Current.Key("tmdb"));
        Assert.Equal(second.Id, Assert.Single(Create().Current.Servers).Id);
    }

    [Fact]
    public async Task Checks_a_key_before_it_is_kept()
    {
        var signIn = new ServiceSignIn(Http);
        KeyService Key(string id) => KeyService.All.Single(s => s.Id == id);
        _web.Answers["GET /v1/api/user/me"] = "{}";
        await signIn.CheckKeyAsync(Key("debrid:torbox"), "secret", default);
        _web.Answers["GET /api/account/info"] = """{"status":"error","message":"Not logged in."}""";
        Assert.Contains("did not accept", (await Assert.ThrowsAsync<ServiceException>(() => signIn.CheckKeyAsync(Key("debrid:premiumize"), "secret", default))).Message);
        _web.Statuses["GET /3/configuration"] = HttpStatusCode.Unauthorized;
        Assert.Contains("did not accept", (await Assert.ThrowsAsync<ServiceException>(() => signIn.CheckKeyAsync(Key("tmdb"), "secret", default))).Message);
        var asked = _web.Asked.Count;
        foreach (var bad in (string[])["", "two words", "eyJabc"]) await Assert.ThrowsAsync<ServiceException>(() => signIn.CheckKeyAsync(Key("tmdb"), bad, default));
        Assert.Equal(asked, _web.Asked.Count);
    }

    [Theory]
    [InlineData(false, "", "GET /UserViews")]
    [InlineData(true, "/emby", "GET /emby/Users/u1/Views")]
    public async Task Signs_in_to_a_media_server(bool emby, string root, string views)
    {
        var signIn = new ServiceSignIn(Http);
        _web.Answers[$"GET {root}/System/Info/Public"] = """{"Id":"s1","ServerName":"Den"}""";
        _web.Answers[$"POST {root}/Users/AuthenticateByName"] = """{"AccessToken":"secret","User":{"Id":"u1"}}""";
        _web.Answers[views] = """{"Items":[{"Id":"1","Name":"Films","CollectionType":"movies"},{"Id":"2","Name":"Shows","CollectionType":"tvshows"},{"Id":"3","Name":"Songs","CollectionType":"music"},{"Id":"4","Name":"All","Type":"CollectionFolder"}]}""";
        var server = await signIn.SignInAsync(emby, $" 192.168.1.2:8096{root}/ ", "me", "pw", default);
        Assert.Equal(("Den", "http://192.168.1.2:8096", "u1", "secret"), (server.Name, server.Address, server.UserId, server.Token));
        Assert.Equal(["movie", "series", "mixed"], server.Libraries.Select(l => l.Kind));

        _web.Statuses[$"POST {root}/Users/AuthenticateByName"] = HttpStatusCode.Unauthorized;
        Assert.Contains("password", (await Assert.ThrowsAsync<ServiceException>(() => signIn.SignInAsync(emby, "http://192.168.1.2:8096", "me", "pw", default))).Message);
        var asked = _web.Asked.Count;
        await Assert.ThrowsAsync<ServiceException>(() => signIn.SignInAsync(emby, "http://media.example", "me", "pw", default));
        Assert.Equal(asked, _web.Asked.Count);
    }

    [Fact]
    public async Task Signs_in_to_Plex_in_the_browser()
    {
        var signIn = new ServiceSignIn(Http);
        _web.Answers["POST /api/v2/pins"] = """{"id":5,"code":"abc","expiresIn":900}""";
        _web.Answers["GET /api/v2/pins/5"] = """{"authToken":"account"}""";
        _web.Answers["GET /api/v2/user"] = """{"id":9}""";
        _web.Answers["GET /api/v2/resources"] = """
            [{"name":"Phone","provides":"player"},
             {"name":"Attic","provides":"server","owned":true,"clientIdentifier":"m1","accessToken":"secret","connections":[
                {"address":"10.0.0.3","port":32400,"uri":"https://home.plex.direct:32400","local":true,"relay":false},
                {"address":"1.2.3.4","port":1,"uri":"http://1.2.3.4:1","local":false,"relay":false},
                {"address":"1.2.3.4","port":2,"uri":"https://out.plex.direct:2","local":false,"relay":false}]},
             {"name":"Other","provides":"server","owned":true,"clientIdentifier":"m2","connections":[{"address":"10.0.0.4","port":32400,"local":true}]}]
            """;
        _web.Answers["GET /identity"] = """{"MediaContainer":{"machineIdentifier":"m1"}}""";
        _web.Answers["GET /library/sections"] = """{"MediaContainer":{"Directory":[{"key":"1","title":"Films","type":"movie"},{"key":"2","title":"Shows","type":"show"},{"key":"3","type":"artist"}]}}""";
        var code = await signIn.StartPlexAsync(default);
        Assert.Contains("code=abc", code.Url);
        var server = Assert.Single(await signIn.FinishPlexAsync(code, default));
        Assert.Equal(("plex-m1", "https://out.plex.direct:2", "secret"), (server.Id, server.Address, server.Token));
        Assert.Equal(["movie", "series"], server.Libraries.Select(l => l.Kind));
    }

    private sealed class Fake : HttpMessageHandler
    {
        public Dictionary<string, string> Answers { get; } = [];
        public Dictionary<string, HttpStatusCode> Statuses { get; } = [];
        public List<string> Asked { get; } = [];

        protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken ct)
        {
            var key = $"{request.Method} {request.RequestUri!.AbsolutePath}";
            lock (Asked) Asked.Add($"{request.Method} {request.RequestUri.PathAndQuery}");
            var known = Answers.TryGetValue(key, out var answer);
            return Task.FromResult(new HttpResponseMessage(Statuses.TryGetValue(key, out var status) ? status : known ? HttpStatusCode.OK : HttpStatusCode.NotFound) { Content = new StringContent(answer ?? "") });
        }
    }
}
