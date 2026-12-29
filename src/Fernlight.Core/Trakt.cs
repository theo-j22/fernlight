using System.Globalization;
using System.Net;
using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;

namespace Fernlight.Core;

/// <summary>The app that the user has registered at Trakt, and the sign-in made with it.</summary>
public sealed record TraktLink
{
    public required string ClientId { get; init; }
    public required string ClientSecret { get; init; }
    public string? AccessToken { get; init; }
    public string? RefreshToken { get; init; }
    public DateTimeOffset ExpiresAt { get; init; }
    public string? User { get; init; }

    // None of it may end up in a log.
    public override string ToString() => AccessToken is null ? "Trakt, not signed in" : "Trakt, signed in";
}

public sealed record TraktCode(string Device, string Shown, string Url, TimeSpan Interval, TimeSpan Lifetime);

/// <summary>
/// Tells Trakt what is watched here, and reads the watchlist and what was begun elsewhere. Every Nuvio profile has a
/// sign-in of its own. Nothing is ever removed at Trakt.
/// </summary>
public sealed class TraktClient(HttpClient http, IVault<Dictionary<string, TraktLink>> vault, Func<string> owner, TimeProvider? time = null)
{
    private const string Api = "https://api.trakt.tv", Name = "Trakt";
    private const int PageSize = 50;
    /// <summary>Starting, seeking and buffering switch quickly between playing and pausing. Only the last one counts.</summary>
    private static readonly TimeSpan Settle = TimeSpan.FromSeconds(2);

    private readonly TimeProvider _time = time ?? TimeProvider.System;
    private readonly SemaphoreSlim _refreshing = new(1, 1);
    private readonly Lock _gate = new();
    private Dictionary<string, TraktLink> _links = vault.Load() ?? [];
    private CancellationTokenSource _newer = new();
    private Task _sending = Task.CompletedTask;
    private (string Action, string Target)? _last;

    /// <summary>Raised on any thread when the user connects or disconnects, or Trakt ends the sign-in.</summary>
    public event Action? Changed;

    public TraktLink? Link
    {
        get { lock (_gate) return _links.GetValueOrDefault(owner()); }
    }

    public bool IsConnected => Link?.AccessToken is not null;

    // Signing in

    /// <exception cref="ServiceException"/>
    public async Task<TraktCode> StartAsync(string clientId, CancellationToken ct)
    {
        var (status, body) = await SendAsync(HttpMethod.Post, "/oauth/device/code", new JsonObject { ["client_id"] = clientId }, null, null, ct).ConfigureAwait(false);
        if (status is HttpStatusCode.Unauthorized or HttpStatusCode.Forbidden or HttpStatusCode.NotFound or HttpStatusCode.BadRequest) throw new ServiceException("Trakt does not know this Client ID. Copy it again from Trakt's app settings.");
        ServiceHttp.Check(Name, status);
        var url = body.Text("verification_url") ?? "https://trakt.tv/activate";
        if (body.Text("device_code") is not { } device || body.Text("user_code") is not { } shown || !Uri.TryCreate(url, UriKind.Absolute, out var page) || page.Scheme != "https")
            throw new ServiceException("Trakt did not return a code.");
        return new TraktCode(device, shown, page.AbsoluteUri, TimeSpan.FromSeconds(Math.Clamp(body.Number("interval") ?? 5, 1, 30)), TimeSpan.FromSeconds(Math.Clamp(body.Number("expires_in") ?? 600, 60, 3600)));
    }

    /// <summary>Waits until the user has entered the code.</summary>
    /// <exception cref="ServiceException"/>
    public async Task FinishAsync(string clientId, string clientSecret, TraktCode code, CancellationToken ct)
    {
        var forOwner = owner();
        var interval = code.Interval;
        for (var end = _time.GetUtcNow() + code.Lifetime; _time.GetUtcNow() < end;)
        {
            await Task.Delay(interval, _time, ct).ConfigureAwait(false);
            HttpStatusCode status;
            JsonElement body;
            try
            {
                (status, body) = await SendAsync(HttpMethod.Post, "/oauth/device/token",
                    new JsonObject { ["code"] = code.Device, ["client_id"] = clientId, ["client_secret"] = clientSecret }, null, null, ct).ConfigureAwait(false);
            }
            catch (ServiceException e) when (e.IsTemporary) { continue; }
            switch ((int)status)
            {
                case 200:
                    var link = Signed(new TraktLink { ClientId = clientId, ClientSecret = clientSecret }, body) ?? throw new ServiceException("Trakt's answer could not be read.");
                    var (_, user) = await SendAsync(HttpMethod.Get, "/users/settings", null, link.ClientId, link.AccessToken, ct).ConfigureAwait(false);
                    Keep(forOwner, link with { User = user.At("user").Text("username") });
                    Changed?.Invoke();
                    return;
                case 400 or >= 500: continue; // Not entered yet, or Trakt is busy.
                case 429: interval += TimeSpan.FromSeconds(5); continue;
                case 401 or 403: throw new ServiceException("Trakt did not accept the Client Secret. Copy it again from Trakt's app settings.");
                case 418: throw new ServiceException("The request was refused at Trakt.");
                default: throw new ServiceException("The code is no longer valid. Get a new one.");
            }
        }
        throw new ServiceException("The code expired. Get a new one.");
    }

    /// <summary>Keeps the app's ID, so that connecting again is easy.</summary>
    public async Task DisconnectAsync()
    {
        if (Link is not { AccessToken: { } token } link) return;
        Keep(owner(), link with { AccessToken = null, RefreshToken = null, User = null });
        Changed?.Invoke();
        try
        {
            await SendAsync(HttpMethod.Post, "/oauth/revoke", new JsonObject { ["token"] = token, ["client_id"] = link.ClientId, ["client_secret"] = link.ClientSecret }, null, null, default).ConfigureAwait(false);
        }
        catch (ServiceException)
        {
            // This PC has already forgotten the sign-in. The user can also remove the app at Trakt.
        }
    }

    private TraktLink? Signed(TraktLink link, JsonElement body) =>
        body.Text("access_token") is { } access && body.Text("refresh_token") is { } refresh
            ? link with { AccessToken = access, RefreshToken = refresh, ExpiresAt = _time.GetUtcNow().AddSeconds(body.Number("expires_in") ?? 86400) } : null;

    private void Keep(string forOwner, TraktLink link)
    {
        lock (_gate)
        {
            _links = new Dictionary<string, TraktLink>(_links) { [forOwner] = link };
            vault.Save(_links);
        }
    }

    /// <summary>Trakt accepts each refresh token once, so only one request may renew it and the new one is kept at once.</summary>
    private async Task<TraktLink?> UsableAsync(bool refused, string? refusedToken, CancellationToken ct)
    {
        await _refreshing.WaitAsync(ct).ConfigureAwait(false);
        try
        {
            var forOwner = owner();
            if (Link is not { AccessToken: not null, RefreshToken: { } refresh } link) return null;
            var stale = refused ? link.AccessToken == refusedToken : link.ExpiresAt - _time.GetUtcNow() < TimeSpan.FromMinutes(10);
            if (!stale) return link;
            // Leaving half way could lose the only valid token.
            var (status, body) = await SendAsync(HttpMethod.Post, "/oauth/token", new JsonObject
            {
                ["refresh_token"] = refresh, ["client_id"] = link.ClientId, ["client_secret"] = link.ClientSecret,
                ["redirect_uri"] = "urn:ietf:wg:oauth:2.0:oob", ["grant_type"] = "refresh_token",
            }, null, null, default).ConfigureAwait(false);
            if (status is HttpStatusCode.BadRequest or HttpStatusCode.Unauthorized)
            {
                Keep(forOwner, link with { AccessToken = null, RefreshToken = null });
                Changed?.Invoke();
                return null;
            }
            ServiceHttp.Check(Name, status);
            if (Signed(link, body) is not { } fresh) throw new ServiceException("Trakt's answer could not be read.", temporary: true);
            Keep(forOwner, fresh);
            return fresh;
        }
        finally { _refreshing.Release(); }
    }

    // What is watched here

    /// <summary>Tells Trakt that a video plays, pauses or has stopped, without waiting. Trakt counts it as watched from 80 % on.</summary>
    public void Report(string action, PlaybackTarget target, double percent)
    {
        if (!IsConnected || Describe(target) is not { } what) return;
        CancellationToken newer;
        lock (_gate)
        {
            // Pausing also ends what is stopping, and Trakt would take it for another view.
            if (_last == (action, target.Key) || (action == "pause" && _last?.Target != target.Key) || (action == "pause" && _last?.Action == "stop")) return;
            _last = (action, target.Key);
            _newer.Cancel();
            _newer = new CancellationTokenSource();
            newer = _newer.Token;
            what["progress"] = Math.Round(Math.Clamp(percent, 0, 100), 2);
            _sending = SendInTurnAsync(_sending, action, what, action == "stop" ? CancellationToken.None : newer);
        }
    }

    /// <summary>Marks something as watched now.</summary>
    public void AddToHistory(PlaybackTarget target)
    {
        if (!IsConnected || Ids(target.Item.Id) is not { } ids) return;
        var at = _time.GetUtcNow().UtcDateTime.ToString("yyyy-MM-dd'T'HH:mm:ss'.000Z'", CultureInfo.InvariantCulture);
        JsonObject body;
        if (target.Episode is null) body = new JsonObject { ["movies"] = new JsonArray(new JsonObject { ["watched_at"] = at, ["ids"] = ids }) };
        else if (target.Episode is { Season: { } season, Number: { } number })
        {
            body = new JsonObject
            {
                ["shows"] = new JsonArray(new JsonObject
                {
                    ["ids"] = ids,
                    ["seasons"] = new JsonArray(new JsonObject { ["number"] = season, ["episodes"] = new JsonArray(new JsonObject { ["number"] = number, ["watched_at"] = at }) }),
                }),
            };
        }
        else return;
        lock (_gate) _sending = SendInTurnAsync(_sending, null, body, CancellationToken.None);
    }

    /// <summary>Ends when everything reported so far has been sent or has failed.</summary>
    public Task FlushAsync()
    {
        lock (_gate) return _sending;
    }

    private async Task SendInTurnAsync(Task before, string? action, JsonObject body, CancellationToken newer)
    {
        try
        {
            if (newer.CanBeCanceled) await Task.Delay(Settle, _time, newer).ConfigureAwait(false);
        }
        catch (OperationCanceledException)
        {
            await before.ConfigureAwait(false);
            return;
        }
        await before.ConfigureAwait(false);
        var path = action is null ? "/sync/history" : $"/scrobble/{action}";
        for (var attempt = 1; attempt <= 3; attempt++)
        {
            try
            {
                var (status, _) = await CallAsync(HttpMethod.Post, path, body, default).ConfigureAwait(false);
                // 409 means that Trakt already has it.
                if (status != HttpStatusCode.TooManyRequests && (int)status < 500) return;
            }
            catch (ServiceException e) { if (!e.IsTemporary) return; }
            await Task.Delay(TimeSpan.FromSeconds(attempt), _time).ConfigureAwait(false);
        }
    }

    private static JsonObject? Describe(PlaybackTarget target)
    {
        if (Ids(target.Item.Id) is not { } ids) return null;
        if (target.Item.Type == "movie") return new JsonObject { ["movie"] = new JsonObject { ["ids"] = ids } };
        return target.Item.Type == "series" && target.Episode is { Season: { } season, Number: { } number }
            ? new JsonObject { ["show"] = new JsonObject { ["ids"] = ids }, ["episode"] = new JsonObject { ["season"] = season, ["number"] = number } } : null;
    }

    /// <summary>Only ids that Trakt knows. A name alone could end up as another title in the user's history.</summary>
    private static JsonObject? Ids(string id)
    {
        var parts = id.Split(':');
        if (parts[0].StartsWith("tt", StringComparison.Ordinal) && parts[0].Length > 2 && parts[0].AsSpan(2).IndexOfAnyExceptInRange('0', '9') < 0) return new JsonObject { ["imdb"] = parts[0] };
        return parts is ["tmdb", var number, ..] && int.TryParse(number, NumberStyles.None, CultureInfo.InvariantCulture, out var tmdb) ? new JsonObject { ["tmdb"] = tmdb } : null;
    }

    // What Trakt knows

    /// <summary>Films and series on the watchlist, the newest first.</summary>
    /// <exception cref="ServiceException"/>
    public async Task<IReadOnlyList<MediaItem>> GetWatchlistAsync(CancellationToken ct)
    {
        var lists = await Task.WhenAll(new[] { "movies", "shows" }.Select(kind => ReadAsync($"/users/me/watchlist/{kind}/rank?extended=full,images&page=1&limit=100", ct))).ConfigureAwait(false);
        return [.. lists.SelectMany(Rows).OrderByDescending(r => r.Text("listed_at"), StringComparer.Ordinal).Select(Item).OfType<MediaItem>().DistinctBy(i => i.Key)];
    }

    /// <summary>What was begun on any device and not finished, the latest first.</summary>
    /// <exception cref="ServiceException"/>
    public async Task<IReadOnlyList<MediaItem>> GetStartedAsync(CancellationToken ct)
    {
        var lists = await Task.WhenAll(new[] { "movies", "episodes" }.Select(kind => ReadAsync($"/sync/playback/{kind}?extended=full,images&limit=50", ct))).ConfigureAwait(false);
        return [.. lists.SelectMany(Rows).OrderByDescending(r => r.Text("paused_at"), StringComparer.Ordinal).Select(Item).OfType<MediaItem>().DistinctBy(i => i.Key)];
    }

    /// <summary>All episodes of a series that have a date.</summary>
    /// <exception cref="ServiceException"/>
    public async Task<IReadOnlyList<Episode>> GetEpisodesAsync(MediaItem item, CancellationToken ct)
    {
        var id = item.Id.Split(':')[0];
        if (!IsConnected || !id.StartsWith("tt", StringComparison.Ordinal)) return [];
        var body = await ReadAsync($"/shows/{Uri.EscapeDataString(id)}/seasons?extended=full,episodes", ct).ConfigureAwait(false);
        return [.. Rows(body).SelectMany(s => s.List("episodes")).Select(e => UpcomingEpisodes.Read(e, "season", "number", "title", "first_aired", "overview", null)).OfType<Episode>()];
    }

    /// <summary>One page of a public list that a collection names. The first page is 0.</summary>
    /// <exception cref="ServiceException"/>
    public async Task<CatalogResult> GetListAsync(FolderSource source, int page, CancellationToken ct)
    {
        if (Link is not { } link) throw new ServiceException("Connect Trakt on the Account page to see this list.");
        if (source.TraktListId is not { } id) throw new ServiceException("This list is not complete. Check it in Nuvio.");
        var path = $"/lists/{Uri.EscapeDataString(id)}/items/{(source.IsSeries ? "show" : "movie")}?extended=full,images&page={page + 1}&limit={PageSize}"
            + $"&sort_by={Uri.EscapeDataString(source.SortBy ?? "rank")}&sort_how={(source.SortHow == "desc" ? "desc" : "asc")}";
        var (status, body) = await SendAsync(HttpMethod.Get, path, null, link.ClientId, null, ct).ConfigureAwait(false);
        ServiceHttp.Check(Name, status);
        var rows = Rows(body).ToList();
        return new CatalogResult([.. rows.Select(Item).OfType<MediaItem>()], rows.Count >= PageSize ? page + 1 : null);
    }

    private static IEnumerable<JsonElement> Rows(JsonElement body) => body.ValueKind == JsonValueKind.Array ? body.EnumerateArray() : [];

    internal static MediaItem? Item(JsonElement row)
    {
        var series = row.At("show").ValueKind == JsonValueKind.Object;
        var title = row.At(series ? "show" : "movie");
        var ids = title.At("ids");
        var id = ids.Text("imdb") ?? (ids.Text("tmdb") is { } tmdb ? $"tmdb:{tmdb}" : null);
        if (id is null || title.Text("title") is not { } name) return null;
        return new MediaItem
        {
            Id = id, Type = series ? "series" : "movie", Name = name, Poster = Picture("poster"), Background = Picture("fanart"),
            Description = title.Text("overview"), ReleaseInfo = title.Text("year"),
        };

        // Trakt gives addresses without "https://".
        string? Picture(string kind) =>
            title.At("images").List(kind).FirstOrDefault() is { ValueKind: JsonValueKind.String } first && first.GetString() is { Length: > 0 } address
                ? address.StartsWith("http", StringComparison.Ordinal) ? address : $"https://{address}" : null;
    }

    private async Task<JsonElement> ReadAsync(string path, CancellationToken ct)
    {
        var (status, body) = await CallAsync(HttpMethod.Get, path, null, ct).ConfigureAwait(false);
        ServiceHttp.Check(Name, status);
        return body;
    }

    private async Task<(HttpStatusCode, JsonElement)> CallAsync(HttpMethod method, string path, JsonObject? body, CancellationToken ct)
    {
        var link = await UsableAsync(false, null, ct).ConfigureAwait(false) ?? throw new ServiceException("Trakt is not connected.");
        var answer = await SendAsync(method, path, body, link.ClientId, link.AccessToken, ct).ConfigureAwait(false);
        if (answer.Status != HttpStatusCode.Unauthorized) return answer;
        // Tokens can end before their time.
        link = await UsableAsync(true, link.AccessToken, ct).ConfigureAwait(false) ?? throw new ServiceException("Trakt has ended the sign-in. Connect it again on the Account page.");
        return await SendAsync(method, path, body, link.ClientId, link.AccessToken, ct).ConfigureAwait(false);
    }

    private Task<(HttpStatusCode Status, JsonElement Body)> SendAsync(HttpMethod method, string path, JsonObject? body, string? clientId, string? token, CancellationToken ct)
    {
        var request = new HttpRequestMessage(method, Api + path);
        request.Headers.Add("trakt-api-version", "2");
        if (clientId is not null) request.Headers.Add("trakt-api-key", clientId);
        if (token is not null) request.Headers.Authorization = new("Bearer", token);
        if (body is not null) request.Content = new StringContent(body.ToJsonString(), Encoding.UTF8, "application/json");
        return ServiceHttp.SendAsync(http, Name, request, ct);
    }
}
