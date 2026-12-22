using System.Text.Json;
using System.Text.Json.Nodes;

namespace Fernlight.Core;

/// <summary>Keeps something secret on this PC. The app encrypts it for the current Windows user.</summary>
public interface IVault<T> where T : class
{
    T? Load();
    void Save(T? value);
}

public sealed record ServerLibrary(string Id, string Name, string Kind)
{
    public bool Holds(string type) => Kind == type || Kind == "mixed";
}

/// <summary>A Jellyfin, Emby or Plex server that the user has connected.</summary>
public sealed record MediaServer
{
    public required string Id { get; init; }
    public required string Kind { get; init; }
    public required string Name { get; init; }
    public required string Address { get; init; }
    public required string UserId { get; init; }
    public required string Token { get; init; }
    public IReadOnlyList<ServerLibrary> Libraries { get; set; } = [];

    // The token must not end up in a log.
    public override string ToString() => $"{Kind} {Id}";
}

/// <summary>What the user has connected to one profile of the account.</summary>
public sealed record Connections
{
    /// <summary>The account and profile this belongs to.</summary>
    public string Owner { get; set; } = "";
    /// <summary>Keys by service: debrid:torbox, debrid:premiumize, debrid:realdebrid, tmdb, mdblist, introdb, animeskip.</summary>
    public Dictionary<string, string> Keys { get; set; } = [];
    public IReadOnlyList<MediaServer> Servers { get; set; } = [];

    public IReadOnlyList<MediaCollection> Collections { get; set; } = [];

    public string? Key(string service) => Keys.GetValueOrDefault(service);
    public override string ToString() => $"{Keys.Count} keys, {Servers.Count} servers";
}

/// <summary>
/// The services of the present profile: those in the account, and those connected in this app. The account's are only
/// read, with an encrypted copy for when its server is away. This app's own stay on this PC and never go to the account.
/// </summary>
public sealed class ConnectionService(AccountClient account, IVault<Connections> vault, IVault<Dictionary<string, Connections>> ownVault, TimeProvider? time = null)
{
    private static readonly TimeSpan Interval = TimeSpan.FromMinutes(5);
    private readonly TimeProvider _time = time ?? TimeProvider.System;
    private readonly SemaphoreSlim _pulling = new(1, 1);
    private readonly Lock _gate = new();
    private Connections? _stored = vault.Load();
    private Dictionary<string, Connections> _own = ownVault.Load() ?? [];
    private (string Owner, DateTimeOffset At) _pulled;

    /// <summary>Raised on any thread.</summary>
    public event Action? Changed;

    public string? Problem { get; private set; }

    public string Owner => account.Session is { } s ? $"{s.Server.Host}/{s.UserId}/{s.Profile}" : "";

    /// <summary>What the present profile has in the account.</summary>
    public Connections FromAccount => _stored is { } stored && stored.Owner == Owner && stored.Owner.Length > 0 ? stored : new Connections();

    /// <summary>What was connected in this app for the present profile, or without an account.</summary>
    public Connections Own
    {
        get { lock (_gate) return _own.GetValueOrDefault(Owner) ?? new Connections(); }
    }

    /// <summary>Both together. This app's own come first when a service is in both.</summary>
    public Connections Current
    {
        get
        {
            var (account, own) = (FromAccount, Own);
            if (own.Keys.Count == 0 && own.Servers.Count == 0) return account;
            var keys = new Dictionary<string, string>(account.Keys);
            foreach (var (service, key) in own.Keys) keys[service] = key;
            return account with { Keys = keys, Servers = [.. own.Servers.Concat(account.Servers).DistinctBy(s => (s.Kind, s.Address))] };
        }
    }

    /// <summary>Keeps a key on this PC, or forgets it if it is null.</summary>
    /// <exception cref="ServiceException"/>
    public void SetKey(string service, string? key) => Change(own =>
    {
        var keys = new Dictionary<string, string>(own.Keys);
        if (key is null) keys.Remove(service);
        else keys[service] = key;
        return own with { Keys = keys };
    });

    public void AddServers(IReadOnlyList<MediaServer> servers) =>
        Change(own => own with { Servers = [.. own.Servers.Where(o => servers.All(s => s.Id != o.Id)), .. servers] });

    public void RemoveServer(string id) => Change(own => own with { Servers = [.. own.Servers.Where(s => s.Id != id)] });

    private void Change(Func<Connections, Connections> change)
    {
        lock (_gate)
        {
            var next = new Dictionary<string, Connections>(_own) { [Owner] = change(Own) with { Owner = Owner } };
            try { ownVault.Save(next); }
            catch (Exception e) when (e is IOException or UnauthorizedAccessException) { throw new ServiceException("This could not be stored on your PC."); }
            _own = next;
        }
        Changed?.Invoke();
    }

    /// <param name="now">Asks even if the last answer is recent.</param>
    public async Task PullAsync(bool now = false, CancellationToken ct = default)
    {
        await _pulling.WaitAsync(ct).ConfigureAwait(false);
        try
        {
            if (account.Session is not { } session)
            {
                if (_stored is null) return;
                vault.Save(_stored = null);
                Changed?.Invoke();
                return;
            }
            var owner = Owner;
            if (!now && _pulled.Owner == owner && _time.GetUtcNow() - _pulled.At < Interval) return;
            _pulled = (owner, _time.GetUtcNow());

            var profile = new JsonObject { ["p_profile_id"] = session.Profile };
            var keys = ReadKeys(await account.CallAsync("sync_pull_provider_credentials", profile, ct).ConfigureAwait(false));
            var servers = ReadServers(await account.CallAsync("sync_pull_media_servers", profile.DeepClone().AsObject(), ct).ConfigureAwait(false));
            IReadOnlyList<MediaCollection> collections;
            // A server of the user's own may be too old to have collections.
            try { collections = MediaCollection.Read(await account.CallAsync("sync_pull_collections", profile.DeepClone().AsObject(), ct).ConfigureAwait(false)); }
            catch (AccountException) { collections = FromAccount.Collections; }
            if (Owner != owner) return; // The user has switched profiles meanwhile.
            vault.Save(_stored = new Connections { Owner = owner, Keys = keys, Servers = servers, Collections = collections });
            Problem = null;
        }
        catch (AccountException e) { Problem = e.Message; }
        catch (Exception e) when (e is JsonException or InvalidOperationException or IOException or UnauthorizedAccessException)
        {
            Problem = "Your connected services could not be read.";
        }
        finally { _pulling.Release(); }
        Changed?.Invoke();
    }

    internal static Dictionary<string, string> ReadKeys(JsonNode? rows)
    {
        var keys = new Dictionary<string, string>();
        foreach (var row in Rows(rows))
        {
            var credential = row.At("credential_json");
            if (row.Text("provider") is { } provider && (credential.Text("api_key") ?? credential.Text("client_id"))?.Trim() is { Length: > 0 } key)
                keys[provider.ToLowerInvariant()] = key;
        }
        return keys;
    }

    internal static IReadOnlyList<MediaServer> ReadServers(JsonNode? rows)
    {
        List<MediaServer> servers = [];
        foreach (var server in Rows(rows).Take(1).SelectMany(r => r.List("servers_json")))
        {
            if (server.At("enabled").ValueKind == JsonValueKind.False) continue;
            if (server.Text("id") is not { } id || server.Text("provider_id") is not { } kind || server.Text("token") is not { } token) continue;
            if (!Uri.TryCreate(server.Text("address"), UriKind.Absolute, out var address) || address.Scheme is not ("http" or "https")) continue;
            servers.Add(new MediaServer
            {
                Id = id, Kind = kind.ToLowerInvariant(), Name = server.Text("name") ?? kind, Address = address.GetLeftPart(UriPartial.Path).TrimEnd('/'),
                UserId = server.Text("remote_user_id") ?? "", Token = token,
                Libraries = [.. server.List("libraries").Where(l => l.Is("selected") && l.Text("id") is not null)
                    .Select(l => new ServerLibrary(l.Text("id")!, l.Text("name") ?? "", l.Text("kind") ?? ""))],
            });
        }
        return servers;
    }

    internal static IEnumerable<JsonElement> Rows(JsonNode? rows)
    {
        if (rows is null) return [];
        using var document = JsonDocument.Parse(rows.ToJsonString());
        var root = document.RootElement.Clone();
        return root.ValueKind == JsonValueKind.Array ? root.EnumerateArray() : [root];
    }
}
