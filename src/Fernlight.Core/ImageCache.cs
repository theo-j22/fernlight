using System.Collections.Concurrent;
using System.Net;
using System.Security.Cryptography;
using System.Text;

namespace Fernlight.Core;

/// <summary>Downloads artwork and keeps it on disk, so that a picture is fetched once and not every time it is shown.</summary>
public sealed class ImageCache(string folder, HttpClient http, long maxBytes = 512L * 1024 * 1024)
{
    private const int MaxDownloads = 24;
    private const int MaxImageBytes = 16 * 1024 * 1024;
    private static readonly TimeSpan MaxAge = TimeSpan.FromDays(30);

    private readonly SemaphoreSlim _slots = new(MaxDownloads);
    private readonly ConcurrentDictionary<string, Lazy<Task<byte[]?>>> _downloads = new();

    /// <summary>A client for many small files from one host: HTTP/2 where the server has it, otherwise 16 connections.</summary>
    public static HttpClient CreateHttpClient()
    {
        var handler = new SocketsHttpHandler
        {
            MaxConnectionsPerServer = 16,
            EnableMultipleHttp2Connections = true,
            AutomaticDecompression = DecompressionMethods.All,
            ConnectTimeout = TimeSpan.FromSeconds(10),
            PooledConnectionLifetime = TimeSpan.FromMinutes(5),
        };
        var client = new HttpClient(handler)
        {
            DefaultRequestVersion = HttpVersion.Version20,
            DefaultVersionPolicy = HttpVersionPolicy.RequestVersionOrLower,
            Timeout = TimeSpan.FromSeconds(25),
            MaxResponseContentBufferSize = MaxImageBytes,
        };
        client.DefaultRequestHeaders.UserAgent.ParseAdd("Fernlight/0.6");
        return client;
    }

    /// <summary>The file's bytes, or null if it cannot be had.</summary>
    public async Task<byte[]?> GetAsync(string? url, CancellationToken ct = default)
    {
        for (; url is not null; url = YouTube.SmallerPicture(url))
            if (await FindAsync(url, ct).ConfigureAwait(false) is { } bytes) return bytes;
        return null;
    }

    private async Task<byte[]?> FindAsync(string url, CancellationToken ct)
    {
        // Add-ons choose these addresses, so only the web is allowed: a file path here could reach a network share.
        if (!Uri.TryCreate(url, UriKind.Absolute, out var uri) || (uri.Scheme != "http" && uri.Scheme != "https")) return null;

        var path = Path.Combine(folder, Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(uri.AbsoluteUri))));
        if (await Task.Run(() => Read(path), ct).ConfigureAwait(false) is { } saved) return saved;

        await _slots.WaitAsync(ct).ConfigureAwait(false);
        try
        {
            var download = _downloads.GetOrAdd(path, _ => new(() => DownloadAsync(uri, path)));
            try { return await download.Value.WaitAsync(ct).ConfigureAwait(false); }
            finally { _downloads.TryRemove(path, out _); }
        }
        finally { _slots.Release(); }
    }

    /// <summary>Deletes the pictures that were shown longest ago until the rest fit the limit.</summary>
    public void Trim()
    {
        try
        {
            if (!Directory.Exists(folder)) return;
            var files = new DirectoryInfo(folder).GetFiles().OrderByDescending(f => f.LastAccessTimeUtc).ToList();
            var total = 0L;
            foreach (var file in files)
                if ((total += file.Length) > maxBytes) file.Delete();
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException)
        {
            // The next start tries again.
        }
    }

    private static byte[]? Read(string path)
    {
        try
        {
            if (!File.Exists(path) || DateTime.UtcNow - File.GetLastWriteTimeUtc(path) > MaxAge) return null;
            var bytes = File.ReadAllBytes(path);
            File.SetLastAccessTimeUtc(path, DateTime.UtcNow);
            return bytes;
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException) { return null; }
    }

    private async Task<byte[]?> DownloadAsync(Uri uri, string path)
    {
        byte[] bytes;
        try
        {
            using var response = await http.GetAsync(uri).ConfigureAwait(false);
            // Some hosts answer a missing picture with a web page.
            if (!response.IsSuccessStatusCode || response.Content.Headers.ContentType?.MediaType is "text/html" or "application/json") return null;
            bytes = await response.Content.ReadAsByteArrayAsync().ConfigureAwait(false);
        }
        catch (Exception e) when (e is HttpRequestException or OperationCanceledException) { return null; }
        if (bytes.Length == 0) return null;

        try
        {
            Directory.CreateDirectory(folder);
            var temporary = $"{path}.{Guid.NewGuid():N}";
            await File.WriteAllBytesAsync(temporary, bytes).ConfigureAwait(false);
            File.Move(temporary, path, overwrite: true);
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException)
        {
            // A full disk only costs the saved copy.
        }
        return bytes;
    }
}
