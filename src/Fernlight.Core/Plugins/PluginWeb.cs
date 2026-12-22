using System.Net;
using System.Net.Http.Headers;
using System.Net.Sockets;
using System.Text;
using System.Text.Json;

namespace Fernlight.Core;

/// <summary>
/// Web requests of plugins. They may ask any site on the internet but nothing on this PC or the home network, where a
/// router or another program may trust whoever asks.
/// </summary>
public sealed class PluginWeb
{
    /// <summary>What a plugin gets for the user's TMDB key. The real one is only put in on the way to TMDB.</summary>
    public const string KeyStandIn = "tmdb-key-of-the-user";

    private const int MaxBytes = 16 * 1024 * 1024, MaxHeader = 8 * 1024;
    private const string Browser = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Fernlight/0.4";
    private static readonly TimeSpan Limit = TimeSpan.FromSeconds(30);
    private readonly HttpClient _following, _plain;
    private readonly Func<string?> _tmdbKey;

    public PluginWeb(Func<string?> tmdbKey) : this(tmdbKey, Handler(true), Handler(false)) { }

    internal PluginWeb(Func<string?> tmdbKey, HttpMessageHandler following, HttpMessageHandler plain) =>
        (_tmdbKey, _following, _plain) = (tmdbKey, new HttpClient(following) { Timeout = Limit }, new HttpClient(plain) { Timeout = Limit });

    /// <summary>Every answer is described, also a failure, because that is what plugins look at.</summary>
    internal async Task<string?> FetchAsync(string address, string method, string headers, string bodyKind, string body, bool follow, CancellationToken ct)
    {
        try
        {
            if (!Uri.TryCreate(address, UriKind.Absolute, out var url) || url.Scheme is not ("http" or "https")) throw new HttpRequestException("Not a web address.");
            using var request = new HttpRequestMessage(new HttpMethod(method.Length > 0 ? method : "GET"), WithKey(url));
            if (bodyKind is "text" or "base64")
            {
                var bytes = bodyKind == "text" ? Encoding.UTF8.GetBytes(body) : Convert.FromBase64String(body);
                if (request.Method != HttpMethod.Get && request.Method != HttpMethod.Head) request.Content = new ByteArrayContent(bytes);
            }
            AddHeaders(request, headers);
            using var response = await (follow ? _following : _plain).SendAsync(request, HttpCompletionOption.ResponseHeadersRead, ct).ConfigureAwait(false);
            var content = await ReadAsync(response, ct).ConfigureAwait(false);
            var received = response.Headers.Concat(response.Content.Headers).ToDictionary(h => h.Key.ToLowerInvariant(), h => Cut(string.Join(", ", h.Value)));
            return Describe((int)response.StatusCode, response.ReasonPhrase ?? "", Hide(response.RequestMessage?.RequestUri ?? url), Decode(content, response.Content.Headers.ContentType), content, received);
        }
        catch (Exception e) when (e is HttpRequestException or IOException or FormatException or ArgumentException or NotSupportedException || e is OperationCanceledException && !ct.IsCancellationRequested)
        {
            return Describe(0, e is OperationCanceledException ? "Timeout" : "Failed", address, "", [], []);
        }
    }

    private static string Describe(int status, string reason, string url, string text, byte[] bytes, Dictionary<string, string> headers)
    {
        var answer = new Dictionary<string, JsonElement>
        {
            ["ok"] = PluginJson.Of(status is >= 200 and < 300), ["status"] = PluginJson.Of(status), ["statusText"] = PluginJson.Of(reason), ["url"] = PluginJson.Of(url),
            ["body"] = PluginJson.Of(text), ["bodyBase64"] = PluginJson.Of(Convert.ToBase64String(bytes)),
            ["headers"] = JsonSerializer.SerializeToElement(headers, PluginJson.Default.DictionaryStringString),
        };
        return JsonSerializer.Serialize(answer, PluginJson.Default.DictionaryStringJsonElement);
    }

    private Uri WithKey(Uri url) => url is { Scheme: "https", Host: "api.themoviedb.org", IsDefaultPort: true } && _tmdbKey() is { } key
        ? new Uri(url.AbsoluteUri.Replace(KeyStandIn, Uri.EscapeDataString(key))) : url;

    private string Hide(Uri url) => _tmdbKey() is { } key ? url.AbsoluteUri.Replace(Uri.EscapeDataString(key), KeyStandIn) : url.AbsoluteUri;

    private static void AddHeaders(HttpRequestMessage request, string json)
    {
        using var document = JsonDocument.Parse(json.Length > 0 ? json : "{}");
        foreach (var header in document.RootElement.EnumerateObject())
        {
            var value = header.Value.ToString();
            // These two follow from the request itself.
            if (header.Name.Equals("Host", StringComparison.OrdinalIgnoreCase) || header.Name.Equals("Content-Length", StringComparison.OrdinalIgnoreCase)) continue;
            // The answer would arrive in a form that nobody unpacks.
            if (header.Name.Equals("Accept-Encoding", StringComparison.OrdinalIgnoreCase)) continue;
            if (!request.Headers.TryAddWithoutValidation(header.Name, value)) request.Content?.Headers.TryAddWithoutValidation(header.Name, value);
        }
        if (!request.Headers.Contains("User-Agent")) request.Headers.TryAddWithoutValidation("User-Agent", Browser);
        if (request.Content is { } content && content.Headers.ContentType is null && !content.Headers.Contains("Content-Type")) content.Headers.TryAddWithoutValidation("Content-Type", "text/plain;charset=UTF-8");
    }

    private static async Task<byte[]> ReadAsync(HttpResponseMessage response, CancellationToken ct)
    {
        using var limit = CancellationTokenSource.CreateLinkedTokenSource(ct);
        limit.CancelAfter(Limit);
        await using var stream = await response.Content.ReadAsStreamAsync(limit.Token).ConfigureAwait(false);
        using var kept = new MemoryStream();
        var buffer = new byte[81920];
        while (await stream.ReadAsync(buffer, limit.Token).ConfigureAwait(false) is > 0 and var read)
        {
            // Some plugins try whether a video is there by asking for it.
            if (kept.Length + read > MaxBytes) throw new HttpRequestException("The answer is too large.");
            kept.Write(buffer, 0, read);
        }
        return kept.ToArray();
    }

    private static string Decode(byte[] content, MediaTypeHeaderValue? type)
    {
        var encoding = Encoding.UTF8;
        try { if (type?.CharSet?.Trim('"') is { Length: > 0 } name) encoding = Encoding.GetEncoding(name); }
        catch (ArgumentException) { }
        return encoding.GetString(content);
    }

    private static string Cut(string value) => value.Length > MaxHeader ? value[..MaxHeader] : value;

    /// <summary>The parts of an address as JSON, all empty if it is none.</summary>
    internal static string ParseAddress(string address)
    {
        var parts = new Dictionary<string, string> { ["protocol"] = "", ["host"] = "", ["hostname"] = "", ["port"] = "", ["pathname"] = "/", ["search"] = "", ["hash"] = "" };
        if (Uri.TryCreate(address, UriKind.Absolute, out var url) && url.Host.Length > 0)
        {
            (parts["protocol"], parts["host"], parts["hostname"], parts["port"]) = ($"{url.Scheme}:", url.Authority, url.Host, url.IsDefaultPort ? "" : $"{url.Port}");
            (parts["pathname"], parts["search"], parts["hash"]) = (url.AbsolutePath, url.Query, url.Fragment);
        }
        return JsonSerializer.Serialize(parts, PluginJson.Default.DictionaryStringString);
    }

    private static SocketsHttpHandler Handler(bool follow) => new()
    {
        AllowAutoRedirect = follow,
        MaxAutomaticRedirections = 10,
        AutomaticDecompression = DecompressionMethods.All,
        UseCookies = false,
        // A proxy would look up names itself, past the check below.
        UseProxy = false,
        PooledConnectionLifetime = TimeSpan.FromMinutes(5),
        ConnectCallback = ConnectAsync,
    };

    /// <summary>Checks the address actually connected to, because any name can point to the home network.</summary>
    private static async ValueTask<Stream> ConnectAsync(SocketsHttpConnectionContext context, CancellationToken ct)
    {
        var found = await Dns.GetHostAddressesAsync(context.DnsEndPoint.Host, ct).ConfigureAwait(false);
        var allowed = found.Where(IsPublic).ToArray();
        if (allowed.Length == 0) throw new HttpRequestException("The address is not on the internet.");
        var socket = new Socket(SocketType.Stream, ProtocolType.Tcp) { NoDelay = true };
        try
        {
            await socket.ConnectAsync(allowed, context.DnsEndPoint.Port, ct).ConfigureAwait(false);
            return new NetworkStream(socket, ownsSocket: true);
        }
        catch
        {
            socket.Dispose();
            throw;
        }
    }

    internal static bool IsPublic(IPAddress address)
    {
        if (address.IsIPv4MappedToIPv6) address = address.MapToIPv4();
        var b = address.GetAddressBytes();
        if (address.AddressFamily == AddressFamily.InterNetworkV6)
            // Only 2000::/3 is on the internet. The two forms that wrap an IPv4 address count as that address.
            return b switch
            {
                [0x20, 0x02, ..] => IsPublic(new IPAddress(b[2..6])),
                [0x00, 0x64, 0xff, 0x9b, 0, 0, 0, 0, 0, 0, 0, 0, ..] => IsPublic(new IPAddress(b[12..16])),
                _ => (b[0] & 0xe0) == 0x20,
            };
        return b switch
        {
            [0 or 10 or 127, ..] or [169, 254, ..] or [192, 168, ..] or [192, 0, 0, _] or [198, 18 or 19, ..] or [>= 224, ..] => false,
            [172, >= 16 and <= 31, ..] or [100, >= 64 and <= 127, ..] => false,
            _ => true,
        };
    }
}
