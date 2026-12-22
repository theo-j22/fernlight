using System.Globalization;
using System.Net;
using System.Net.Http.Headers;
using System.Net.Sockets;
using System.Security.Cryptography;
using System.Text;

namespace Fernlight.Core;

/// <summary>
/// Hands one video to one device on the home network. Many TVs cannot open https addresses, send the headers a source
/// asks for, or read files on this PC. Only the chosen device, using an address nobody can guess, gets an answer.
/// </summary>
public sealed class MediaRelay : IDisposable
{
    private const int MaxRequestBytes = 16 * 1024;
    private readonly TcpListener _listener;
    private readonly CancellationTokenSource _closing = new();
    private readonly HttpClient? _http;
    private readonly Uri? _source;
    private readonly Func<Stream>? _open;
    private readonly IPAddress _device;
    private readonly IReadOnlyDictionary<string, string> _headers;
    private readonly string _path;

    public MediaRelay(IPAddress here, IPAddress device, Uri source, IReadOnlyDictionary<string, string> headers, string contentType, HttpClient http)
        : this(here, device, source.IsFile ? () => new FileStream(source.LocalPath, FileMode.Open, FileAccess.Read, FileShare.ReadWrite, 1 << 16, useAsync: true) : null, contentType) =>
        (_source, _headers, _http) = (source, headers, http);

    /// <summary>Opens the stream once for every request.</summary>
    public MediaRelay(IPAddress here, IPAddress device, Func<Stream>? open, string contentType)
    {
        (_device, _open, _headers, ContentType) = (device, open, new Dictionary<string, string>(), contentType);
        _path = $"/{Convert.ToHexString(RandomNumberGenerator.GetBytes(16))}/video";
        _listener = new TcpListener(here, 0);
        _listener.Start();
        Url = $"http://{here}:{((IPEndPoint)_listener.LocalEndpoint).Port}{_path}";
        _ = AcceptAsync();
    }

    public string Url { get; }
    public string ContentType { get; }

    public void Dispose()
    {
        _closing.Cancel();
        _listener.Stop();
    }

    private async Task AcceptAsync()
    {
        while (!_closing.IsCancellationRequested)
        {
            TcpClient client;
            try { client = await _listener.AcceptTcpClientAsync(_closing.Token).ConfigureAwait(false); }
            catch (Exception e) when (e is OperationCanceledException or SocketException or ObjectDisposedException) { return; }
            _ = ServeAsync(client);
        }
    }

    private async Task ServeAsync(TcpClient client)
    {
        using var _ = client;
        try
        {
            if (client.Client.RemoteEndPoint is not IPEndPoint { Address: var from } || !from.Equals(_device)) return;
            await using var stream = client.GetStream();
            if (await ReadRequestAsync(stream).ConfigureAwait(false) is not [var first, .. var fields]) return;

            var parts = first.Split(' ');
            if (parts.Length < 2 || parts[0] is not ("GET" or "HEAD") || parts[1] != _path)
            {
                await WriteAsync(stream, "404 Not Found", 0).ConfigureAwait(false);
                return;
            }
            var range = fields.FirstOrDefault(f => f.StartsWith("Range:", StringComparison.OrdinalIgnoreCase))?[6..].Trim();
            if (_open is not null) await SendFileAsync(_open, stream, parts[0] == "HEAD", range).ConfigureAwait(false);
            else await SendWebAsync(stream, parts[0] == "HEAD", range).ConfigureAwait(false);
        }
        catch (Exception e) when (e is IOException or SocketException or HttpRequestException or OperationCanceledException or UnauthorizedAccessException)
        {
            // The device closed the connection, which it does on every seek, or the source did.
        }
    }

    private async Task<string[]?> ReadRequestAsync(NetworkStream stream)
    {
        var buffer = new byte[MaxRequestBytes];
        using var limit = CancellationTokenSource.CreateLinkedTokenSource(_closing.Token);
        limit.CancelAfter(TimeSpan.FromSeconds(10));
        for (var length = 0; length < buffer.Length;)
        {
            var read = await stream.ReadAsync(buffer.AsMemory(length), limit.Token).ConfigureAwait(false);
            if (read == 0) return null;
            length += read;
            var text = Encoding.ASCII.GetString(buffer, 0, length);
            var end = text.IndexOf("\r\n\r\n", StringComparison.Ordinal);
            if (end >= 0) return text[..end].Split("\r\n");
        }
        return null;
    }

    private async Task SendWebAsync(NetworkStream stream, bool head, string? range)
    {
        // Some sources refuse HEAD, so the headers always come from a GET.
        using var request = new HttpRequestMessage(HttpMethod.Get, _source);
        foreach (var (name, value) in _headers) request.Headers.TryAddWithoutValidation(name, value);
        if (range is not null) request.Headers.TryAddWithoutValidation("Range", range);
        using var response = await _http!.SendAsync(request, HttpCompletionOption.ResponseHeadersRead, _closing.Token).ConfigureAwait(false);

        var content = response.Content.Headers;
        await WriteAsync(stream, $"{(int)response.StatusCode} {response.StatusCode}", content.ContentLength, content.ContentRange?.ToString()).ConfigureAwait(false);
        if (!head) await response.Content.CopyToAsync(stream, _closing.Token).ConfigureAwait(false);
    }

    private async Task SendFileAsync(Func<Stream> open, NetworkStream stream, bool head, string? range)
    {
        await using var file = open();
        long from = 0, to = file.Length - 1;
        if (RangeHeaderValue.TryParse(range, out var asked) && asked.Ranges.Count == 1)
        {
            var only = asked.Ranges.First();
            from = only.From ?? Math.Max(0, file.Length - only.To!.Value);
            if (only.From is not null && only.To is { } last) to = Math.Min(to, last);
            if (from > to)
            {
                await WriteAsync(stream, "416 Range Not Satisfiable", 0, $"bytes */{file.Length}").ConfigureAwait(false);
                return;
            }
            await WriteAsync(stream, "206 Partial Content", to - from + 1, $"bytes {from}-{to}/{file.Length}").ConfigureAwait(false);
        }
        else await WriteAsync(stream, "200 OK", file.Length).ConfigureAwait(false);
        if (head) return;

        file.Position = from;
        var buffer = new byte[1 << 16];
        for (var left = to - from + 1; left > 0;)
        {
            var read = await file.ReadAsync(buffer.AsMemory(0, (int)Math.Min(buffer.Length, left)), _closing.Token).ConfigureAwait(false);
            if (read == 0) return;
            await stream.WriteAsync(buffer.AsMemory(0, read), _closing.Token).ConfigureAwait(false);
            left -= read;
        }
    }

    private async Task WriteAsync(NetworkStream stream, string status, long? length, string? contentRange = null)
    {
        var text = new StringBuilder($"HTTP/1.1 {status}\r\nContent-Type: {ContentType}\r\nAccept-Ranges: bytes\r\nConnection: close\r\n");
        if (length is { } known) text.Append(CultureInfo.InvariantCulture, $"Content-Length: {known}\r\n");
        if (contentRange is not null) text.Append($"Content-Range: {contentRange}\r\n");
        text.Append("transferMode.dlna.org: Streaming\r\n");
        text.Append($"contentFeatures.dlna.org: {DlnaDevice.Features}\r\n\r\n");
        await stream.WriteAsync(Encoding.ASCII.GetBytes(text.ToString()), _closing.Token).ConfigureAwait(false);
    }
}
