using System.Net;
using System.Text.Json;

namespace Fernlight.Core;

/// <summary>A newer version of this app and the page that offers it.</summary>
public sealed record NewVersion(string Version, Uri Page);

/// <summary>Looks at the app's own releases on GitHub. Nothing about the user is sent.</summary>
public static class Updates
{
    public static readonly TimeSpan Interval = TimeSpan.FromDays(1);
    private const string Latest = "https://api.github.com/repos/theo-j22/fernlight/releases/latest";

    /// <summary>Null if this is the newest one, or if nothing has been released.</summary>
    /// <exception cref="ServiceException"/>
    public static async Task<NewVersion?> FindAsync(HttpClient http, string current, CancellationToken ct)
    {
        var (status, body) = await ServiceHttp.SendAsync(http, "GitHub", new HttpRequestMessage(HttpMethod.Get, Latest), ct).ConfigureAwait(false);
        if (status == HttpStatusCode.NotFound) return null;
        ServiceHttp.Check("GitHub", status);
        return Read(body, current);
    }

    internal static NewVersion? Read(JsonElement release, string current)
    {
        if (Parse(release.Text("tag_name")) is not { } newest || Parse(current) is not { } own || newest <= own) return null;
        // Only GitHub's own page is opened, whatever the answer says.
        return Uri.TryCreate(release.Text("html_url"), UriKind.Absolute, out var page) && page is { Scheme: "https", Host: "github.com" }
            ? new NewVersion(newest.ToString(3), page) : null;
    }

    /// <summary>Reads "v0.6.0" and "0.6.0+build".</summary>
    public static Version? Parse(string? text) =>
        Version.TryParse(text?.TrimStart('v', 'V').Split('-', '+')[0], out var version) ? new Version(version.Major, version.Minor, Math.Max(0, version.Build)) : null;
}
