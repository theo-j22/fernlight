using System.Text.Json;

namespace Fernlight.Core;

public sealed record CatalogResult(IReadOnlyList<MediaItem> Items, int? NextSkip);

public sealed class AddonException(string message, Exception? inner = null) : Exception(message, inner);

public sealed class AddonClient(HttpClient http)
{
    private const long MaxResponseBytes = 24 * 1024 * 1024;

    public static HttpClient CreateHttpClient()
    {
        var client = new HttpClient { Timeout = TimeSpan.FromSeconds(25), MaxResponseContentBufferSize = MaxResponseBytes };
        client.DefaultRequestHeaders.UserAgent.ParseAdd("Fernlight/0.6");
        return client;
    }

    public async Task<AddonManifest> GetManifestAsync(string manifestUrl, CancellationToken ct = default) =>
        await FetchAsync(manifestUrl, AddonParser.Manifest, ct);

    public async Task<CatalogResult> GetCatalogAsync(CatalogRef source, int skip = 0, string? search = null, string? genre = null, CancellationToken ct = default)
    {
        var (addon, catalog) = source;
        List<(string, string)> extra = [];
        if (search is not null) extra.Add(("search", search));
        if (search is null) genre ??= catalog.DefaultGenre;
        if (genre is not null) extra.Add(("genre", genre));
        if (skip > 0) extra.Add(("skip", skip.ToString()));

        var url = AddonUrls.Resource(addon.ManifestUrl, "catalog", catalog.Type, catalog.Id, [.. extra]);
        return await FetchAsync(url, json =>
        {
            var items = AddonParser.CatalogItems(json, out var rawCount);
            // Count what the add-on sent, not what survived parsing, or the next page would overlap.
            return new CatalogResult(items, catalog.SupportsPaging && rawCount > 0 ? skip + rawCount : null);
        }, ct);
    }

    public async Task<MediaDetails?> GetDetailsAsync(InstalledAddon addon, string type, string id, CancellationToken ct = default) =>
        await FetchAsync(AddonUrls.Resource(addon.ManifestUrl, "meta", type, id), json => AddonParser.Details(json, addon.DisplayName), ct);

    public async Task<IReadOnlyList<StreamSource>> GetStreamsAsync(InstalledAddon addon, string type, string videoId, CancellationToken ct = default) =>
        await FetchAsync(AddonUrls.Resource(addon.ManifestUrl, "stream", type, videoId), json => AddonParser.Streams(json, addon.DisplayName), ct);

    public async Task<IReadOnlyList<SubtitleTrack>> GetSubtitlesAsync(InstalledAddon addon, string type, string videoId, CancellationToken ct = default) =>
        await FetchAsync(AddonUrls.Resource(addon.ManifestUrl, "subtitles", type, videoId), AddonParser.Subtitles, ct);

    private async Task<T> FetchAsync<T>(string url, Func<string, T> parse, CancellationToken ct)
    {
        try
        {
            using var response = await http.GetAsync(url, ct).ConfigureAwait(false);
            if (!response.IsSuccessStatusCode) throw new AddonException($"The add-on answered with error {(int)response.StatusCode}.");
            return parse(await response.Content.ReadAsStringAsync(ct).ConfigureAwait(false));
        }
        catch (OperationCanceledException) when (ct.IsCancellationRequested) { throw; }
        catch (OperationCanceledException e) { throw new AddonException("The add-on took too long to answer.", e); }
        catch (HttpRequestException e) { throw new AddonException("The add-on could not be reached.", e); }
        catch (JsonException e) { throw new AddonException("The add-on sent something that is not valid JSON.", e); }
        catch (FormatException e) { throw new AddonException(e.Message, e); }
        catch (InvalidOperationException e) { throw new AddonException("The add-on sent a response in an unexpected shape.", e); }
    }
}
