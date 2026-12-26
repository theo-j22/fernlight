using System.Globalization;
using System.Text.Json;
using System.Text.RegularExpressions;

namespace Fernlight.Core;

/// <summary>
/// Reads add-on responses. Add-ons are written by many people, so an entry that is missing something
/// essential is skipped and a field of the wrong type is treated as absent.
/// </summary>
public static partial class AddonParser
{
    public static AddonManifest Manifest(string json)
    {
        using var document = JsonDocument.Parse(json);
        var root = document.RootElement;
        var types = Strings(root, "types");
        var prefixes = Strings(root, "idPrefixes");

        return new AddonManifest
        {
            Id = Required(root, "id"),
            Name = Required(root, "name"),
            Version = Text(root, "version") ?? "0.0.0",
            Description = Text(root, "description") ?? "",
            ConfigurationRequired = Object(root, "behaviorHints") is { } hints && Flag(hints, "configurationRequired"),
            Resources = [.. Array(root, "resources").Select(r => Resource(r, types, prefixes)).OfType<AddonResource>()],
            Catalogs = [.. Array(root, "catalogs").Select(Catalog).OfType<AddonCatalog>()],
        };
    }

    public static IReadOnlyList<MediaItem> CatalogItems(string json, out int rawCount)
    {
        using var document = JsonDocument.Parse(json);
        var metas = Array(document.RootElement, "metas").ToList();
        rawCount = metas.Count;
        return [.. metas.Select(m => Item(m)).OfType<MediaItem>().DistinctBy(m => m.Key)];
    }

    public static MediaDetails? Details(string json, string addonName)
    {
        using var document = JsonDocument.Parse(json);
        if (Object(document.RootElement, "meta") is not { } meta || Item(meta) is not { } item) return null;

        return new MediaDetails
        {
            Item = item,
            Runtime = Text(meta, "runtime"),
            Logo = Text(meta, "logo"),
            TmdbId = (meta.TryGetProperty("moviedb_id", out var tmdb) ? Scalar(tmdb) : null) is { } number && number.All(char.IsAsciiDigit) ? number : null,
            DefaultVideoId = Object(meta, "behaviorHints") is { } hints ? Text(hints, "defaultVideoId") : null,
            Trailers = [.. Array(meta, "trailerStreams").Select(t => Text(t, "ytId")).Concat(Array(meta, "trailers").Select(t => Text(t, "source") ?? Text(t, "ytId")))
                .Where(Trailer.IsYouTubeId).Distinct().Select((id, index) => new Trailer(index == 0 ? "Trailer" : $"Trailer {index + 1}", id!))],
            Genres = Names(meta, "genres", "genre"),
            Directors = Names(meta, "director", "directors"),
            Cast = Names(meta, "cast"),
            Episodes =
            [
                .. Array(meta, "videos").Select(v => Video(v, addonName)).OfType<Episode>()
                    .DistinctBy(v => v.Id)
                    .OrderBy(v => v.Season ?? 1).ThenBy(v => v.Number ?? int.MaxValue).ThenBy(v => v.Released),
            ],
        };
    }

    public static IReadOnlyList<StreamSource> Streams(string json, string addonName)
    {
        using var document = JsonDocument.Parse(json);
        return StreamList(document.RootElement, addonName);
    }

    public static IReadOnlyList<SubtitleTrack> Subtitles(string json)
    {
        using var document = JsonDocument.Parse(json);
        return SubtitleList(document.RootElement);
    }

    private static AddonResource? Resource(JsonElement e, IReadOnlyList<string> types, IReadOnlyList<string> prefixes)
    {
        if (e.ValueKind == JsonValueKind.String) return new AddonResource(e.GetString()!, types, prefixes);
        if (Text(e, "name") is not { } name) return null;
        var ownTypes = Strings(e, "types");
        var ownPrefixes = Strings(e, "idPrefixes");
        return new AddonResource(name, ownTypes.Count > 0 ? ownTypes : types, ownPrefixes.Count > 0 ? ownPrefixes : prefixes);
    }

    private static AddonCatalog? Catalog(JsonElement e)
    {
        if (Text(e, "type") is not { } type || Text(e, "id") is not { } id) return null;
        var extra = Array(e, "extra")
            .Where(x => Text(x, "name") is not null)
            .Select(x => new CatalogExtra(Text(x, "name")!, Flag(x, "isRequired"), Strings(x, "options")) { Default = Text(x, "default") })
            .ToList();

        // Older manifests list the same information as plain names.
        if (extra.Count == 0)
        {
            var required = Strings(e, "extraRequired");
            extra = [.. Strings(e, "extraSupported").Union(required).Select(n => new CatalogExtra(n, required.Contains(n), []))];
        }
        return new AddonCatalog(type, id, Text(e, "name") ?? id, extra)
        {
            ShowInHome = e.TryGetProperty("showInHome", out var shown) ? shown.ValueKind switch { JsonValueKind.True => true, JsonValueKind.False => false, _ => null } : null,
        };
    }

    private static MediaItem? Item(JsonElement e)
    {
        if (Text(e, "id") is not { } id || Text(e, "type") is not { } type || Text(e, "name") is not { } name) return null;
        return new MediaItem
        {
            Id = id,
            Type = type,
            Name = name,
            Poster = Text(e, "poster"),
            Background = Text(e, "background") ?? Text(e, "banner"),
            Description = Text(e, "description"),
            ReleaseInfo = Text(e, "releaseInfo") ?? Text(e, "year"),
            Rating = Text(e, "imdbRating"),
            Shape = Text(e, "posterShape")?.ToLowerInvariant() switch
            {
                "square" => ArtworkShape.Square,
                "landscape" => ArtworkShape.Landscape,
                _ => ArtworkShape.Poster,
            },
        };
    }

    private static Episode? Video(JsonElement e, string addonName)
    {
        if (Text(e, "id") is not { } id) return null;
        var number = Integer(e, "episode") ?? Integer(e, "number");
        var title = Text(e, "title") ?? Text(e, "name") ?? (number is { } n ? $"Episode {n}" : null);
        if (title is null) return null;
        return new Episode
        {
            Id = id,
            Title = title,
            Season = Integer(e, "season"),
            Number = number,
            Thumbnail = Text(e, "thumbnail"),
            Overview = Text(e, "overview") ?? Text(e, "description"),
            Released = DateTimeOffset.TryParse(
                Text(e, "released"), CultureInfo.InvariantCulture, DateTimeStyles.AssumeUniversal, out var date) ? date : null,
            Streams = StreamList(e, addonName),
        };
    }

    private static IReadOnlyList<StreamSource> StreamList(JsonElement parent, string addonName) =>
        [.. Array(parent, "streams").Select(s => Stream(s, addonName)).OfType<StreamSource>()];

    private static StreamSource? Stream(JsonElement e, string addonName)
    {
        if (e.ValueKind != JsonValueKind.Object) return null;
        var url = Text(e, "url");
        var external = Text(e, "externalUrl");
        var hints = Object(e, "behaviorHints");

        SourceKind kind;
        string? target = null;
        TorrentLink? torrent = null;
        if (IsWeb(url)) (kind, target) = (SourceKind.Direct, url);
        else if (IsTorrent(url) || IsTorrent(external) || Text(e, "infoHash") is not null)
        {
            kind = SourceKind.Torrent;
            torrent = TorrentLink.FromStream(Text(e, "infoHash"), Array(e, "sources").Select(Scalar).OfType<string>(), Integer(e, "fileIdx"))
                ?? TorrentLink.FromMagnet(url) ?? TorrentLink.FromMagnet(external);
        }
        else if (Text(e, "nzbUrl") is not null) kind = SourceKind.Usenet;
        else if (IsWeb(external)) (kind, target) = (SourceKind.External, external);
        else if (Text(e, "ytId") is not null) kind = SourceKind.YouTube;
        else if (url is not null || external is not null || Object(e, "clientResolve") is not null) kind = SourceKind.Unsupported;
        else return null;

        return new StreamSource
        {
            Kind = kind,
            AddonName = addonName,
            Url = target,
            Torrent = torrent,
            Name = Text(e, "name"),
            Description = Text(e, "description") ?? Text(e, "title"),
            FileName = hints is { } h ? Text(h, "filename") : null,
            Group = hints is { } g ? Text(g, "bingeGroup") : null,
            SizeBytes = hints is { } s && Text(s, "videoSize") is { } size && long.TryParse(size, out var bytes) && bytes > 0 ? bytes : null,
            RequestHeaders = RequestHeaders(hints),
            Subtitles = SubtitleList(e),
        };
    }

    /// <summary>What a plugin answered: a list of sources that names things a little differently from an add-on.</summary>
    public static IReadOnlyList<StreamSource> PluginSources(string json, string pluginName)
    {
        using var document = JsonDocument.Parse(json);
        if (document.RootElement.ValueKind != JsonValueKind.Array) return [];
        return [.. document.RootElement.EnumerateArray().Select(s => PluginSource(s, pluginName)).OfType<StreamSource>()];
    }

    private static StreamSource? PluginSource(JsonElement e, string pluginName)
    {
        if (e.ValueKind != JsonValueKind.Object) return null;
        var url = Shown(e, "url") ?? (Object(e, "url") is { } inner ? Shown(inner, "url") : null);
        var torrent = TorrentLink.FromStream(Shown(e, "infoHash"), [], Integer(e, "fileIdx")) ?? TorrentLink.FromMagnet(url);
        var direct = torrent is null && IsWeb(url);
        if (torrent is null && !direct) return null;
        // Encrypted video needs a key exchange that the players do not have.
        var locked = Object(e, "behaviorHints") is { } hints && hints.TryGetProperty("clearKeys", out var keys) && keys.ValueKind is JsonValueKind.Object or JsonValueKind.Array or JsonValueKind.String;
        var (name, title, size) = (Shown(e, "name"), Shown(e, "title"), Shown(e, "size"));
        var facts = string.Join(" · ", new[] { title == name ? null : title, Shown(e, "quality"), size, Shown(e, "language") }.Where(t => t is not null).Distinct());
        return new StreamSource
        {
            Kind = locked ? SourceKind.Unsupported : direct ? SourceKind.Direct : SourceKind.Torrent,
            AddonName = pluginName,
            Url = direct ? url : null,
            Torrent = torrent,
            Name = name ?? title ?? pluginName,
            Description = facts.Length > 0 ? facts : null,
            SizeBytes = SizeOf(size),
            RequestHeaders = Headers(Object(e, "headers")),
            Subtitles = SubtitleList(e),
        };
    }

    /// <summary>Text to show. Careless plugins turn objects into text, which nobody can read.</summary>
    private static string? Shown(JsonElement e, string name) =>
        e.TryGetProperty(name, out var value) && Scalar(value)?.Trim() is { Length: > 0 } text && !text.Contains("[object") ? text : null;

    private static long? SizeOf(string? text)
    {
        if (text is null || SizeText().Match(text) is not { Success: true } match) return null;
        if (!double.TryParse(match.Groups[1].Value.Replace(',', '.'), CultureInfo.InvariantCulture, out var number)) return null;
        return (long)(number * (char.ToUpperInvariant(match.Groups[2].Value[0]) switch { 'T' => 1L << 40, 'G' => 1L << 30, 'M' => 1L << 20, _ => 1L << 10 }));
    }

    [GeneratedRegex(@"(\d{1,5}(?:[.,]\d{1,3})?)\s*([KMGT])i?B", RegexOptions.IgnoreCase | RegexOptions.CultureInvariant)]
    private static partial Regex SizeText();

    private static Dictionary<string, string> RequestHeaders(JsonElement? hints) =>
        Headers(hints is { } h && Object(h, "proxyHeaders") is { } proxy ? Object(proxy, "request") : null);

    private static Dictionary<string, string> Headers(JsonElement? headers)
    {
        var result = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
        if (headers is not { } some) return result;
        foreach (var header in some.EnumerateObject())
        {
            // A line break in a value could smuggle in another header.
            if (Scalar(header.Value) is { } value && !value.Contains('\n') && !value.Contains('\r')) result[header.Name] = value;
        }
        return result;
    }

    private static IReadOnlyList<SubtitleTrack> SubtitleList(JsonElement parent) =>
    [
        .. Array(parent, "subtitles")
            .Where(s => IsWeb(Text(s, "url")))
            .Select(s => new SubtitleTrack(
                Text(s, "url")!, Text(s, "lang") ?? Text(s, "language") ?? "und", Text(s, "label") ?? Text(s, "name"))),
    ];

    private static bool IsWeb(string? url) =>
        Uri.TryCreate(url, UriKind.Absolute, out var uri) && (uri.Scheme == Uri.UriSchemeHttp || uri.Scheme == Uri.UriSchemeHttps);

    private static bool IsTorrent(string? url) => url is not null &&
        (url.StartsWith("magnet:", StringComparison.OrdinalIgnoreCase) || url.StartsWith("torrent:", StringComparison.OrdinalIgnoreCase));

    private static string Required(JsonElement e, string name) =>
        Text(e, name) ?? throw new FormatException($"The add-on manifest has no \"{name}\".");

    private static string? Text(JsonElement e, string name) =>
        e.ValueKind == JsonValueKind.Object && e.TryGetProperty(name, out var value) ? Scalar(value) : null;

    private static string? Scalar(JsonElement value)
    {
        var text = value.ValueKind switch
        {
            JsonValueKind.String => value.GetString()?.Trim(),
            JsonValueKind.Number => value.GetRawText(),
            _ => null,
        };
        return string.IsNullOrEmpty(text) ? null : text;
    }

    private static int? Integer(JsonElement e, string name) =>
        int.TryParse(Text(e, name), NumberStyles.Integer, CultureInfo.InvariantCulture, out var value) ? value : null;

    private static bool Flag(JsonElement e, string name) =>
        e.ValueKind == JsonValueKind.Object && e.TryGetProperty(name, out var value) && value.ValueKind == JsonValueKind.True;

    private static JsonElement? Object(JsonElement e, string name) =>
        e.ValueKind == JsonValueKind.Object && e.TryGetProperty(name, out var value) && value.ValueKind == JsonValueKind.Object ? value : null;

    private static IEnumerable<JsonElement> Array(JsonElement e, string name) =>
        e.ValueKind == JsonValueKind.Object && e.TryGetProperty(name, out var value) && value.ValueKind == JsonValueKind.Array
            ? value.EnumerateArray() : [];

    private static IReadOnlyList<string> Strings(JsonElement e, string name) =>
        [.. Array(e, name).Select(Scalar).OfType<string>()];

    /// <summary>People and genres arrive as a list of names, a list of objects, or one comma-separated string.</summary>
    private static IReadOnlyList<string> Names(JsonElement e, params string[] fields)
    {
        foreach (var field in fields)
        {
            var list = Array(e, field).Select(x => Scalar(x) ?? Text(x, "name")).OfType<string>().Distinct().ToList();
            if (list.Count > 0) return list;
            if (Text(e, field) is { } text) return text.Split(',', StringSplitOptions.TrimEntries | StringSplitOptions.RemoveEmptyEntries);
        }
        return [];
    }
}
