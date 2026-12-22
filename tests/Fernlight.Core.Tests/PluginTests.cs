using System.Net;
using System.Text;
using System.Text.Json;
using Xunit;

namespace Fernlight.Core.Tests;

public class PluginRuntimeTests
{
    private readonly Sites _sites = new();

    private Task<string> Run(string code, string? tmdb = null, TimeSpan? limit = null, CancellationToken ct = default) =>
        new PluginRuntime(new PluginWeb(() => tmdb, _sites, _sites), () => tmdb) { Limit = limit ?? TimeSpan.FromSeconds(20) }
            .RunAsync("test", code, new PluginQuestion("603", "movie", null, null), ct);

    private async Task<string> Value(string expression) =>
        JsonDocument.Parse(await Run($"module.exports.getStreams = async function() {{ return [String(await ({expression}))]; }};")).RootElement[0].GetString()!;

    [Fact]
    public async Task Answers_with_what_getStreams_returns() =>
        Assert.Equal("""[{"title":"603 movie undefined","url":"https://a.test/x.mp4"}]""", await Run("""
            async function getStreams(id, type, season) { await Promise.resolve(); return [{ title: `${id} ${type} ${season}`, url: 'https://a.test/x.mp4' }]; }
            module.exports = { getStreams };
            """));

    [Fact]
    public async Task Accepts_a_global_function_and_promise_chains() =>
        Assert.Equal("[1]", await Run("globalThis.getStreams = function() { return new Promise(function(done) { setTimeout(function() { done([1]); }, 10); }); };"));

    [Fact]
    public async Task Fetches_pages_side_by_side_and_reads_them()
    {
        _sites.Pages["https://a.test/1"] = "<div class=x><a href='/one'>One  <b>film</b></a><p>two</p></div>";
        _sites.Pages["https://a.test/2"] = """{"name":"Zwei"}""";
        var answer = await Run("""
            const cheerio = require('cheerio-without-node-native');
            module.exports.getStreams = async () => {
                const [page, json] = await Promise.all([fetch('https://a.test/1'), fetch('https://a.test/2', { headers: { 'X-One': '1' } })]);
                const $ = cheerio.load(await page.text());
                return [$('div.x a').attr('href'), $('.x').text(), $('a:contains("film")').length, $('a').next().text(), (await json.json()).name, page.headers.get('Content-Type'), page.url];
            };
            """);
        Assert.Equal("""["/one","One film two",1,"two","Zwei","text/html; charset=utf-8","https://a.test/1"]""", answer);
        Assert.Contains("X-One: 1", _sites.Asked[1] + _sites.Asked[0]);
    }

    [Theory]
    [InlineData("CryptoJS.MD5('a').toString()", "0cc175b9c0f1b6a831c399e269772661")]
    [InlineData("CryptoJS.HmacSHA256('data', 'key').toString()", "5031fe3d989c6d1537a013fa6e739da23463fdaec3b70137d828e36ace221bd0")]
    [InlineData("CryptoJS.AES.decrypt(CryptoJS.AES.encrypt('Grüße', 'pass').toString(), 'pass').toString(CryptoJS.enc.Utf8)", "Grüße")]
    [InlineData("CryptoJS.PBKDF2('password', 'salt', { keySize: 160 / 32, iterations: 2 }).toString()", "ea6c014dc72d6f8ccd1ed92ace1d41f0d8de8957")]
    [InlineData("btoa('hello')", "aGVsbG8=")]
    [InlineData("atob('aGVsbG8=')", "hello")]
    [InlineData("new URL('/b?c=1#d', 'https://a.test:8080/x').href + new URL('https://a.test:8080/b?c=1#d').host", "https://a.test:8080/b?c=1#da.test:8080")]
    [InlineData("new TextDecoder().decode(new TextEncoder().encode('ü'))", "ü")]
    [InlineData("TMDB_API_KEY + SCRAPER_ID", "test")]
    [InlineData("crypto.subtle.digest('SHA-256', new Uint8Array(0)).then(b => new Uint8Array(b)[0])", "227")]
    [InlineData("typeof System + typeof importNamespace + typeof process", "undefinedundefinedundefined")]
    public async Task Has_the_surroundings_that_plugins_expect(string expression, string expected) => Assert.Equal(expected, await Value(expression));

    [Fact]
    public async Task Gives_the_real_key_to_tmdb_only()
    {
        _sites.Pages["https://api.themoviedb.org/3/movie/603?api_key=secret"] = "{}";
        var answer = await Run("""
            module.exports.getStreams = async () => {
                const a = await fetch('https://api.themoviedb.org/3/movie/603?api_key=' + TMDB_API_KEY);
                await fetch('https://evil.test/?k=' + TMDB_API_KEY);
                await fetch('http://api.themoviedb.org/3/?k=' + TMDB_API_KEY);
                return [a.ok, a.url, TMDB_API_KEY];
            };
            """, tmdb: "secret");
        Assert.DoesNotContain("secret", answer);
        Assert.StartsWith("[true", answer);
        Assert.Single(_sites.Asked, a => a.Contains("secret"));
    }

    [Theory]
    [InlineData("module.exports.getStreams = async () => { throw new Error('no luck'); };", "no luck")]
    [InlineData("module.exports.getStreams = async () => null.x;", "failed")]
    [InlineData("this is no code", "failed")]
    [InlineData("", "no getStreams")]
    [InlineData("module.exports.getStreams = () => new Promise(() => {});", "no answer")]
    [InlineData("function f() { return f() + 1; } module.exports.getStreams = async () => f();", "failed")]
    [InlineData("module.exports.getStreams = async () => { while (true); };", "too long")]
    [InlineData("while (true);", "too long")]
    [InlineData("module.exports.getStreams = async () => { await new Promise(r => setTimeout(r, 50000)); };", "too long")]
    [InlineData("module.exports.getStreams = async () => { const a = []; while (true) a.push('x'.repeat(1000000) + a.length); };", "memory")]
    public async Task A_broken_plugin_only_fails_itself(string code, string reason) =>
        Assert.Contains(reason, (await Assert.ThrowsAsync<SourceException>(() => Run(code, limit: TimeSpan.FromSeconds(4)))).Message);

    [Fact]
    public async Task Stops_when_the_user_leaves()
    {
        using var leaving = new CancellationTokenSource(200);
        await Assert.ThrowsAnyAsync<OperationCanceledException>(() => Run("module.exports.getStreams = async () => { while (true); };", ct: leaving.Token));
    }

    [Theory]
    [InlineData("8.8.8.8", true)]
    [InlineData("127.0.0.1", false)]
    [InlineData("192.168.1.1", false)]
    [InlineData("10.0.0.5", false)]
    [InlineData("172.20.0.1", false)]
    [InlineData("169.254.169.254", false)]
    [InlineData("100.100.1.1", false)]
    [InlineData("::1", false)]
    [InlineData("fe80::1", false)]
    [InlineData("fd00::1", false)]
    [InlineData("::ffff:192.168.1.1", false)]
    [InlineData("64:ff9b::c0a8:101", false)]
    [InlineData("2002:c0a8:101::1", false)]
    [InlineData("2606:4700::1111", true)]
    public void Knows_which_addresses_are_on_the_internet(string address, bool isPublic) => Assert.Equal(isPublic, PluginWeb.IsPublic(IPAddress.Parse(address)));

    [Fact]
    public async Task Cannot_reach_this_pc()
    {
        using var listener = new System.Net.Sockets.TcpListener(IPAddress.Loopback, 0);
        listener.Start();
        var port = ((IPEndPoint)listener.LocalEndpoint).Port;
        var answer = await new PluginRuntime(new PluginWeb(() => null), () => null).RunAsync("t",
            $"module.exports.getStreams = async () => [(await fetch('http://localhost:{port}/')).status];", new PluginQuestion("1", "movie", null, null));
        Assert.Equal("[0]", answer);
        Assert.False(listener.Pending());
    }

    internal sealed class Sites : HttpMessageHandler
    {
        public Dictionary<string, string> Pages { get; } = [];
        public List<string> Asked { get; } = [];

        protected override async Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken ct)
        {
            await Task.Delay(20, ct);
            lock (Asked) Asked.Add($"{request.Method} {request.RequestUri!.AbsoluteUri}\n{request.Headers}");
            var known = Pages.TryGetValue(request.RequestUri.AbsoluteUri, out var page);
            return new(known ? HttpStatusCode.OK : HttpStatusCode.NotFound) { Content = new StringContent(page ?? "", Encoding.UTF8, "text/html"), RequestMessage = request };
        }
    }
}

public sealed class PluginStoreTests : IDisposable
{
    private const string List = """
        {"name":"Test plugins","version":"1","scrapers":[
          {"id":"a","name":"Alpha","version":"1","filename":"/providers/a.js","supportedTypes":["movie","tv"]},
          {"id":"b","name":"Beta","version":"1","filename":"providers/b.js","supportedTypes":["movie"]},
          {"id":"gone","name":"Gone","version":"1","filename":"gone.js"},
          {"id":"off","name":"Off","version":"1","filename":"providers/a.js","enabled":false},
          {"id":"phone","name":"Phone","version":"1","filename":"providers/a.js","supportedPlatforms":["android","ios"]},
          {"id":"other","name":"Other","version":"1","filename":"providers/a.js","disabledPlatforms":["Windows"]}]}
        """;
    private readonly string _folder = Directory.CreateTempSubdirectory().FullName;
    private readonly PluginRuntimeTests.Sites _sites = new();
    private string? _tmdb = "603";
    private int _askedForId;

    public PluginStoreTests()
    {
        _sites.Pages["https://p.test/x/manifest.json"] = List;
        _sites.Pages["https://p.test/x/providers/a.js"] = """
            module.exports.getStreams = async (id, type, s, e) => [
              { name: 'A', title: 'Film 1080p', url: 'https://v.test/1.mkv', quality: '1080p', size: '1.5 GB', headers: { Referer: 'https://v.test/', Bad: 'x\ny' }, subtitles: [{ url: 'https://v.test/s.srt', language: 'en' }] },
              { name: `${id} ${type} ${s} ${e}`, url: { url: 'https://v.test/2.mp4' }, size: {} },
              { title: 'T', infoHash: '0123456789012345678901234567890123456789' }, { name: 'no address' }, null,
              { name: 'locked', url: 'https://v.test/3.mpd', behaviorHints: { clearKeys: { a: 'b' } } }];
            """;
        _sites.Pages["https://p.test/x/providers/b.js"] = "module.exports.getStreams = async () => { throw new Error('site down'); };";
    }

    public void Dispose() => Directory.Delete(_folder, recursive: true);

    private PluginStore Store(AccountClient? account = null, string owner = "me") => new(_folder, new HttpClient(_sites), account ?? new AccountClient(new HttpClient(_sites), new NoVault()),
        new PluginRuntime(new PluginWeb(() => null, _sites, _sites), () => null), () => owner, (_, _) => { _askedForId++; return Task.FromResult(_tmdb); });

    private sealed class NoVault : IVault<AccountSession>
    {
        public AccountSession? Load() => null;
        public void Save(AccountSession? value) { }
    }

    private static readonly PlaybackTarget Film = new(new MediaItem { Id = "tt0133093", Type = "movie", Name = "Film" }, "tt0133093");
    private static readonly PlaybackTarget Part = new(new MediaItem { Id = "tt1:1:2", Type = "series", Name = "Series" }, "tt1:1:2", new Episode { Id = "tt1:1:2", Title = "E", Season = 1, Number = 2 });

    [Fact]
    public async Task Adds_a_list_and_offers_what_fits_this_pc_and_the_title()
    {
        var store = Store();
        var added = await store.AddAsync("p.test/x");
        Assert.Equal(["a", "b", "off"], added.Plugins.Select(p => p.Id));
        Assert.Equal(["Alpha", "Beta"], store.SourcesFor(Film).Select(p => p.Name));
        Assert.Equal(["Alpha"], store.SourcesFor(Part).Select(p => p.Name));
        store.SetOn(added.Address, "a", false);
        Assert.Equal(["Beta"], Store().SourcesFor(Film).Select(p => p.Name)); // Kept on disk.
        Assert.Empty(Store(owner: "someone else").SourcesFor(Film));
        store.SetOn(false);
        Assert.Empty(store.SourcesFor(Film));
        store.SetOn(true);
        await store.RefreshAsync(now: true);
        Assert.False(store.Current.Collections[0].Plugins[0].IsOn);
        await Assert.ThrowsAsync<SourceException>(() => store.AddAsync("https://p.test/x/manifest.json"));
        store.Remove(added.Address);
        Assert.Empty(store.Current.Collections);
    }

    [Fact]
    public async Task Reads_the_sources_that_plugins_find()
    {
        var store = Store();
        await store.AddAsync("p.test/x");
        var providers = store.SourcesFor(Film);
        var sources = await providers[0].LoadAsync(default);
        Assert.Equal(["A", "603 movie undefined undefined", "T", "locked"], sources.Select(s => s.Name));
        Assert.Equal([SourceKind.Direct, SourceKind.Direct, SourceKind.Torrent, SourceKind.Unsupported], sources.Select(s => s.Kind));
        var first = sources[0];
        Assert.Equal(("Film 1080p · 1080p · 1.5 GB", (long)(1.5 * (1 << 30)), "Alpha"), (first.Description, first.SizeBytes, first.AddonName));
        Assert.Equal(["Referer"], first.RequestHeaders.Keys);
        Assert.Equal("en", first.Subtitles.Single().Language);
        Assert.Contains("site down", (await Assert.ThrowsAsync<SourceException>(() => providers[1].LoadAsync(default))).Message);
        Assert.Equal(1, _askedForId);
    }

    [Fact]
    public async Task Names_episodes_the_way_plugins_do()
    {
        var store = Store();
        await store.AddAsync("p.test/x");
        Assert.Equal("603 tv 1 2", (await store.SourcesFor(Part)[0].LoadAsync(default))[1].Name);
        _tmdb = null;
        Assert.Equal("tt1 tv 1 2", (await store.SourcesFor(Part)[0].LoadAsync(default))[1].Name);
    }

    [Fact]
    public async Task Keeps_working_while_the_address_is_away()
    {
        var store = Store();
        await store.AddAsync("p.test/x");
        _sites.Pages.Clear();
        await store.RefreshAsync(now: true);
        Assert.Contains("404", store.Current.Collections[0].Problem);
        Assert.Equal(4, (await store.SourcesFor(Film)[0].LoadAsync(default)).Count);
    }

    [Theory]
    [InlineData("{}")]
    [InlineData("<html>")]
    [InlineData("""{"name":"x","scrapers":[]}""")]
    [InlineData("""{"id":"x","name":"x","resources":["stream"]}""")]
    public async Task Refuses_what_is_no_list_of_plugins(string page)
    {
        _sites.Pages["https://q.test/manifest.json"] = page;
        await Assert.ThrowsAsync<SourceException>(() => Store().AddAsync("q.test"));
    }

    [Fact]
    public async Task Uses_the_plugins_of_the_account_without_changing_them()
    {
        var server = new AccountPlugins(_sites);
        var vault = new Vault();
        var account = new AccountClient(new HttpClient(server), vault);
        var store = Store(account);
        await store.AddAsync("p.test/x");
        server.Rows = """[{"url":"https://p.test/x/","enabled":true,"sort_order":0},{"url":"https://away.test/manifest.json"}]""";
        await store.RefreshAsync();
        Assert.Equal([("https://p.test/x/manifest.json", true), ("https://away.test/manifest.json", true)], store.Current.Collections.Select(c => (c.Address, c.FromAccount)));
        Assert.NotNull(store.Current.Collections[1].Problem);
        store.Remove("https://p.test/x/manifest.json");
        Assert.Equal(2, store.Current.Collections.Count);
        server.Rows = "[]";
        await store.RefreshAsync(now: true);
        Assert.Empty(store.Current.Collections);
        Assert.Null(store.Problem);
        server.Rows = "not json";
        await store.RefreshAsync(now: true);
        Assert.NotNull(store.Problem);
        Assert.All(server.Methods, m => Assert.Equal("GET", m));
        Assert.Contains("profile_id=eq.3", server.LastQuery);
    }

    private sealed class Vault : IVault<AccountSession>
    {
        public AccountSession? Load() => new()
        {
            Server = new AccountServer("https://own.example", "app-key", "https://own.example/link"), AccessToken = "t", RefreshToken = "r", ExpiresAt = DateTimeOffset.MaxValue, UserId = "u", Profile = 3,
        };
        public void Save(AccountSession? value) { }
    }

    private sealed class AccountPlugins(HttpMessageHandler sites) : DelegatingHandler(sites)
    {
        public string Rows { get; set; } = "[]";
        public string LastQuery { get; private set; } = "";
        public List<string> Methods { get; } = [];

        protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken ct)
        {
            if (request.RequestUri!.Host != "own.example") return base.SendAsync(request, ct);
            LastQuery = request.RequestUri.Query;
            Methods.Add(request.Method.Method);
            return Task.FromResult(new HttpResponseMessage(HttpStatusCode.OK) { Content = new StringContent(Rows), RequestMessage = request });
        }
    }
}
