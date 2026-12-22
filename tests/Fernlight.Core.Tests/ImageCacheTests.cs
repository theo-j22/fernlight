using System.Net;
using Fernlight.Core;

namespace Fernlight.Core.Tests;

public sealed class ImageCacheTests : IDisposable
{
    private readonly string _folder = Directory.CreateTempSubdirectory("fernlight-").FullName;
    private readonly Host _host = new();

    public void Dispose() => Directory.Delete(_folder, recursive: true);

    private ImageCache Open(long maxBytes = 1000) => new(_folder, new HttpClient(_host), maxBytes);

    [Fact]
    public async Task A_picture_is_downloaded_once_and_survives_a_restart()
    {
        Assert.Equal(100, (await Open().GetAsync("https://art.test/a"))!.Length);
        Assert.Equal(100, (await Open().GetAsync("https://art.test/a"))!.Length);
        Assert.Equal(1, _host.Requests);
    }

    [Fact]
    public async Task Cards_that_want_the_same_picture_share_one_download()
    {
        _host.Gate = new TaskCompletionSource();
        var cache = Open();
        var first = cache.GetAsync("https://art.test/a");
        var second = cache.GetAsync("https://art.test/a");
        await Task.Delay(200);
        _host.Gate.SetResult();
        await Task.WhenAll(first, second);
        Assert.Equal(1, _host.Requests);
    }

    [Theory]
    [InlineData(null)]
    [InlineData(@"\\server\share\a.png")]
    [InlineData("file:///etc/hosts")]
    [InlineData("https://art.test/missing")]
    [InlineData("https://art.test/page")]
    public async Task Anything_but_a_picture_from_the_web_gives_nothing(string? url)
    {
        Assert.Null(await Open().GetAsync(url));
        Assert.Empty(Directory.GetFiles(_folder));
    }

    [Fact]
    public async Task Trimming_drops_what_was_shown_longest_ago()
    {
        var cache = Open(maxBytes: 250);
        await cache.GetAsync("https://art.test/old");
        foreach (var file in Directory.GetFiles(_folder)) File.SetLastAccessTimeUtc(file, DateTime.UtcNow.AddDays(-2));
        await cache.GetAsync("https://art.test/b");
        await cache.GetAsync("https://art.test/c");
        cache.Trim();

        Assert.Equal(2, Directory.GetFiles(_folder).Length);
        await cache.GetAsync("https://art.test/b");
        Assert.Equal(3, _host.Requests);
        await cache.GetAsync("https://art.test/old");
        Assert.Equal(4, _host.Requests);
    }

    private sealed class Host : HttpMessageHandler
    {
        private int _requests;
        public int Requests => _requests;
        public TaskCompletionSource? Gate { get; set; }

        protected override async Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken ct)
        {
            Interlocked.Increment(ref _requests);
            if (Gate is not null) await Gate.Task;
            return request.RequestUri!.AbsolutePath switch
            {
                "/missing" => new HttpResponseMessage(HttpStatusCode.NotFound),
                "/page" => new HttpResponseMessage(HttpStatusCode.OK) { Content = new StringContent("<html>", null, "text/html") },
                _ => new HttpResponseMessage(HttpStatusCode.OK) { Content = new ByteArrayContent(new byte[100]) },
            };
        }
    }
}
