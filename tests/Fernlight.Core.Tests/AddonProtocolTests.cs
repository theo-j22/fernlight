using System.Net;
using Fernlight.Core;

namespace Fernlight.Core.Tests;

public class AddonProtocolTests
{
    [Fact]
    public void A_catalogue_offers_a_genre_only_if_nothing_else_is_required()
    {
        var genre = new CatalogExtra("genre", true, ["Sci-Fi", "Drama"]);
        Assert.Equal("Sci-Fi", new AddonCatalog("movie", "top", "Top", [genre]).MatchGenre("sci-fi"));
        Assert.Null(new AddonCatalog("movie", "top", "Top", [genre]).MatchGenre("Horror"));
        Assert.Null(new AddonCatalog("movie", "top", "Top", [genre, new CatalogExtra("search", true, [])]).MatchGenre("Drama"));
        Assert.Null(new AddonCatalog("movie", "top", "Top", []).MatchGenre("Drama"));
    }

    [Theory]
    [InlineData("addon.example/manifest.json", "https://addon.example/manifest.json")]
    [InlineData("  https://addon.example/  ", "https://addon.example/manifest.json")]
    [InlineData("stremio://addon.example/a%7Cb/manifest.json", "https://addon.example/a%7Cb/manifest.json")]
    [InlineData("https://addon.example/configure", "https://addon.example/manifest.json")]
    [InlineData("http://127.0.0.1:7000/manifest.json?key=1", "http://127.0.0.1:7000/manifest.json?key=1")]
    [InlineData("ftp://addon.example/manifest.json", null)]
    [InlineData("file:///C:/manifest.json", null)]
    [InlineData("", null)]
    public void Manifest_addresses_are_normalized(string input, string? expected) =>
        Assert.Equal(expected, AddonUrls.NormalizeManifestUrl(input));

    [Fact]
    public void Resource_addresses_escape_ids_and_keep_the_query()
    {
        Assert.Equal("https://a.example/cfg/stream/series/tt1%3A2%3A3.json?key=1",
            AddonUrls.Resource("https://a.example/cfg/manifest.json?key=1", "stream", "series", "tt1:2:3"));
        Assert.Equal("https://a.example/catalog/movie/top/search=big%20%26%20small&skip=20.json",
            AddonUrls.Resource("https://a.example/manifest.json", "catalog", "movie", "top", ("search", "big & small"), ("skip", "20")));
    }

    [Fact]
    public void Manifest_resources_inherit_types_and_prefixes()
    {
        var manifest = AddonParser.Manifest("""
            {"id":"x","name":"Test","version":"1.0.0","types":["movie"],"idPrefixes":["tt"],
             "resources":["meta",{"name":"stream","types":["series"],"idPrefixes":["zz"]}],
             "catalogs":[
               {"type":"movie","id":"open"},
               {"type":"movie","id":"find","extra":[{"name":"search","isRequired":true}]},
               {"type":"movie","id":"old","extraSupported":["search","skip"],"extraRequired":["genre"]}]}
            """);

        Assert.True(manifest.Supports("meta", "movie", "tt1"));
        Assert.False(manifest.Supports("meta", "movie", "zz1"));
        Assert.True(manifest.Supports("stream", "series", "zz1"));
        Assert.Equal(["open"], manifest.Catalogs.Where(c => c.IsBrowsable).Select(c => c.Id));
        Assert.Equal(["find"], manifest.Catalogs.Where(c => c.IsSearchable).Select(c => c.Id));
    }

    [Fact]
    public void Manifest_without_an_id_is_refused() =>
        Assert.Throws<FormatException>(() => AddonParser.Manifest("""{"name":"No id"}"""));

    [Fact]
    public void Bad_catalogue_entries_are_skipped_but_still_counted_for_paging()
    {
        var items = AddonParser.CatalogItems("""
            {"metas":[{"id":"1","type":"movie","name":"One","imdbRating":7.5,"posterShape":"square"},
                      {"id":"1","type":"movie","name":"One again"},{"id":"2","type":"movie"},null,"text",
                      {"id":"3","type":"movie","name":"Three","poster":{"wrong":"type"}}]}
            """, out var raw);

        Assert.Equal(6, raw);
        Assert.Equal(["One", "Three"], items.Select(i => i.Name));
        Assert.Equal("7.5", items[0].Rating);
        Assert.Equal(ArtworkShape.Square, items[0].Shape);
        Assert.Null(items[1].Poster);
    }

    [Fact]
    public void Series_details_sort_episodes_and_put_specials_last()
    {
        var details = AddonParser.Details("""
            {"meta":{"id":"s","type":"series","name":"Show","cast":["A","B"],"director":"C, D",
              "videos":[{"id":"s:2:1","title":"Later","season":2,"episode":1},
                        {"id":"s:0:1","title":"Special","season":0,"episode":1},
                        {"id":"s:1:2","name":"Second","season":1,"number":2},
                        {"id":"s:1:1","season":1,"episode":1,"released":"2020-01-01T00:00:00.000Z"}]}}
            """, "Test")!;

        Assert.Equal([1, 2, 0], details.Seasons);
        Assert.Equal("Episode 1", details.Episodes.First(e => e.Id == "s:1:1").Title);
        Assert.Equal(2020, details.Episodes.First(e => e.Id == "s:1:1").Released!.Value.Year);
        Assert.Equal(["C", "D"], details.Directors);
    }

    [Fact]
    public void An_empty_meta_means_the_addon_does_not_know_the_title() =>
        Assert.Null(AddonParser.Details("""{"meta":{}}""", "Test"));

    [Fact]
    public void Sources_are_sorted_by_what_can_play_them()
    {
        var streams = AddonParser.Streams("""
            {"streams":[
              {"url":"https://cdn.example/a.mkv","name":"HD","title":"File","behaviorHints":{"videoSize":1000,
                "proxyHeaders":{"request":{"Referer":"https://r.example","X-Key":"1","Bad":"a\r\nInjected: 1"}}},
                "subtitles":[{"url":"https://cdn.example/a.srt","lang":"eng"},{"url":"file:///C:/x.srt","lang":"eng"}]},
              {"infoHash":"abc"},{"url":"magnet:?xt=1"},{"externalUrl":"https://shop.example"},{"ytId":"y"},
              {"nzbUrl":"https://n.example/x.nzb"},{"clientResolve":{"type":"debrid"}},
              {"url":"file:///C:/Windows/win.ini"},{"externalUrl":"calc:run"},{"name":"nothing"}]}
            """, "Test");

        Assert.Equal(
            [SourceKind.Direct, SourceKind.Torrent, SourceKind.Torrent, SourceKind.External, SourceKind.YouTube,
             SourceKind.Usenet, SourceKind.Unsupported, SourceKind.Unsupported, SourceKind.Unsupported],
            streams.Select(s => s.Kind));
        Assert.All(streams.Where(s => s.Kind is not (SourceKind.Direct or SourceKind.External)), s => Assert.Null(s.Url));
        Assert.Equal(["Referer", "X-Key"], streams[0].RequestHeaders.Keys.Order());
        Assert.True(streams[0].NeedsUnsupportedHeaders);
        Assert.Equal(1000, streams[0].SizeBytes);
        Assert.Single(streams[0].Subtitles);
    }

    [Fact]
    public async Task Paging_continues_from_what_the_addon_sent()
    {
        var server = new FakeServer
        {
            ["/catalog/movie/top.json"] = """{"metas":[{"id":"1","type":"movie","name":"One"},{"id":"bad"}]}""",
            ["/catalog/movie/top/skip=2.json"] = """{"metas":[]}""",
        };
        var client = new AddonClient(new HttpClient(server));
        var source = new CatalogRef(new InstalledAddon("https://a.example/manifest.json"),
            new AddonCatalog("movie", "top", "Top", [new CatalogExtra("skip", false, [])]));

        var first = await client.GetCatalogAsync(source);
        Assert.Single(first.Items);
        Assert.Equal(2, first.NextSkip);
        Assert.Null((await client.GetCatalogAsync(source, first.NextSkip!.Value)).NextSkip);
    }

    [Theory]
    [InlineData("<html>")]
    [InlineData("[]")]
    [InlineData("null")]
    [InlineData("""{"id":5}""")]
    public async Task Unreadable_manifests_become_a_readable_error(string body)
    {
        var client = new AddonClient(new HttpClient(new FakeServer { ["/manifest.json"] = body }));
        await Assert.ThrowsAsync<AddonException>(() => client.GetManifestAsync("https://a.example/manifest.json"));
    }
}

internal sealed class FakeServer : HttpMessageHandler
{
    private readonly Dictionary<string, string> _responses = [];

    public string this[string path] { set => _responses[path] = value; }

    protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken ct) =>
        Task.FromResult(_responses.TryGetValue(request.RequestUri!.AbsolutePath, out var body)
            ? new HttpResponseMessage(HttpStatusCode.OK) { Content = new StringContent(body) }
            : new HttpResponseMessage(HttpStatusCode.NotFound));
}
