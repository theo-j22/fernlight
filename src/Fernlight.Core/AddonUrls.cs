namespace Fernlight.Core;

/// <summary>Builds the addresses of the public add-on HTTP protocol.</summary>
public static class AddonUrls
{
    private const string ManifestSuffix = "/manifest.json";

    /// <summary>Turns what a user pastes into a manifest address, or returns null if it cannot be one.</summary>
    public static string? NormalizeManifestUrl(string? input)
    {
        var text = input?.Trim() ?? "";
        if (text.Length == 0) return null;

        const string appScheme = "stremio://";
        if (text.StartsWith(appScheme, StringComparison.OrdinalIgnoreCase)) text = "https://" + text[appScheme.Length..];
        else if (!text.Contains("://")) text = "https://" + text;

        if (!Uri.TryCreate(text, UriKind.Absolute, out var uri) ||
            (uri.Scheme != Uri.UriSchemeHttp && uri.Scheme != Uri.UriSchemeHttps) ||
            uri.Host.Length == 0)
        {
            return null;
        }

        var path = uri.AbsolutePath.TrimEnd('/');
        if (path.EndsWith("/configure", StringComparison.Ordinal)) path = path[..^"/configure".Length];
        if (!path.EndsWith(ManifestSuffix, StringComparison.Ordinal)) path += ManifestSuffix;
        return uri.GetLeftPart(UriPartial.Authority) + path + uri.Query;
    }

    public static string Resource(
        string manifestUrl, string resource, string type, string id,
        params ReadOnlySpan<(string Name, string Value)> extra)
    {
        var split = manifestUrl.IndexOf('?');
        var query = split < 0 ? "" : manifestUrl[split..];
        var root = split < 0 ? manifestUrl : manifestUrl[..split];
        if (root.EndsWith(ManifestSuffix, StringComparison.Ordinal)) root = root[..^ManifestSuffix.Length];

        var url = $"{root}/{Uri.EscapeDataString(resource)}/{Uri.EscapeDataString(type)}/{Uri.EscapeDataString(id)}";
        var separator = '/';
        foreach (var (name, value) in extra)
        {
            url += $"{separator}{Uri.EscapeDataString(name)}={Uri.EscapeDataString(value)}";
            separator = '&';
        }
        return url + ".json" + query;
    }
}
