using System.Globalization;
using System.Net;
using System.Net.Http.Headers;
using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;

namespace Fernlight.Core;

/// <summary>A service that is connected by pasting a key.</summary>
/// <param name="Page">Where its user finds the key.</param>
public sealed record KeyService(string Id, string Name, string Use, string Page)
{
    public static IReadOnlyList<KeyService> All { get; } =
    [
        new("debrid:torbox", "TorBox", "torrents as links", "https://torbox.app/settings"),
        new("debrid:premiumize", "Premiumize", "torrents as links", "https://www.premiumize.me/account"),
        new("debrid:realdebrid", "Real-Debrid", "torrents as links", "https://real-debrid.com/apitoken"),
        new("tmdb", "TMDB", "cast, age ratings, similar titles", "https://www.themoviedb.org/settings/api"),
        new("mdblist", "MDBList", "ratings from several sites", "https://mdblist.com/preferences/"),
    ];
}

public sealed record PlexCode(string Id, string Code, string Client, string Url, TimeSpan Lifetime);

/// <summary>Connects services from this app. Passwords are only used to sign in and are not kept.</summary>
public sealed class ServiceSignIn(HttpClient http, TimeProvider? time = null)
{
    private static readonly TimeSpan PlexInterval = TimeSpan.FromSeconds(2), Reach = TimeSpan.FromSeconds(8);
    private readonly TimeProvider _time = time ?? TimeProvider.System;

    /// <summary>Asks the service whether it accepts the key.</summary>
    /// <exception cref="ServiceException"/>
    public async Task CheckKeyAsync(KeyService service, string key, CancellationToken ct)
    {
        if (key.Length == 0 || key.Any(c => c <= ' ' || c > '~')) throw new ServiceException("Paste the key first. It has no spaces.");
        if (service.Id == "tmdb" && key.StartsWith("eyJ", StringComparison.Ordinal)) throw new ServiceException("That is the Read Access Token. Copy the shorter API Key instead.");
        var escaped = Uri.EscapeDataString(key);
        var request = new HttpRequestMessage(HttpMethod.Get, service.Id switch
        {
            "debrid:torbox" => "https://api.torbox.app/v1/api/user/me",
            "debrid:premiumize" => "https://www.premiumize.me/api/account/info",
            "debrid:realdebrid" => "https://api.real-debrid.com/rest/1.0/user",
            "tmdb" => $"https://api.themoviedb.org/3/configuration?api_key={escaped}",
            "mdblist" => $"https://api.mdblist.com/imdb/movie/tt0111161/?apikey={escaped}",
            _ => throw new ArgumentException(service.Id),
        });
        if (service.Id.StartsWith("debrid:", StringComparison.Ordinal)) request.Headers.Authorization = new AuthenticationHeaderValue("Bearer", key);
        var (status, body) = await ServiceHttp.SendAsync(http, service.Name, request, ct).ConfigureAwait(false);
        // Premiumize reports a wrong key inside an ordinary answer.
        if (status is HttpStatusCode.Unauthorized or HttpStatusCode.Forbidden || body.Text("status") == "error") throw new ServiceException($"{service.Name} did not accept this key.");
        ServiceHttp.Check(service.Name, status);
    }

    // Jellyfin and Emby

    /// <exception cref="ServiceException"/>
    public async Task<MediaServer> SignInAsync(bool emby, string address, string user, string password, CancellationToken ct)
    {
        var product = emby ? "Emby" : "Jellyfin";
        var text = address.Trim().TrimEnd('/');
        if (!text.Contains("://")) text = "http://" + text;
        if (!Uri.TryCreate(text, UriKind.Absolute, out var uri) || uri.Scheme is not ("http" or "https")) throw new ServiceException($"Enter the address of your {product} server, such as http://192.168.1.20:8096.");
        if (!AccountServer.IsAcceptable(uri)) throw new ServiceException("Outside your own network the address has to start with https://, or your password could be read on the way.");
        var found = uri.GetLeftPart(UriPartial.Path).TrimEnd('/');
        // Emby's addresses are sometimes copied with this part, which the app adds itself.
        if (emby && found.EndsWith("/emby", StringComparison.OrdinalIgnoreCase)) found = found[..^5];
        const string InfoPath = "/System/Info/Public";
        var prefix = emby ? "/emby" : "";
        var ask = new HttpRequestMessage(HttpMethod.Get, found + prefix + InfoPath);
        var info = await ServiceHttp.ReadAsync(http, product, ask, ct).ConfigureAwait(false);
        // The address may lead to another one, such as from http to https. The password goes straight to the last one.
        var end = ask.RequestUri!.GetLeftPart(UriPartial.Path);
        if (!end.EndsWith(prefix + InfoPath, StringComparison.OrdinalIgnoreCase) || !AccountServer.IsAcceptable(ask.RequestUri)) throw new ServiceException($"This address leads somewhere else. Enter the address that your {product} server uses itself.");
        found = end[..^(prefix + InfoPath).Length];
        var root = found + prefix;

        if (info.Text("Id") is not { } serverId) throw new ServiceException($"No {product} server answers at this address.");
        var id = $"{product.ToLowerInvariant()}-{serverId}";
        var request = new HttpRequestMessage(HttpMethod.Post, $"{root}/Users/AuthenticateByName")
        {
            Content = new StringContent(new JsonObject { ["Username"] = user.Trim(), ["Pw"] = password }.ToJsonString(), Encoding.UTF8, "application/json"),
        };
        request.Headers.TryAddWithoutValidation(emby ? "X-Emby-Authorization" : "Authorization", MediaBrowserServer.Who(id, null));
        var (status, signed) = await ServiceHttp.SendAsync(http, product, request, ct).ConfigureAwait(false);
        if (status is HttpStatusCode.Unauthorized or HttpStatusCode.Forbidden) throw new ServiceException("The server did not accept this user name and password.");
        ServiceHttp.Check(product, status);
        if (signed.Text("AccessToken") is not { } token || signed.At("User").Text("Id") is not { } userId) throw new ServiceException("The server's answer could not be read.");
        return await WithLibrariesAsync(new MediaServer
        {
            Id = id, Kind = product.ToLowerInvariant(), Name = info.Text("ServerName") ?? uri.Host, Address = found, UserId = userId, Token = token,
        }, ct).ConfigureAwait(false);
    }

    private async Task<MediaServer> WithLibrariesAsync(MediaServer server, CancellationToken ct)
    {
        var libraries = await ServerClient.For(server, http)!.GetLibrariesAsync(ct).ConfigureAwait(false);
        if (libraries.Count == 0) throw new ServiceException($"{server.Name} shows this user no films or series.");
        return server with { Libraries = libraries };
    }

    // Plex

    /// <summary>Starts a sign-in that the user approves on Plex's own page.</summary>
    /// <exception cref="ServiceException"/>
    public async Task<PlexCode> StartPlexAsync(CancellationToken ct)
    {
        var client = $"fernlight-{Guid.NewGuid():N}";
        var body = await ServiceHttp.ReadAsync(http, "Plex", Plex(HttpMethod.Post, "https://plex.tv/api/v2/pins?strong=true", client, null), ct).ConfigureAwait(false);
        if (body.Text("id") is not { } id || body.Text("code") is not { } code) throw new ServiceException("Plex did not return a code.");
        var url = $"https://app.plex.tv/auth#?clientID={client}&code={Uri.EscapeDataString(code)}&context%5Bdevice%5D%5Bproduct%5D=Fernlight";
        return new PlexCode(id, code, client, url, TimeSpan.FromSeconds(Math.Clamp(body.Number("expiresIn") ?? 900, 60, 1800)));
    }

    /// <summary>Waits for the approval and returns the servers that answer.</summary>
    /// <exception cref="ServiceException"/>
    public async Task<IReadOnlyList<MediaServer>> FinishPlexAsync(PlexCode code, CancellationToken ct)
    {
        string? token = null;
        for (var end = _time.GetUtcNow() + code.Lifetime; token is null;)
        {
            if (_time.GetUtcNow() >= end) throw new ServiceException("The sign-in at Plex took too long. Try again.");
            await Task.Delay(PlexInterval, _time, ct).ConfigureAwait(false);
            try
            {
                // A fresh code can be unknown for a moment, so only an answer with a token counts.
                var (_, body) = await ServiceHttp.SendAsync(http, "Plex", Plex(HttpMethod.Get, $"https://plex.tv/api/v2/pins/{Uri.EscapeDataString(code.Id)}", code.Client, null), ct).ConfigureAwait(false);
                token = body.Text("authToken");
            }
            catch (ServiceException e) when (e.IsTemporary) { }
        }

        var user = (await ServiceHttp.ReadAsync(http, "Plex", Plex(HttpMethod.Get, "https://plex.tv/api/v2/user", code.Client, token), ct).ConfigureAwait(false)).Text("id") ?? "";
        var resources = await ServiceHttp.ReadAsync(http, "Plex", Plex(HttpMethod.Get, "https://clients.plex.tv/api/v2/resources?includeHttps=1&includeRelay=1&includeIPv6=1", code.Client, token), ct).ConfigureAwait(false);
        var known = (resources.ValueKind == JsonValueKind.Array ? resources.EnumerateArray() : []).Where(r => r.Text("provides")?.Split(',').Contains("server") == true).ToList();
        if (known.Count == 0) throw new ServiceException("This Plex account has no server.");
        var servers = (await Task.WhenAll(known.Select(r => ConnectAsync(r, user, token, ct))).ConfigureAwait(false)).OfType<MediaServer>().ToList();
        return servers.Count > 0 ? servers : throw new ServiceException("None of your Plex servers with films or series could be reached. Check that the server is on.");
    }

    private async Task<MediaServer?> ConnectAsync(JsonElement resource, string user, string accountToken, CancellationToken ct)
    {
        if (resource.Text("clientIdentifier") is not { } machine || (resource.Text("accessToken") ?? (resource.Is("owned") ? accountToken : null)) is not { } token) return null;
        var answers = await Task.WhenAll(resource.List("connections").SelectMany(Addresses).DistinctBy(a => a.Url).Select(async address =>
        {
            using var limit = CancellationTokenSource.CreateLinkedTokenSource(ct);
            limit.CancelAfter(Reach);
            try
            {
                // Without the token, because the address has not proven yet whose it is.
                var body = await ServiceHttp.ReadAsync(http, "Plex", new HttpRequestMessage(HttpMethod.Get, $"{address.Url}/identity"), limit.Token).ConfigureAwait(false);
                return body.At("MediaContainer").Text("machineIdentifier") == machine ? address : default;
            }
            catch (Exception e) when (e is ServiceException or OperationCanceledException && !ct.IsCancellationRequested) { return default; }
        })).ConfigureAwait(false);
        // An address on the internet also works at home, but not the other way round. Plex's own relay is slow.
        var best = answers.Where(a => a.Url is not null).OrderBy(a => a.Rank).ThenBy(a => !a.Url.StartsWith("https:", StringComparison.Ordinal)).FirstOrDefault().Url;
        if (best is null) return null;
        try
        {
            return await WithLibrariesAsync(new MediaServer { Id = $"plex-{machine}", Kind = "plex", Name = resource.Text("name") ?? "Plex", Address = best, UserId = user, Token = token }, ct).ConfigureAwait(false);
        }
        catch (ServiceException) { return null; }
    }

    private static IEnumerable<(string Url, int Rank)> Addresses(JsonElement connection)
    {
        var (local, relay) = (connection.Is("local"), connection.Is("relay"));
        var rank = relay ? 2 : local ? 1 : 0;
        // Unencrypted only at home, or the token could be read on the way.
        if (connection.Text("uri")?.TrimEnd('/') is { } listed && Uri.TryCreate(listed, UriKind.Absolute, out var uri) && (uri.Scheme == "https" || (uri.Scheme == "http" && local))) yield return (listed, rank);
        // Many routers do not look up the names that Plex gives to addresses at home.
        if (local && !relay && IPAddress.TryParse(connection.Text("address"), out var ip) && connection.Number("port") is { } port)
            yield return (string.Create(CultureInfo.InvariantCulture, $"http://{(ip.AddressFamily == System.Net.Sockets.AddressFamily.InterNetworkV6 ? $"[{ip}]" : ip)}:{(int)port}"), rank);
    }

    private static HttpRequestMessage Plex(HttpMethod method, string url, string client, string? token)
    {
        var request = new HttpRequestMessage(method, url);
        PlexServer.Identify(request, client, token);
        return request;
    }
}
