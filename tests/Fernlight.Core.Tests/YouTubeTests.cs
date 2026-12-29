using System.Net;
using System.Net.Http.Headers;

namespace Fernlight.Core.Tests;

public sealed class YouTubeTests : IDisposable
{
    private readonly string _folder = Directory.CreateTempSubdirectory().FullName;

    public void Dispose() => Directory.Delete(_folder, recursive: true);

    [Theory]
    [InlineData("https://www.youtube.com/watch?v=abcdefghijk&t=5", "https://www.youtube.com/watch?v=abcdefghijk&t=5")]
    [InlineData("youtu.be/abcdefghijk", "https://youtu.be/abcdefghijk")]
    [InlineData("http://m.youtube.com/@name", "https://www.youtube.com/@name")]
    [InlineData("https://youtube.com.example.com/watch?v=abcdefghijk", null)]
    [InlineData("https://www.youtube.com/", null)]
    [InlineData("cats and dogs", null)]
    [InlineData("cats", null)]
    public void Recognises_addresses(string text, string? address) => Assert.Equal(address, YouTube.ReadAddress(text));

    [Fact]
    public void Reads_the_feed_of_a_channel()
    {
        var channel = new YouTubeChannel("UCabcdefghijklmnopqrstuv", "Channel", null);
        var video = Assert.Single(YouTube.ReadFeed("""
            <feed xmlns:yt="http://www.youtube.com/xml/schemas/2015" xmlns="http://www.w3.org/2005/Atom">
              <title>Channel</title>
              <entry><yt:videoId>abcdefghijk</yt:videoId><title>A &amp; B</title><published>2026-12-20T10:00:00+00:00</published></entry>
              <entry><yt:videoId>../bad</yt:videoId><title>Bad</title></entry>
            </feed>
            """, channel));
        Assert.Equal(("abcdefghijk", "A & B", "Channel", channel.Id), (video.Id, video.Title, video.Channel, video.ChannelId));
        Assert.Equal(new DateTimeOffset(2026, 12, 20, 10, 0, 0, TimeSpan.Zero), video.Published);
    }

    private static YouTubeFormat Picture(int height, string codec, bool hdr = false, bool sound = false) =>
        new($"https://v.test/{height}-{codec}{(hdr ? "-hdr" : "")}", 10, 1000) { Height = height, Rate = 30, VideoCodec = codec, IsHdr = hdr, HasSound = sound };

    private static YouTubeFormat Sound(long bitrate, bool dubbed = false) => new($"https://v.test/{bitrate}", 10, bitrate) { HasSound = true, IsDubbed = dubbed };

    [Fact]
    public void Chooses_the_largest_picture_that_is_allowed_with_the_original_sound()
    {
        YouTubeFormat[] formats = [Picture(360, "avc1", sound: true), Picture(1080, "av01"), Picture(1080, "avc1"), Picture(2160, "vp9.2", hdr: true), Picture(2160, "vp9"), Sound(128), Sound(160, dubbed: true), Sound(130)];
        Assert.Equal([2160, 1080, 360], YouTubeFormat.Heights(formats));
        var (picture, sound) = YouTubeFormat.Choose(formats, 1440)!.Value;
        Assert.Equal((1080, "avc1", 130L), (picture.Height, picture.VideoCodec, sound!.Bitrate));
        Assert.Equal("vp9", YouTubeFormat.Choose(formats, 4320)!.Value.Picture.VideoCodec);
        Assert.Equal((360, null), (YouTubeFormat.Choose(formats, 144)!.Value.Picture.Height, YouTubeFormat.Choose(formats, 144)!.Value.Sound));
    }

    [Fact]
    public void Does_not_play_a_silent_picture_when_there_is_one_with_sound()
    {
        YouTubeFormat[] formats = [Picture(1080, "avc1"), Picture(360, "avc1", sound: true)];
        Assert.Equal([360], YouTubeFormat.Heights(formats));
        Assert.Null(YouTubeFormat.Choose([Sound(128)], 1080));
    }

    [Fact]
    public async Task Reads_in_pieces_and_goes_on_after_a_lost_connection()
    {
        var data = new byte[YouTubeStream.PieceSize + 1000];
        Random.Shared.NextBytes(data);
        var site = new Site(data) { CutFirst = true };
        using var stream = new YouTubeStream(new HttpClient(site), "https://v.test/file?a=1", data.Length);
        using var copy = new MemoryStream();
        await stream.CopyToAsync(copy);
        Assert.Equal(data, copy.ToArray());
        Assert.Equal(["0-9898988", "500-9899488", $"9899489-{data.Length - 1}"], site.Ranges);

        stream.Position = data.Length - 3;
        var end = new byte[10];
        Assert.Equal(3, await stream.ReadAsync(end));
        Assert.Equal(data[^3..], end[..3]);
        Assert.Equal(0, await stream.ReadAsync(end));
    }

    [Fact]
    public async Task Hands_picture_and_sound_to_the_player_from_this_PC()
    {
        var data = Enumerable.Range(0, 10).Select(i => (byte)('0' + i)).ToArray();
        using var playback = new YouTubePlayback(new HttpClient(new Site(data)), [Picture(720, "avc1"), Picture(1080, "avc1"), Sound(128)], 1080, [], (_, _, _) => Task.CompletedTask, _folder);
        Assert.True(new Uri(playback.PictureUrl).IsLoopback);
        using var http = new HttpClient();
        using var request = new HttpRequestMessage(HttpMethod.Get, playback.SoundUrl) { Headers = { Range = new RangeHeaderValue(4, 6) } };
        using var response = await http.SendAsync(request);
        Assert.Equal("456", await response.Content.ReadAsStringAsync());

        var before = playback.PictureUrl;
        playback.Choose(720);
        Assert.Equal(720, playback.Height);
        Assert.NotEqual(before, playback.PictureUrl);
    }

    [Fact]
    public async Task Fetches_captions_when_they_are_chosen()
    {
        YoutubeExplode.Videos.ClosedCaptions.ClosedCaptionTrackInfo Track(string code, string name, bool auto) => new($"https://v.test/{code}", new(code, name), auto);
        var playback = new YouTubePlayback(new HttpClient(), [Picture(720, "avc1", sound: true)], 1080, [Track("en", "English", true), Track("de", "German", false)],
            (track, writer, _) => writer.WriteAsync(track.Url), _folder);
        Assert.Equal(["German", "English, automatic"], playback.Captions.Select(c => c.Name));
        Assert.Null(playback.Find("eng"));
        var german = playback.Find("en, ger, de")!;
        var loaded = await playback.LoadAsync(german, default);
        Assert.Equal("https://v.test/de", File.ReadAllText(new Uri(loaded.Url).LocalPath));
        Assert.Same(loaded, playback.Captions[0]);
        Assert.Same(loaded, await playback.LoadAsync(loaded, default));
        playback.Dispose();
        Assert.Empty(Directory.GetDirectories(_folder));
    }

    [Fact]
    public async Task Pages_leave_out_what_was_there_and_begin_again_after_a_failure()
    {
        var fails = true;
        static YouTubeItem Item(string id) => new YouTubeChannel(id, id, null);
        async IAsyncEnumerable<IReadOnlyList<YouTubeItem>> Parts()
        {
            await Task.Yield();
            yield return [Item("a"), Item("b")];
            if (fails) throw new HttpRequestException("x");
            yield return [Item("b")];
            yield return [Item("b"), Item("c")];
        }
        await using var pages = new YouTubePages(_ => Parts());
        Assert.Equal(["a", "b"], (await pages.NextAsync(default))!.Select(i => i.Id));
        Assert.Equal("YouTube could not be reached.", (await Assert.ThrowsAsync<ServiceException>(() => pages.NextAsync(default))).Message);
        fails = false;
        Assert.Equal(["c"], (await pages.NextAsync(default))!.Select(i => i.Id));
        Assert.Null(await pages.NextAsync(default));
    }

    [Fact]
    public void Explains_why_a_video_does_not_play() => Assert.Equal("YouTube does not play this video here: Private video.",
        YouTube.Explain(new YoutubeExplode.Exceptions.VideoUnavailableException("Video 'x' is not available. Reason: 'Private video.'."), default)!.Message);

    [Fact]
    public async Task Takes_a_smaller_picture_when_the_large_one_is_missing()
    {
        List<string> asked = [];
        var images = new ImageCache(_folder, new HttpClient(new Pictures(asked)));
        Assert.Equal([1, 2], await images.GetAsync(YouTube.Wide("abcdefghijk")));
        Assert.Equal(["hq720.jpg", "sddefault.jpg", "hqdefault.jpg"], asked);
        asked.Clear();
        Assert.Null(await images.GetAsync("https://p.test/hq720.jpg"));
        Assert.Single(asked);
    }

    private sealed class Pictures(List<string> asked) : HttpMessageHandler
    {
        protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken ct)
        {
            var name = request.RequestUri!.Segments[^1];
            asked.Add(name);
            return Task.FromResult(new HttpResponseMessage(name == "hqdefault.jpg" ? HttpStatusCode.OK : HttpStatusCode.NotFound) { Content = new ByteArrayContent([1, 2]) });
        }
    }

    [Fact]
    public void Previews_with_a_small_picture()
    {
        Assert.Equal((360, "avc1", false), YouTubePreview.Choose([Picture(1080, "avc1"), Picture(360, "vp9"), Picture(360, "avc1", sound: true), Picture(360, "avc1"), Picture(144, "avc1"), Sound(1)]) is { } f ? (f.Height, f.VideoCodec, f.HasSound) : default);
        Assert.Null(YouTubePreview.Choose([Picture(720, "avc1"), Sound(1)]));
    }

    [Fact]
    public void Knows_a_followed_channel_by_name_when_the_id_is_missing()
    {
        var follows = new YouTubeFollows(_folder, () => "me");
        follows.Toggle(new YouTubeChannel("UC1", "One", null));
        Assert.True(follows.Contains(new YouTubeVideo("a", "A", null, "One")));
        Assert.True(follows.Contains(new YouTubeVideo("a", "A", null, "Renamed", "UC1")));
        Assert.False(follows.Contains(new YouTubeVideo("a", "A", null, "One", "UC2")));
    }

    [Fact]
    public void Follows_channels_for_each_profile()
    {
        var owner = "one";
        var channel = new YouTubeChannel("UC1", "One", null);
        var follows = new YouTubeFollows(_folder, () => owner);
        follows.Toggle(channel);
        owner = "two";
        Assert.Empty(follows.Channels);
        owner = "one";
        Assert.Equal([channel], new YouTubeFollows(_folder, () => owner).Channels);
        follows.Toggle(channel);
        Assert.False(follows.Contains("UC1"));
    }

    [Fact]
    public void Progress_stays_apart_from_films()
    {
        var store = new ProgressStore(_folder);
        var video = new YouTubeVideo("ttcdefghijk", "Clip", "https://p.test/x.jpg", "Channel");
        store.Record(video.Target, 60_000, 600_000, false, DateTimeOffset.Now);
        Assert.Empty(store.ContinueWatching());
        Assert.Single(store.ContinueWatching(youTube: true));
        var entry = Assert.Single(new ProgressStore(_folder).YouTubeHistory());
        // Earlier versions stored a small picture.
        Assert.Equal(video with { Picture = YouTube.Wide(video.Id), Duration = TimeSpan.FromMinutes(10) }, YouTubeVideo.From(entry));
        Assert.Equal(60_000, store.ResumePosition(video.Target));
    }

    [Theory]
    [InlineData(1, 2)]
    [InlineData(3, 4)]
    public async Task Comes_as_a_new_visitor_when_YouTube_refuses_the_files(int refused, int visitors)
    {
        var site = new Door(refused);
        var youTube = new YouTube(YouTube.CreateHttpClient(site));
        for (var time = 0; time < 2; time++)
        {
            using var playback = await youTube.OpenAsync("aqz-KE-bpKQ", 1080, false, _folder, default);
            Assert.Equal(360, playback.Height);
        }
        Assert.Equal(visitors, site.Visitors); // The visitor that was let in stays.
        Assert.Equal(refused, site.Refusals); // One request each, not one for every try.
    }

    [Fact]
    public async Task Gives_up_when_YouTube_refuses_every_visitor()
    {
        var site = new Door(int.MaxValue);
        var error = await Assert.ThrowsAsync<ServiceException>(() => new YouTube(YouTube.CreateHttpClient(site)).OpenAsync("aqz-KE-bpKQ", 1080, false, _folder, default));
        Assert.StartsWith("YouTube refuses to send this video.", error.Message);
        Assert.Equal(4, site.Visitors);
    }

    [Fact]
    public void Reads_suggestions_of_both_kinds()
    {
        var videos = YouTubeSuggestions.Read("""
            {"contents":{"twoColumnWatchNextResults":{"secondaryResults":{"secondaryResults":{"results":[
              {"lockupViewModel":{"contentId":"aaaaaaaaaaa","contentType":"LOCKUP_CONTENT_TYPE_VIDEO",
                "contentImage":{"thumbnailViewModel":{"overlays":[{"thumbnailBottomOverlayViewModel":{"badges":[{"thumbnailBadgeViewModel":{"text":"1:02:03","badgeStyle":"THUMBNAIL_OVERLAY_BADGE_STYLE_DEFAULT"}}]}}]}},
                "metadata":{"lockupMetadataViewModel":{"title":{"content":"First"},"image":{"x":{"browseEndpoint":{"browseId":"UC123"}}},
                  "metadata":{"contentMetadataViewModel":{"metadataRows":[{"metadataParts":[{"text":{"content":"Someone"}}]},{"metadataParts":[{"text":{"content":"1M views"}}]}]}}}}}},
              {"lockupViewModel":{"contentId":"PLx","contentType":"LOCKUP_CONTENT_TYPE_PLAYLIST"}},
              {"lockupViewModel":{"contentId":"bbbbbbbbbbb","contentType":"LOCKUP_CONTENT_TYPE_VIDEO",
                "contentImage":{"badges":[{"thumbnailBadgeViewModel":{"text":"LIVE","badgeStyle":"THUMBNAIL_OVERLAY_BADGE_STYLE_LIVE"}}]},"metadata":{"lockupMetadataViewModel":{"title":{"content":"Now"}}}}},
              {"lockupViewModel":{"contentId":"ccccccccccc","contentType":"LOCKUP_CONTENT_TYPE_VIDEO","metadata":{"lockupMetadataViewModel":{"title":{"content":"Tomorrow"}}}}},
              {"compactVideoRenderer":{"videoId":"ddddddddddd","title":{"simpleText":"Old"},"longBylineText":{"runs":[{"text":"Another","navigationEndpoint":{"browseEndpoint":{"browseId":"UC456"}}}]},"lengthText":{"simpleText":"4:05"}}},
              {"compactVideoRenderer":{"videoId":"aaaaaaaaaaa","title":{"simpleText":"Again"},"lengthText":{"simpleText":"4:05"}}}
            ]}}}}}
            """);
        Assert.Equal(["First", "Now", "Old"], videos.Select(v => v.Title));
        Assert.Equal((TimeSpan.FromSeconds(3723), "Someone", "UC123"), (videos[0].Duration, videos[0].Channel, videos[0].ChannelId));
        Assert.True(videos[1].IsLive);
        Assert.Equal((TimeSpan.FromSeconds(245), "Another", "UC456"), (videos[2].Duration, videos[2].Channel, videos[2].ChannelId));
        Assert.Equal("Old", YouTubeSuggestions.Next(videos, new HashSet<string> { "aaaaaaaaaaa" })!.Title);
    }

    [Fact]
    public async Task Suggests_what_is_like_the_videos_watched_and_then_what_is_popular()
    {
        var suggestions = new YouTubeSuggestions(new HttpClient(new Suggesting()), "IN");
        await using var pages = suggestions.For([Video("watched-one"), Video("watched-two")]);
        Assert.Equal(["like-one-01", "like-two-01", "like-one-02", "like-two-02"], (await pages.NextAsync(default))!.Select(i => i.Id));
        Assert.Equal(["popular-UCO", "popular-UCE"], (await pages.NextAsync(default))!.Select(i => i.Id)); // One of the three pages is broken.
        Assert.Null(await pages.NextAsync(default));

        static YouTubeVideo Video(string id) => new(id, id, null, "");
    }

    private sealed class Suggesting : HttpMessageHandler
    {
        protected override async Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken ct)
        {
            var ask = System.Text.Json.JsonDocument.Parse(await request.Content!.ReadAsStringAsync(ct)).RootElement;
            Assert.Equal("IN", ask.GetProperty("context").GetProperty("client").GetProperty("gl").GetString());
            string[] ids;
            if (request.RequestUri!.AbsolutePath.EndsWith("/next", StringComparison.Ordinal))
            {
                var like = ask.GetProperty("videoId").GetString()!.Replace("watched", "like");
                ids = ["watched-two", $"{like}-01", $"{like}-02"];
            }
            else
            {
                var page = ask.GetProperty("browseId").GetString()!;
                if (page.StartsWith("FE", StringComparison.Ordinal)) return new HttpResponseMessage(HttpStatusCode.BadRequest);
                ids = [$"popular-{page[..3]}"];
            }
            var videos = string.Join(",", ids.Select(id => $$"""{"videoRenderer":{"videoId":"{{id}}","title":{"simpleText":"{{id}}"},"lengthText":{"simpleText":"1:00"} } }"""));
            return new HttpResponseMessage(HttpStatusCode.OK) { Content = new StringContent($"[{videos}]") };
        }
    }

    /// <summary>A YouTube that refuses all files to its first visitors.</summary>
    private sealed class Door(int refused) : HttpMessageHandler
    {
        public int Visitors { get; private set; }
        public int Refusals { get; private set; }

        protected override async Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken ct)
        {
            var address = request.RequestUri!;
            if (address.AbsolutePath == "/sw.js_data")
            {
                // A cookie tells who has been here before.
                var known = request.Headers.TryGetValues("Cookie", out var cookies) ? System.Text.RegularExpressions.Regex.Match(string.Join(";", cookies), "VISITOR_INFO1_LIVE=([0-9]+)").Groups[1].Value : "";
                var number = known.Length > 0 ? int.Parse(known) : ++Visitors;
                var answer = Text($"""[[0,0,[[[0,0,0,0,0,0,0,0,0,0,0,0,0,"visitor-{number}"]]]]]""");
                answer.RequestMessage = request;
                answer.Headers.Add("Set-Cookie", $"VISITOR_INFO1_LIVE={number}; Domain=.youtube.com; Path=/");
                return answer;
            }
            if (address.AbsolutePath == "/youtubei/v1/player")
            {
                var visitor = System.Text.RegularExpressions.Regex.Match(await request.Content!.ReadAsStringAsync(ct), "visitor-([0-9]+)").Groups[1].Value;
                return Text($$"""
                    {"playabilityStatus":{"status":"OK"},"videoDetails":{"videoId":"aqz-KE-bpKQ","title":"Clip"},"streamingData":{"formats":[
                    {"itag":18,"url":"https://r1.googlevideo.com/videoplayback?visitor={{visitor}}","mimeType":"video/mp4; codecs=\"avc1.42001E, mp4a.40.2\"","bitrate":500000,"width":640,"height":360,"contentLength":"1000","qualityLabel":"360p","fps":30} ] } }
                    """);
            }
            if (address.Host != "r1.googlevideo.com") return new HttpResponseMessage(HttpStatusCode.NotFound);
            if (int.Parse(address.Query.Split("visitor=")[1].Split('&')[0]) > refused) return Text("ok");
            Refusals++;
            return new HttpResponseMessage(HttpStatusCode.Forbidden);
        }

        private static HttpResponseMessage Text(string text) => new(HttpStatusCode.OK) { Content = new StringContent(text) };
    }

    private sealed class Site(byte[] data) : HttpMessageHandler
    {
        public List<string> Ranges { get; } = [];
        public bool CutFirst { get; init; }

        protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken ct)
        {
            var range = request.RequestUri!.Query.Split("range=")[1];
            Ranges.Add(range);
            var (from, to) = (int.Parse(range.Split('-')[0]), int.Parse(range.Split('-')[1]));
            var part = CutFirst && Ranges.Count == 1 ? data[..500] : data[from..(to + 1)];
            return Task.FromResult(new HttpResponseMessage(HttpStatusCode.OK) { Content = new StreamContent(new MemoryStream(part)) });
        }
    }
}
