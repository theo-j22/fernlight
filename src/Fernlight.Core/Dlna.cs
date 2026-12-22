using System.Collections.Concurrent;
using System.Globalization;
using System.Net;
using System.Net.NetworkInformation;
using System.Net.Sockets;
using System.Text;
using System.Xml;
using System.Xml.Linq;

namespace Fernlight.Core;

public sealed class CastException(string message, Exception? inner = null) : Exception(message, inner);

/// <summary>What a TV says it is doing.</summary>
public sealed record CastStatus(string State, TimeSpan Position, TimeSpan Duration)
{
    public bool IsPlaying => State == "PLAYING";
    public bool IsStopped => State is "STOPPED" or "NO_MEDIA_PRESENT";
}

/// <summary>A TV or speaker on the home network that plays what it is told to over UPnP (also called DLNA).</summary>
public sealed class DlnaDevice
{
    internal const string Features = "DLNA.ORG_OP=01;DLNA.ORG_CI=0;DLNA.ORG_FLAGS=01700000000000000000000000000000";
    private const string Renderer = "urn:schemas-upnp-org:device:MediaRenderer:1";
    private const string Transport = "urn:schemas-upnp-org:service:AVTransport:";
    private const string Rendering = "urn:schemas-upnp-org:service:RenderingControl:";
    private static readonly IPEndPoint Multicast = new(IPAddress.Parse("239.255.255.250"), 1900);

    private readonly HttpClient _http;
    private readonly (string Type, Uri Url) _transport;
    private readonly (string Type, Uri Url)? _rendering;

    private DlnaDevice(HttpClient http, string id, string name, IPAddress address, (string, Uri) transport, (string, Uri)? rendering) =>
        (_http, Id, Name, Address, _transport, _rendering) = (http, id, name, address, transport, rendering);

    public string Id { get; }
    public string Name { get; }
    public IPAddress Address { get; }

    /// <summary>Asks the network for devices and reports each one once, until cancelled.</summary>
    public static async Task DiscoverAsync(HttpClient http, Action<DlnaDevice> found, CancellationToken ct)
    {
        var seen = new ConcurrentDictionary<string, bool>();
        await Task.WhenAll(LocalAddresses().Select(address => SearchAsync(http, address, seen, found, ct))).ConfigureAwait(false);
    }

    private static IEnumerable<IPAddress> LocalAddresses()
    {
        try
        {
            return [.. NetworkInterface.GetAllNetworkInterfaces()
                .Where(n => n.OperationalStatus == OperationalStatus.Up && n.NetworkInterfaceType != NetworkInterfaceType.Loopback)
                .SelectMany(n => n.GetIPProperties().UnicastAddresses)
                .Select(a => a.Address).Where(a => a.AddressFamily == AddressFamily.InterNetwork)];
        }
        catch (NetworkInformationException) { return []; }
    }

    private static async Task SearchAsync(HttpClient http, IPAddress local, ConcurrentDictionary<string, bool> seen, Action<DlnaDevice> found, CancellationToken ct)
    {
        try
        {
            using var socket = new UdpClient(new IPEndPoint(local, 0));
            var question = Encoding.ASCII.GetBytes(
                $"M-SEARCH * HTTP/1.1\r\nHOST: {Multicast}\r\nMAN: \"ssdp:discover\"\r\nMX: 2\r\nST: {Renderer}\r\n\r\n");
            // Answers can get lost, so the question is repeated.
            var asking = Task.Run(async () =>
            {
                while (true)
                {
                    await socket.SendAsync(question, Multicast, ct).ConfigureAwait(false);
                    await Task.Delay(TimeSpan.FromSeconds(4), ct).ConfigureAwait(false);
                }
            }, ct);
            while (!asking.IsFaulted)
            {
                var answer = await socket.ReceiveAsync(ct).ConfigureAwait(false);
                var location = Encoding.UTF8.GetString(answer.Buffer).Split("\r\n")
                    .FirstOrDefault(l => l.StartsWith("LOCATION:", StringComparison.OrdinalIgnoreCase))?[9..].Trim();
                // A device may only describe itself, not send the app to another address.
                if (!Uri.TryCreate(location, UriKind.Absolute, out var url) || url.Host != answer.RemoteEndPoint.Address.ToString()) continue;
                if (seen.TryAdd(url.AbsoluteUri, true)) _ = ReportAsync(url);
            }
        }
        catch (Exception e) when (e is SocketException or OperationCanceledException)
        {
            // This network adapter cannot search. The others still can.
        }

        async Task ReportAsync(Uri url)
        {
            try
            {
                if (await DescribeAsync(http, url, ct).ConfigureAwait(false) is { } device && !ct.IsCancellationRequested) found(device);
            }
            catch (Exception e) when (e is CastException or OperationCanceledException) { }
        }
    }

    /// <summary>Reads a device's description, or returns null if it cannot play video on request.</summary>
    public static async Task<DlnaDevice?> DescribeAsync(HttpClient http, Uri url, CancellationToken ct = default)
    {
        XDocument xml;
        try { xml = Parse(await http.GetStringAsync(url, ct).ConfigureAwait(false)); }
        catch (Exception e) when (e is HttpRequestException or XmlException) { throw new CastException("The device did not describe itself.", e); }

        var root = Uri.TryCreate(Value(xml.Root, "URLBase"), UriKind.Absolute, out var given) && given.Host == url.Host ? given : url;
        (string, Uri)? Service(string type)
        {
            var service = xml.Descendants().FirstOrDefault(e => e.Name.LocalName == "service" && Value(e, "serviceType")?.StartsWith(type) == true);
            return Uri.TryCreate(root, Value(service, "controlURL"), out var control) && control.Host == url.Host && service is not null
                ? (Value(service, "serviceType")!, control) : null;
        }
        if (Service(Transport) is not { } transport || !IPAddress.TryParse(url.Host, out var address)) return null;
        var device = xml.Descendants().FirstOrDefault(e => e.Name.LocalName == "device");
        return new DlnaDevice(http, Value(device, "UDN") ?? url.AbsoluteUri, Value(device, "friendlyName") ?? url.Host, address, transport, Service(Rendering));
    }

    public async Task LoadAsync(string url, string contentType, string title, CancellationToken ct = default)
    {
        XNamespace didl = "urn:schemas-upnp-org:metadata-1-0/DIDL-Lite/", dc = "http://purl.org/dc/elements/1.1/", upnp = "urn:schemas-upnp-org:metadata-1-0/upnp/";
        var about = new XElement(didl + "DIDL-Lite", new XAttribute(XNamespace.Xmlns + "dc", dc), new XAttribute(XNamespace.Xmlns + "upnp", upnp),
            new XElement(didl + "item", new XAttribute("id", "0"), new XAttribute("parentID", "-1"), new XAttribute("restricted", "1"),
                new XElement(dc + "title", title),
                new XElement(upnp + "class", "object.item.videoItem.movie"),
                new XElement(didl + "res", new XAttribute("protocolInfo", $"http-get:*:{contentType}:{Features}"), url)));
        await CallAsync(_transport, "SetAVTransportURI", ct, ("CurrentURI", url), ("CurrentURIMetaData", about.ToString(SaveOptions.DisableFormatting))).ConfigureAwait(false);
    }

    public Task PlayAsync(CancellationToken ct = default) => CallAsync(_transport, "Play", ct, ("Speed", "1"));

    public Task PauseAsync(CancellationToken ct = default) => CallAsync(_transport, "Pause", ct);

    public Task StopAsync(CancellationToken ct = default) => CallAsync(_transport, "Stop", ct);

    public Task SeekAsync(TimeSpan position, CancellationToken ct = default) =>
        CallAsync(_transport, "Seek", ct, ("Unit", "REL_TIME"), ("Target", $"{(int)position.TotalHours}:{position:mm\\:ss}"));

    public Task SetVolumeAsync(int percent, CancellationToken ct = default) => _rendering is not { } rendering ? Task.CompletedTask
        : CallAsync(rendering, "SetVolume", ct, ("Channel", "Master"), ("DesiredVolume", Math.Clamp(percent, 0, 100).ToString(CultureInfo.InvariantCulture)));

    public async Task<CastStatus> GetStatusAsync(CancellationToken ct = default)
    {
        var state = await CallAsync(_transport, "GetTransportInfo", ct).ConfigureAwait(false);
        var position = await CallAsync(_transport, "GetPositionInfo", ct).ConfigureAwait(false);
        return new CastStatus(Value(state, "CurrentTransportState") ?? "", Time(Value(position, "RelTime")), Time(Value(position, "TrackDuration")));
    }

    private async Task<XElement> CallAsync((string Type, Uri Url) service, string action, CancellationToken ct, params (string Name, string Value)[] arguments)
    {
        XNamespace soap = "http://schemas.xmlsoap.org/soap/envelope/", type = service.Type;
        var body = new XElement(soap + "Envelope", new XAttribute(XNamespace.Xmlns + "s", soap),
            new XAttribute(soap + "encodingStyle", "http://schemas.xmlsoap.org/soap/encoding/"),
            new XElement(soap + "Body", new XElement(type + action, new XAttribute(XNamespace.Xmlns + "u", type),
                new XElement("InstanceID", 0), arguments.Select(a => new XElement(a.Name, a.Value)))));
        using var request = new HttpRequestMessage(HttpMethod.Post, service.Url)
        {
            Content = new StringContent("<?xml version=\"1.0\" encoding=\"utf-8\"?>" + body.ToString(SaveOptions.DisableFormatting), Encoding.UTF8, "text/xml"),
        };
        request.Headers.TryAddWithoutValidation("SOAPACTION", $"\"{service.Type}#{action}\"");
        try
        {
            using var response = await _http.SendAsync(request, ct).ConfigureAwait(false);
            var text = await response.Content.ReadAsStringAsync(ct).ConfigureAwait(false);
            if (!response.IsSuccessStatusCode) throw new CastException($"{Name} refused. It may not support this kind of video.");
            return Parse(text).Root!;
        }
        catch (Exception e) when (e is HttpRequestException or XmlException || (e is OperationCanceledException && !ct.IsCancellationRequested))
        {
            throw new CastException($"{Name} did not answer.", e);
        }
    }

    // A reader made this way refuses document type definitions, which could otherwise load files or exhaust memory.
    private static XDocument Parse(string text)
    {
        using var reader = XmlReader.Create(new StringReader(text));
        return XDocument.Load(reader);
    }

    private static string? Value(XElement? parent, string name) =>
        parent?.Descendants().FirstOrDefault(e => e.Name.LocalName == name)?.Value.Trim() is { Length: > 0 } text ? text : null;

    private static TimeSpan Time(string? text) => TimeSpan.TryParse(text, CultureInfo.InvariantCulture, out var time) ? time : TimeSpan.Zero;
}

/// <summary>One video playing on a TV.</summary>
public sealed class CastSession : IDisposable
{
    private readonly MediaRelay _relay;

    private CastSession(DlnaDevice device, MediaRelay relay) => (Device, _relay) = (device, relay);

    public DlnaDevice Device { get; }

    public static async Task<CastSession> StartAsync(
        DlnaDevice device, HttpClient streaming, Uri source, IReadOnlyDictionary<string, string> headers, string? fileName, string title, TimeSpan from, CancellationToken ct = default)
    {
        MediaRelay relay;
        try { relay = new MediaRelay(AddressTowards(device.Address), device.Address, source, headers, ContentTypeFor(fileName ?? source.AbsolutePath), streaming); }
        catch (SocketException e) { throw new CastException("This PC could not open a connection for the TV.", e); }

        var session = new CastSession(device, relay);
        try
        {
            await device.LoadAsync(relay.Url, relay.ContentType, title, ct).ConfigureAwait(false);
            await device.PlayAsync(ct).ConfigureAwait(false);
            if (from > TimeSpan.Zero) await SeekWhenReadyAsync(device, from, ct).ConfigureAwait(false);
            return session;
        }
        catch
        {
            session.Dispose();
            throw;
        }
    }

    public void Dispose() => _relay.Dispose();

    /// <summary>A TV only accepts a seek once it has started playing.</summary>
    private static async Task SeekWhenReadyAsync(DlnaDevice device, TimeSpan to, CancellationToken ct)
    {
        for (var attempt = 0; attempt < 20; attempt++)
        {
            if ((await device.GetStatusAsync(ct).ConfigureAwait(false)).IsPlaying)
            {
                try { await device.SeekAsync(to, ct).ConfigureAwait(false); }
                catch (CastException) { /* It plays, but from the start. */ }
                return;
            }
            await Task.Delay(500, ct).ConfigureAwait(false);
        }
    }

    private static IPAddress AddressTowards(IPAddress device)
    {
        using var socket = new Socket(AddressFamily.InterNetwork, SocketType.Dgram, ProtocolType.Udp);
        socket.Connect(device, 9);
        return ((IPEndPoint)socket.LocalEndPoint!).Address;
    }

    public static string ContentTypeFor(string name) => Path.GetExtension(name).ToLowerInvariant() switch
    {
        ".mkv" => "video/x-matroska",
        ".webm" => "video/webm",
        ".avi" => "video/x-msvideo",
        ".mov" => "video/quicktime",
        ".ts" or ".m2ts" => "video/mp2t",
        ".m3u8" => "application/vnd.apple.mpegurl",
        _ => "video/mp4",
    };
}
