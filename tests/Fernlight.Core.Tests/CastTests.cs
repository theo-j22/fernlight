using System.Net;
using System.Net.Http.Headers;
using System.Net.Sockets;
using System.Text;
using System.Xml.Linq;
using Fernlight.Core;

namespace Fernlight.Core.Tests;

public sealed class CastTests : IDisposable
{
    private static readonly Dictionary<string, string> NoHeaders = [];
    private readonly string _file = Path.GetTempFileName();

    public CastTests() => File.WriteAllText(_file, "0123456789");

    public void Dispose() => File.Delete(_file);

    private MediaRelay Relay(IPAddress? device = null) =>
        new(IPAddress.Loopback, device ?? IPAddress.Loopback, new Uri(_file), NoHeaders, "video/mp4", new HttpClient());

    [Fact]
    public async Task The_relay_serves_a_file_whole_and_in_parts()
    {
        using var relay = Relay();
        using var http = new HttpClient();
        Assert.Equal("0123456789", await http.GetStringAsync(relay.Url));

        foreach (var (from, to, expected) in ((long?, long?, string)[])[(2, 4, "234"), (7, null, "789"), (null, 2, "89")])
        {
            using var request = new HttpRequestMessage(HttpMethod.Get, relay.Url) { Headers = { Range = new RangeHeaderValue(from, to) } };
            using var response = await http.SendAsync(request);
            Assert.Equal(HttpStatusCode.PartialContent, response.StatusCode);
            Assert.Equal(expected, await response.Content.ReadAsStringAsync());
        }
    }

    [Fact]
    public async Task The_relay_passes_on_headers_and_ranges_to_a_web_source()
    {
        var source = new Source();
        using var relay = new MediaRelay(IPAddress.Loopback, IPAddress.Loopback, new Uri("https://cdn.test/film.mkv"),
            new Dictionary<string, string> { ["Referer"] = "https://site.test/" }, "video/x-matroska", new HttpClient(source));
        using var http = new HttpClient();
        using var request = new HttpRequestMessage(HttpMethod.Get, relay.Url) { Headers = { Range = new RangeHeaderValue(5, null) } };
        using var response = await http.SendAsync(request);

        Assert.Equal("video", await response.Content.ReadAsStringAsync());
        Assert.Equal("video/x-matroska", response.Content.Headers.ContentType!.MediaType);
        Assert.Equal("bytes 5-9/10", response.Content.Headers.ContentRange!.ToString());
        Assert.Equal(("https://site.test/", "bytes=5-"), (source.Referrer, source.Range));
    }

    [Fact]
    public async Task The_relay_answers_only_the_chosen_device_at_the_secret_address()
    {
        using var http = new HttpClient();
        using var relay = Relay();
        using var wrong = await http.GetAsync(new Uri(new Uri(relay.Url), "/video"));
        Assert.Equal(HttpStatusCode.NotFound, wrong.StatusCode);

        using var forOther = Relay(IPAddress.Parse("192.0.2.1"));
        await Assert.ThrowsAsync<HttpRequestException>(() => http.GetAsync(forOther.Url));
    }

    [Fact]
    public async Task A_tv_is_told_what_to_play_and_from_where()
    {
        var tv = new Tv();
        var device = await DlnaDevice.DescribeAsync(new HttpClient(tv), new Uri("http://127.0.0.1:9/desc.xml"));
        Assert.Equal("Living room & more", device!.Name);

        using var session = await CastSession.StartAsync(device, new HttpClient(), new Uri(_file), NoHeaders, "a.mkv", "Tom & <Jerry>", TimeSpan.FromSeconds(3725));
        Assert.Equal(["SetAVTransportURI", "Play", "GetTransportInfo", "GetPositionInfo", "Seek"], tv.Calls.Select(c => c.Action));
        var load = tv.Calls[0].Body;
        Assert.StartsWith("http://127.0.0.1:", load.Descendants("CurrentURI").Single().Value);
        var about = XDocument.Parse(load.Descendants("CurrentURIMetaData").Single().Value);
        Assert.Equal("Tom & <Jerry>", about.Descendants().Single(e => e.Name.LocalName == "title").Value);
        Assert.Contains("video/x-matroska", about.Descendants().Single(e => e.Name.LocalName == "res").Attribute("protocolInfo")!.Value);
        Assert.Equal("1:02:05", tv.Calls[^1].Body.Descendants("Target").Single().Value);

        var status = await device.GetStatusAsync();
        Assert.True(status.IsPlaying);
        Assert.Equal(TimeSpan.FromMinutes(90), status.Duration);

        tv.Refuse = true;
        await Assert.ThrowsAsync<CastException>(() => device.PauseAsync());
    }

    [Theory]
    [InlineData("<!DOCTYPE a [<!ENTITY x \"y\">]><root>&x;</root>")]
    [InlineData("not xml")]
    public async Task A_bad_description_is_refused(string text) =>
        await Assert.ThrowsAsync<CastException>(() => DlnaDevice.DescribeAsync(new HttpClient(new Tv { Description = text }), new Uri("http://127.0.0.1:9/d")));

    [Fact]
    public void Subtitle_style_becomes_player_options()
    {
        var options = new SubtitleStyle { Color = 0xFFD700, BackgroundPercent = 50, OutlinePercent = 0, Bold = true, Font = "Georgia" }.VlcOptions();
        Assert.Contains("--freetype-color=16766720", options);
        Assert.Contains("--freetype-background-opacity=127", options);
        Assert.Contains("--freetype-outline-opacity=0", options);
        Assert.Contains("--freetype-bold", options);
        Assert.Contains("--freetype-font=Georgia", options);
    }

    private sealed class Source : HttpMessageHandler
    {
        public string? Referrer, Range;

        protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken ct)
        {
            (Referrer, Range) = (request.Headers.Referrer?.ToString(), request.Headers.Range?.ToString());
            var content = new StringContent("video");
            content.Headers.ContentRange = new ContentRangeHeaderValue(5, 9, 10);
            return Task.FromResult(new HttpResponseMessage(HttpStatusCode.PartialContent) { Content = content });
        }
    }

    private sealed class Tv : HttpMessageHandler
    {
        public List<(string Action, XDocument Body)> Calls { get; } = [];
        public bool Refuse { get; set; }
        public string Description { get; init; } = """
            <root xmlns="urn:schemas-upnp-org:device-1-0"><device><friendlyName>Living room &amp; more</friendlyName><UDN>uuid:1</UDN>
            <serviceList><service><serviceType>urn:schemas-upnp-org:service:AVTransport:1</serviceType><controlURL>/av</controlURL></service></serviceList>
            </device></root>
            """;

        protected override async Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken ct)
        {
            if (request.Method == HttpMethod.Get) return Ok(Description);
            if (Refuse) return new HttpResponseMessage(HttpStatusCode.InternalServerError) { Content = new StringContent("<a/>") };
            var action = request.Headers.GetValues("SOAPACTION").Single().Trim('"').Split('#')[1];
            Calls.Add((action, XDocument.Parse(await request.Content!.ReadAsStringAsync(ct))));
            return Ok(action switch
            {
                "GetTransportInfo" => "<r><CurrentTransportState>PLAYING</CurrentTransportState></r>",
                "GetPositionInfo" => "<r><RelTime>0:10:00</RelTime><TrackDuration>1:30:00</TrackDuration></r>",
                _ => "<r/>",
            });
        }

        private static HttpResponseMessage Ok(string text) => new(HttpStatusCode.OK) { Content = new StringContent(text, Encoding.UTF8, "text/xml") };
    }
}
