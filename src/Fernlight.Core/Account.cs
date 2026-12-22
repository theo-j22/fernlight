using System.Net;
using System.Net.Http.Headers;
using System.Net.Http.Json;
using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;
using System.Text.Json.Serialization;

namespace Fernlight.Core;

public sealed class AccountException(string message, bool signedOut = false, Exception? inner = null) : Exception(message, inner)
{
    /// <summary>The server no longer accepts the session, so the user has to sign in again.</summary>
    public bool SignedOut => signedOut;
}

/// <summary>A server that speaks the Nuvio account protocol. The key identifies the app, not the user.</summary>
public sealed record AccountServer(string Url, string Key, string LinkUrl, bool OffersCode = true, bool OffersPassword = true)
{
    public const string OfficialUrl = "https://api.nuvio.tv";
    private const string DiscoveryPath = "/.well-known/nuvio";

    public static AccountServer Official(string key) => new(OfficialUrl, key.Trim(), "https://nuvio.tv/link");

    [JsonIgnore]
    public string Host => new Uri(Url).Host;

    /// <summary>Asks a self-hosted server to describe itself.</summary>
    public static async Task<AccountServer> DiscoverAsync(HttpClient http, string input, CancellationToken ct = default)
    {
        var text = input.Trim();
        if (!text.Contains("://")) text = "https://" + text;
        if (!Uri.TryCreate(text, UriKind.Absolute, out var uri) || !IsAcceptable(uri))
            throw new AccountException("Enter the server's address, starting with https://. Plain http:// only works on your own network.");

        var address = uri.GetLeftPart(UriPartial.Path).TrimEnd('/');
        if (!address.EndsWith(DiscoveryPath, StringComparison.Ordinal)) address += DiscoveryPath;
        try
        {
            using var response = await http.GetAsync(address, ct).ConfigureAwait(false);
            if (!response.IsSuccessStatusCode) throw new AccountException($"The server answered with error {(int)response.StatusCode}.");
            if (uri.Scheme == Uri.UriSchemeHttps && response.RequestMessage?.RequestUri?.Scheme != Uri.UriSchemeHttps)
                throw new AccountException("The server redirected to an address that is not encrypted.");

            var info = await response.Content.ReadFromJsonAsync(ServerJson.Default.Discovery, ct).ConfigureAwait(false);
            if (info is not { Version: 1 } || !"nuvio".Equals(info.Service, StringComparison.OrdinalIgnoreCase) ||
                string.IsNullOrWhiteSpace(info.Key) || !Uri.TryCreate(info.BackendUrl, UriKind.Absolute, out var backend))
            {
                throw new AccountException("That address is not a Nuvio server this app understands.");
            }
            if (!IsAcceptable(backend) || (uri.Scheme == Uri.UriSchemeHttps && backend.Scheme != Uri.UriSchemeHttps))
                throw new AccountException("The server asks for a connection that is not encrypted.");

            var url = backend.GetLeftPart(UriPartial.Path).TrimEnd('/');
            return new AccountServer(url, info.Key.Trim(), url + "/link", info.Capabilities?.Code ?? false, info.Capabilities?.Password ?? false);
        }
        catch (HttpRequestException e) { throw new AccountException("The server could not be reached.", inner: e); }
        catch (JsonException e) { throw new AccountException("That address is not a Nuvio server.", inner: e); }
        catch (OperationCanceledException e) when (!ct.IsCancellationRequested) { throw new AccountException("The server took too long to answer.", inner: e); }
    }

    /// <summary>Passwords travel to this address, so unencrypted connections are limited to the local network.</summary>
    internal static bool IsAcceptable(Uri uri)
    {
        if (uri.UserInfo.Length > 0) return false;
        if (uri.Scheme == Uri.UriSchemeHttps) return true;
        if (uri.Scheme != Uri.UriSchemeHttp) return false;
        if (uri.IsLoopback || uri.Host.EndsWith(".local", StringComparison.OrdinalIgnoreCase)) return true;
        return IPAddress.TryParse(uri.Host, out var ip) && ip.GetAddressBytes() is [var a, var b, _, _] &&
            (a == 10 || (a == 192 && b == 168) || (a == 172 && b is >= 16 and <= 31));
    }

    internal sealed record Discovery(
        [property: JsonPropertyName("version")] int Version,
        [property: JsonPropertyName("service")] string? Service,
        [property: JsonPropertyName("backend_url")] string? BackendUrl,
        [property: JsonPropertyName("publishable_key")] string? Key,
        [property: JsonPropertyName("capabilities")] Capability? Capabilities);

    internal sealed record Capability(
        [property: JsonPropertyName("email_password_auth")] bool Password,
        [property: JsonPropertyName("tv_login")] bool Code);
}

public sealed record AccountSession
{
    public required AccountServer Server { get; init; }
    public required string AccessToken { get; init; }
    public required string RefreshToken { get; init; }
    public required DateTimeOffset ExpiresAt { get; init; }
    public required string UserId { get; init; }
    public string? Email { get; init; }
    public int Profile { get; set; } = 1;
    public string ProfileName { get; set; } = "";
    public bool ProfileHasPin { get; init; }

    /// <summary>The profile whose add-ons are used, which can be the main one.</summary>
    public int AddonProfile { get; set; } = 1;

    /// <summary>The same for plugins. Sessions from before version 0.4 do not say.</summary>
    public int? PluginProfile { get; init; }
}

public sealed record DeviceCode(string Code, string DisplayCode, string Url, TimeSpan Interval, string Nonce);

public sealed record Profile
{
    [JsonPropertyName("profile_index")] public int Index { get; set; } = 1;
    [JsonPropertyName("name")] public string Name { get; set; } = "";
    [JsonPropertyName("uses_primary_addons")] public bool UsesPrimaryAddons { get; init; }
    [JsonPropertyName("uses_primary_plugins")] public bool UsesPrimaryPlugins { get; init; }
    [JsonPropertyName("pin_enabled")] public bool HasPin { get; init; }
    [JsonPropertyName("avatar_color_hex")] public string? Color { get; init; }
    [JsonPropertyName("avatar_url")] public string? Picture { get; init; }
    [JsonPropertyName("avatar_id")] public string? AvatarId { get; init; }

    [JsonIgnore] public int AddonProfile => UsesPrimaryAddons ? 1 : Index;
}

/// <summary>Signs in and makes authenticated calls, renewing the session when needed.</summary>
public sealed class AccountClient(HttpClient http, IVault<AccountSession> vault, TimeProvider? time = null)
{
    private const int CodeAttempts = 120;
    private readonly TimeProvider _time = time ?? TimeProvider.System;
    private readonly SemaphoreSlim _renewing = new(1, 1);

    public AccountSession? Session { get; private set; } = vault.Load();

    /// <summary>Raised when the server ends the session. Not raised by <see cref="SignOutAsync"/>.</summary>
    public event Action? SessionLost;

    public async Task SignInAsync(AccountServer server, string email, string password, CancellationToken ct = default)
    {
        var body = new JsonObject { ["email"] = email.Trim(), ["password"] = password };
        using var response = await SendAsync(server, HttpMethod.Post, "/auth/v1/token?grant_type=password", body, server.Key, ct).ConfigureAwait(false);
        Keep(await ReadTokensAsync(server, response, ct).ConfigureAwait(false));
    }

    /// <summary>Starts signing in from a browser, so the password is never typed into this app.</summary>
    public async Task<DeviceCode> StartCodeAsync(AccountServer server, CancellationToken ct = default)
    {
        var nonce = Guid.NewGuid().ToString();
        var row = First(await CallAsync(server, server.Key, "start_device_login_session", new JsonObject
        {
            ["p_device_nonce"] = nonce,
            ["p_redirect_base_url"] = server.LinkUrl,
            ["p_device_name"] = "Fernlight on Windows",
            ["p_device_type"] = "mobile", // The only value the existing apps send.
        }, ct).ConfigureAwait(false));

        var (code, user, url) = (Text(row, "device_code"), Text(row, "user_code"), Text(row, "verification_uri_complete"));
        if (code is null || user is null || !Uri.TryCreate(url, UriKind.Absolute, out var page) || page.Scheme is not ("https" or "http"))
            throw new AccountException("The server did not return a sign-in code.");

        var letters = new string([.. user.ToUpperInvariant().Where(char.IsLetterOrDigit)]);
        var shown = letters.Length > 3 ? $"{letters[..3]}-{letters[3..]}" : letters;
        var seconds = row!["poll_interval_seconds"] is JsonValue v && v.TryGetValue<int>(out var s) ? s : 3;
        return new DeviceCode(code, shown, page.AbsoluteUri, TimeSpan.FromSeconds(Math.Clamp(seconds, 2, 10)), nonce);
    }

    /// <summary>Waits until the code is approved in the browser, then signs in.</summary>
    public async Task FinishCodeAsync(AccountServer server, DeviceCode code, CancellationToken ct = default)
    {
        var failures = 0;
        for (var attempt = 0; attempt < CodeAttempts; attempt++)
        {
            await Task.Delay(code.Interval, _time, ct).ConfigureAwait(false);
            string? status;
            try
            {
                status = Text(First(await CallAsync(server, server.Key, "poll_tv_login_session",
                    new JsonObject { ["p_code"] = code.Code, ["p_device_nonce"] = code.Nonce }, ct).ConfigureAwait(false)), "status");
                failures = 0;
            }
            catch (AccountException) when (++failures < 3) { continue; }

            if (status == "pending") continue;
            if (status != "approved") break;
            using var response = await SendAsync(server, HttpMethod.Post, "/functions/v1/tv-logins-exchange",
                new JsonObject { ["code"] = code.Code, ["device_nonce"] = code.Nonce }, server.Key, ct).ConfigureAwait(false);
            Keep(await ReadTokensAsync(server, response, ct).ConfigureAwait(false));
            return;
        }
        throw new AccountException("The code expired. Get a new one and try again.");
    }

    public async Task SignOutAsync()
    {
        if (Session is not { } session) return;
        Keep(null);
        try
        {
            using var _ = await SendAsync(session.Server, HttpMethod.Post, "/auth/v1/logout?scope=local", null, session.AccessToken, default).ConfigureAwait(false);
        }
        catch (AccountException)
        {
            // This PC has already forgotten the session, which is what the user asked for.
        }
    }

    public void SelectProfile(Profile profile)
    {
        if (Session is { } session)
            Keep(session with { Profile = profile.Index, ProfileName = profile.Name, ProfileHasPin = profile.HasPin, AddonProfile = profile.AddonProfile, PluginProfile = profile.UsesPrimaryPlugins ? 1 : profile.Index });
    }

    /// <summary>Calls a server procedure as the signed-in user.</summary>
    public async Task<JsonNode?> CallAsync(string procedure, JsonObject? arguments = null, CancellationToken ct = default) =>
        await AuthorizedAsync((s, token) => CallAsync(s, token, procedure, arguments ?? [], ct), ct).ConfigureAwait(false);

    public async Task<JsonNode?> GetAsync(string pathAndQuery, CancellationToken ct = default) =>
        await AuthorizedAsync(async (s, token) =>
        {
            using var response = await SendAsync(s, HttpMethod.Get, pathAndQuery, null, token, ct).ConfigureAwait(false);
            return await ReadJsonAsync(response, ct).ConfigureAwait(false);
        }, ct).ConfigureAwait(false);

    private async Task<T> AuthorizedAsync<T>(Func<AccountServer, string, Task<T>> call, CancellationToken ct)
    {
        var session = Session ?? throw new AccountException("You are not signed in.", signedOut: true);
        if (session.ExpiresAt - _time.GetUtcNow() < TimeSpan.FromMinutes(1)) session = await RenewAsync(session, ct).ConfigureAwait(false);
        try { return await call(session.Server, session.AccessToken).ConfigureAwait(false); }
        catch (AccountException e) when (e.SignedOut)
        {
            session = await RenewAsync(session, ct).ConfigureAwait(false);
            return await call(session.Server, session.AccessToken).ConfigureAwait(false);
        }
    }

    private async Task<AccountSession> RenewAsync(AccountSession old, CancellationToken ct)
    {
        await _renewing.WaitAsync(ct).ConfigureAwait(false);
        try
        {
            // Each renewal token works once, so only one caller may use it. The others take its result.
            if (Session is not { } current || current.UserId != old.UserId) throw new AccountException("You are not signed in.", signedOut: true);
            if (current.AccessToken != old.AccessToken) return current;

            HttpResponseMessage response;
            try
            {
                response = await SendAsync(current.Server, HttpMethod.Post, "/auth/v1/token?grant_type=refresh_token",
                    new JsonObject { ["refresh_token"] = current.RefreshToken }, current.Server.Key, default).ConfigureAwait(false);
            }
            catch (AccountException e) when (e.SignedOut)
            {
                Keep(null);
                SessionLost?.Invoke();
                throw new AccountException("Your session has ended. Sign in again.", signedOut: true, e);
            }
            using (response)
            {
                var renewed = await ReadTokensAsync(current.Server, response, default).ConfigureAwait(false);
                var next = current with { AccessToken = renewed.AccessToken, RefreshToken = renewed.RefreshToken, ExpiresAt = renewed.ExpiresAt };
                Keep(next);
                return next;
            }
        }
        finally { _renewing.Release(); }
    }

    private void Keep(AccountSession? session)
    {
        vault.Save(session);
        Session = session;
    }

    private async Task<JsonNode?> CallAsync(AccountServer server, string token, string procedure, JsonObject arguments, CancellationToken ct)
    {
        using var response = await SendAsync(server, HttpMethod.Post, $"/rest/v1/rpc/{procedure}", arguments, token, ct).ConfigureAwait(false);
        return await ReadJsonAsync(response, ct).ConfigureAwait(false);
    }

    private async Task<HttpResponseMessage> SendAsync(
        AccountServer server, HttpMethod method, string path, JsonObject? body, string token, CancellationToken ct)
    {
        using var request = new HttpRequestMessage(method, server.Url + path);
        request.Headers.Add("apikey", server.Key);
        request.Headers.Authorization = new AuthenticationHeaderValue("Bearer", token);
        if (body is not null) request.Content = new StringContent(body.ToJsonString(), Encoding.UTF8, "application/json");

        HttpResponseMessage response;
        try { response = await http.SendAsync(request, ct).ConfigureAwait(false); }
        catch (HttpRequestException e) { throw new AccountException("The account server could not be reached.", inner: e); }
        catch (OperationCanceledException e) when (!ct.IsCancellationRequested) { throw new AccountException("The account server took too long to answer.", inner: e); }
        if (response.IsSuccessStatusCode) return response;

        using (response)
        {
            var (code, message) = await ReadErrorAsync(response, ct).ConfigureAwait(false);
            var rejected = response.StatusCode == HttpStatusCode.Unauthorized ||
                (response.StatusCode == HttpStatusCode.BadRequest && path.Contains("grant_type=refresh_token"));
            throw new AccountException(code switch
            {
                "invalid_credentials" => "That email and password do not match.",
                "email_not_confirmed" => "Confirm your email address first, using the link Nuvio sent you.",
                _ when response.StatusCode == HttpStatusCode.TooManyRequests => "Too many attempts. Wait a minute and try again.",
                _ when message?.Contains("api key", StringComparison.OrdinalIgnoreCase) == true => "The server did not accept the app key.",
                _ => $"The account server answered with error {(int)response.StatusCode}." + (message is null ? "" : $" {message}"),
            }, rejected);
        }
    }

    private static async Task<(string? Code, string? Message)> ReadErrorAsync(HttpResponseMessage response, CancellationToken ct)
    {
        try
        {
            var error = JsonNode.Parse(await response.Content.ReadAsStringAsync(ct).ConfigureAwait(false));
            return (Text(error, "error_code") ?? Text(error, "code"), Text(error, "msg") ?? Text(error, "error_description") ?? Text(error, "message"));
        }
        catch (JsonException) { return (null, null); }
    }

    private static async Task<JsonNode?> ReadJsonAsync(HttpResponseMessage response, CancellationToken ct)
    {
        var text = await response.Content.ReadAsStringAsync(ct).ConfigureAwait(false);
        try { return text.Length == 0 ? null : JsonNode.Parse(text); }
        catch (JsonException e) { throw new AccountException("The account server sent something unexpected.", inner: e); }
    }

    private async Task<AccountSession> ReadTokensAsync(AccountServer server, HttpResponseMessage response, CancellationToken ct)
    {
        var tokens = await ReadJsonAsync(response, ct).ConfigureAwait(false);
        var user = tokens is JsonObject o ? o["user"] : null;
        if (Text(tokens, "access_token") is not { } access || Text(tokens, "refresh_token") is not { } refresh)
            throw new AccountException("The account server did not return a session.");
        if (Text(user, "id") is null)
        {
            using var answer = await SendAsync(server, HttpMethod.Get, "/auth/v1/user", null, access, ct).ConfigureAwait(false);
            user = await ReadJsonAsync(answer, ct).ConfigureAwait(false);
        }
        var seconds = tokens!["expires_in"] is JsonValue v && v.TryGetValue<long>(out var s) && s > 0 ? s : 3600;
        return new AccountSession
        {
            Server = server,
            AccessToken = access,
            RefreshToken = refresh,
            ExpiresAt = _time.GetUtcNow().AddSeconds(seconds),
            UserId = Text(user, "id") ?? throw new AccountException("The account server did not say who signed in."),
            Email = Text(user, "email"),
        };
    }

    private static JsonNode? First(JsonNode? node) => node is JsonArray list ? list.FirstOrDefault() : node;

    private static string? Text(JsonNode? node, string name) =>
        node is JsonObject o && o[name] is JsonValue value && value.TryGetValue<string>(out var text) && text.Length > 0 ? text : null;
}
