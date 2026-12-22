using System.Net;
using System.Text.Json.Nodes;
using Fernlight.Core;

namespace Fernlight.Core.Tests;

/// <summary>Runs the account code against a small in-memory server that keeps rows like the real one.</summary>
public sealed class AccountTests : IDisposable
{
    private static readonly DateTimeOffset Now = new(2026, 1, 1, 0, 0, 0, TimeSpan.Zero);
    private static readonly MediaItem Film = new() { Id = "tt1", Type = "movie", Name = "Film", Rating = "7.5" };
    private static readonly MediaItem Show = new() { Id = "tt2", Type = "series", Name = "Show" };
    private const long Hour = 3_600_000;

    private readonly string _folder = Directory.CreateTempSubdirectory("fernlight-").FullName;
    private readonly FakeAccountServer _server = new();
    private readonly MemoryVault _vault = new();
    private readonly HttpClient _http;
    private readonly AccountServer _address = new("https://own.example", "app-key", "https://own.example/link");

    public AccountTests() => _http = new HttpClient(_server);

    public void Dispose() => Directory.Delete(_folder, recursive: true);

    private sealed record App(AccountClient Account, LibraryStore Library, ProgressStore Progress, AddonStore Addons, SyncService Sync);

    private App Start(string? folder = null)
    {
        folder ??= _folder;
        var account = new AccountClient(_http, _vault);
        var (library, progress, addons) = (new LibraryStore(folder), new ProgressStore(folder), new AddonStore(folder, new AddonClient(_http)));
        return new App(account, library, progress, addons, new SyncService(folder, account, library, progress, addons));
    }

    private async Task<App> SignedInAsync(Profile? profile = null)
    {
        var app = Start();
        await app.Account.SignInAsync(_address, " me@example.com ", "secret");
        await app.Sync.UseProfileAsync(profile ?? new Profile { Name = "Main" });
        Assert.Null(app.Sync.Problem);
        return app;
    }

    [Fact]
    public async Task A_wrong_password_is_explained()
    {
        var error = await Assert.ThrowsAsync<AccountException>(() => Start().Account.SignInAsync(_address, "me@example.com", "wrong"));
        Assert.Equal("That email and password do not match.", error.Message);
        Assert.Null(_vault.Load());
    }

    [Fact]
    public async Task Signing_in_by_code_waits_for_approval()
    {
        var app = Start();
        var code = await app.Account.StartCodeAsync(_address);
        Assert.Equal("ABC-123", code.DisplayCode);
        _server.PollAnswers = new(["pending", "approved"]);
        await app.Account.FinishCodeAsync(_address, code with { Interval = TimeSpan.Zero });
        Assert.Equal("user-1", app.Account.Session!.UserId);

        _server.PollAnswers = new(["expired"]);
        await Assert.ThrowsAsync<AccountException>(() => app.Account.FinishCodeAsync(_address, code with { Interval = TimeSpan.Zero }));
    }

    [Fact]
    public async Task An_expired_session_is_renewed_once_for_parallel_calls()
    {
        var app = await SignedInAsync();
        _server.ExpireAccess();
        await Task.WhenAll(Enumerable.Range(0, 5).Select(_ => app.Account.CallAsync("sync_pull_profiles")));
        Assert.Equal(1, _server.Renewals);
        Assert.Equal(app.Account.Session!.RefreshToken, _vault.Load()!.RefreshToken);
    }

    [Fact]
    public async Task A_revoked_session_returns_to_this_pcs_own_library()
    {
        new LibraryStore(_folder).Toggle(Show, Now);
        var app = await SignedInAsync();
        Assert.Empty(app.Library.Entries);
        _server.Revoke();
        await app.Sync.SyncAsync();
        Assert.Null(app.Account.Session);
        Assert.Null(_vault.Load());
        Assert.Equal("Show", Assert.Single(app.Library.Entries).Item.Name);
    }

    [Fact]
    public async Task Changes_reach_a_second_device()
    {
        var first = await SignedInAsync();
        var episode = new Episode { Id = "tt2:1:3", Title = "Three", Season = 1, Number = 3 };
        first.Library.Toggle(Film, Now);
        first.Progress.Record(new PlaybackTarget(Film, "tt1"), 600_000, Hour, false, Now);
        first.Progress.SetWatched(new PlaybackTarget(Show, episode.Id, episode), true, Now);
        await first.Sync.SyncAsync();
        Assert.Null(first.Sync.Problem);
        Assert.False(first.Sync.HasPending);

        Directory.CreateDirectory(Path.Combine(_folder, "second"));
        var second = Start(Path.Combine(_folder, "second"));
        await second.Sync.SyncAsync();
        Assert.Equal("7.5", Assert.Single(second.Library.Entries).Item.Rating);
        Assert.Equal(600_000, second.Progress.ResumePosition(new PlaybackTarget(Film, "tt1")));
        Assert.Equal("Film", Assert.Single(second.Progress.ContinueWatching()).Item.Name);
        // The other add-on spells the episode id differently.
        Assert.True(second.Progress.Find(new PlaybackTarget(Show, "other-id", episode))!.Completed);

        second.Library.Toggle(Film, Now);
        second.Progress.SetWatched(new PlaybackTarget(Show, episode.Id, episode), false, Now);
        await second.Sync.SyncAsync();
        await first.Sync.SyncAsync();
        Assert.Empty(first.Library.Entries);
        Assert.Equal("tt1", Assert.Single(first.Progress.All).Item.Id);
    }

    [Fact]
    public async Task Changes_made_offline_survive_a_restart_and_are_sent_later()
    {
        var app = await SignedInAsync();
        _server.Offline = true;
        app.Library.Toggle(Film, Now);
        await app.Sync.SyncAsync();
        Assert.Equal("The account server could not be reached.", app.Sync.Problem);
        Assert.Single(app.Library.Entries);

        var restarted = Start();
        Assert.Single(restarted.Library.Entries);
        _server.Offline = false;
        await restarted.Sync.SyncAsync();
        Assert.Null(restarted.Sync.Problem);
        Assert.Single(_server.Table("library", 1));
        Assert.Single(restarted.Library.Entries);
    }

    [Fact]
    public async Task Installing_an_addon_keeps_what_another_device_added()
    {
        _server.Table("addons", 1).Add(new JsonObject { ["url"] = "https://a.example/manifest.json", ["name"] = "Renamed", ["enabled"] = true, ["sort_order"] = 0 });
        var app = await SignedInAsync();
        Assert.Equal("Renamed", Assert.Single(app.Addons.All).DisplayName);

        _server.Table("addons", 1).Add(new JsonObject { ["url"] = "https://b.example/manifest.json", ["name"] = "B", ["enabled"] = false, ["sort_order"] = 1 });
        await app.Addons.InstallAsync("https://c.example/manifest.json");
        app.Addons.SetEnabled("https://a.example/manifest.json", false);
        await app.Sync.SyncAsync();

        Assert.Equal(["Renamed", "B", "Fake"], _server.Table("addons", 1).Select(r => (string)r["name"]!));
        Assert.Equal([false, false, true], app.Addons.All.Select(a => a.Enabled));
    }

    [Fact]
    public async Task A_failed_fetch_never_empties_the_accounts_addons()
    {
        _server.Table("addons", 1).Add(new JsonObject { ["url"] = "https://a.example/manifest.json", ["name"] = "A", ["enabled"] = true, ["sort_order"] = 0 });
        var app = await SignedInAsync();
        _server.FailPath = "/rest/v1/addons";
        app.Addons.Remove("https://a.example/manifest.json");
        await app.Sync.SyncAsync();
        Assert.NotNull(app.Sync.Problem);
        Assert.Single(_server.Table("addons", 1));
    }

    [Fact]
    public async Task Profiles_are_separate_and_can_share_the_main_addons()
    {
        _server.Table("addons", 1).Add(new JsonObject { ["url"] = "https://a.example/manifest.json", ["name"] = "A", ["enabled"] = true, ["sort_order"] = 0 });
        var app = await SignedInAsync();
        app.Library.Toggle(Film, Now);
        await app.Sync.UseProfileAsync(new Profile { Index = 2, Name = "Kid", UsesPrimaryAddons = true });

        Assert.Empty(app.Library.Entries);
        Assert.Single(_server.Table("library", 1));
        Assert.Single(app.Addons.All);
        await Assert.ThrowsAsync<AddonException>(() => app.Addons.InstallAsync("https://c.example/manifest.json"));
        Assert.Null(await app.Sync.CheckPinAsync(new Profile { Index = 2 }, "1234"));
        Assert.Equal("Wrong PIN", await app.Sync.CheckPinAsync(new Profile { Index = 2 }, "0000"));
    }

    [Fact]
    public async Task Signing_out_removes_the_accounts_data_from_this_pc()
    {
        var app = await SignedInAsync();
        app.Library.Toggle(Film, Now);
        await app.Sync.SignOutAsync();
        Assert.Null(app.Account.Session);
        Assert.Empty(app.Library.Entries);
        Assert.Single(_server.Table("library", 1));
        Assert.Empty(Directory.GetFiles(Path.Combine(_folder, "accounts"), "*", SearchOption.AllDirectories));
    }

    [Fact]
    public async Task A_title_started_again_counts_as_in_progress()
    {
        _server.Table("watched", 1).Add(new JsonObject { ["content_id"] = "tt1", ["content_type"] = "movie", ["title"] = "Film", ["watched_at"] = 20260101000000 });
        _server.Table("progress", 1).Add(new JsonObject
        {
            ["content_id"] = "tt1", ["content_type"] = "movie", ["video_id"] = "tt1", ["position"] = 60_000, ["duration"] = Hour,
            ["last_watched"] = Now.AddDays(1).ToUnixTimeMilliseconds(), ["progress_key"] = "opaque",
        });
        var app = await SignedInAsync();
        var entry = Assert.Single(app.Progress.All);
        Assert.False(entry.Completed);
        Assert.Equal("opaque", entry.ServerKey);
    }

    [Fact]
    public async Task Self_hosted_servers_describe_themselves()
    {
        var found = await AccountServer.DiscoverAsync(_http, "own.example");
        Assert.Equal(_address with { OffersPassword = false }, found);
        await Assert.ThrowsAsync<AccountException>(() => AccountServer.DiscoverAsync(_http, "http://public.example"));
        await Assert.ThrowsAsync<AccountException>(() => AccountServer.DiscoverAsync(_http, "https://user:pass@own.example"));
        await Assert.ThrowsAsync<AccountException>(() => AccountServer.DiscoverAsync(_http, "a.example"));
    }

    private sealed class MemoryVault : MemoryVault<AccountSession>;
}

internal class MemoryVault<T> : IVault<T> where T : class
{
    private T? _value;
    public T? Load() => _value;
    public void Save(T? value) => _value = value;
}

internal sealed class FakeAccountServer : HttpMessageHandler
{
    private readonly Dictionary<string, List<JsonObject>> _tables = [];
    private int _issued;
    private string _access = "", _refresh = "";

    public bool Offline { get; set; }
    public string? FailPath { get; set; }
    public int Renewals { get; private set; }
    public Queue<string> PollAnswers { get; set; } = new();

    public void ExpireAccess() => _access = "expired";
    public void Revoke() => _access = _refresh = "revoked";

    public List<JsonObject> Table(string name, int profile) =>
        _tables.TryGetValue($"{name}/{profile}", out var rows) ? rows : _tables[$"{name}/{profile}"] = [];

    protected override async Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken ct)
    {
        await Task.Yield();
        if (Offline) throw new HttpRequestException("offline");
        var path = request.RequestUri!.AbsolutePath;
        var body = request.Content is null ? [] : JsonNode.Parse(await request.Content.ReadAsStringAsync(ct))!.AsObject();
        lock (_tables)
        {
            var response = Answer(request, path, body);
            response.RequestMessage = request;
            return response;
        }
    }

    private HttpResponseMessage Answer(HttpRequestMessage request, string path, JsonObject body)
    {
        if (path == FailPath) return Error(500, "broken");
        if (path == "/manifest.json") return Ok("""{"id":"f","name":"Fake","version":"1","resources":[],"types":[]}""");
        if (path == "/.well-known/nuvio" && request.RequestUri!.Host == "own.example")
            return Ok("""{"version":1,"service":"nuvio","self_hosted":true,"backend_url":"https://own.example/","publishable_key":"app-key","capabilities":{"tv_login":true}}""");
        if (!request.Headers.TryGetValues("apikey", out var keys)) return Error(404, "not found");
        Assert.Equal("app-key", keys.Single());
        var token = request.Headers.Authorization!.Parameter!;

        if (path == "/auth/v1/token")
        {
            if (request.RequestUri!.Query.Contains("refresh_token"))
            {
                if ((string)body["refresh_token"]! != _refresh || _refresh == "revoked") return Error(400, "refresh_token_not_found");
                Renewals++;
                return Tokens();
            }
            return (string)body["email"]! == "me@example.com" && (string)body["password"]! == "secret" ? Tokens() : Error(400, "invalid_credentials");
        }
        if (path == "/functions/v1/tv-logins-exchange") return Tokens();
        if (path.EndsWith("/start_device_login_session"))
            return Ok("""[{"device_code":"d","user_code":"abc123","verification_uri_complete":"https://own.example/link?c=1","poll_interval_seconds":3}]""");
        if (path.EndsWith("/poll_tv_login_session")) return Ok($$"""[{"status":"{{PollAnswers.Dequeue()}}"}]""");

        if (token != _access) return Error(401, "jwt expired");
        if (path == "/auth/v1/logout") return new HttpResponseMessage(HttpStatusCode.NoContent);
        if (path == "/rest/v1/addons") return Rows(Table("addons", int.Parse(request.RequestUri!.Query.Split("profile_id=eq.")[1].Split('&')[0])));

        var profile = body["p_profile_id"] is { } p ? (int)p : 0;
        switch (path["/rest/v1/rpc/".Length..])
        {
            case "sync_pull_profiles": return Ok("""[{"profile_index":1,"name":"Main"}]""");
            case "verify_profile_pin": return Ok((string)body["p_pin"]! == "1234" ? """[{"unlocked":true}]""" : """[{"unlocked":false,"message":"Wrong PIN"}]""");
            case "sync_pull_library": return Rows(Table("library", profile).Skip((int)body["p_offset"]!).Take((int)body["p_limit"]!));
            case "sync_pull_watched_items": return Rows((int)body["p_page"]! == 1 ? Table("watched", profile) : []);
            case "sync_pull_watch_progress": return Rows(Table("progress", profile));
            case "sync_push_addons":
                Table("addons", profile).Clear();
                Table("addons", profile).AddRange(Copy(body["p_addons"]!));
                return NoContent();
            case "sync_push_library_items": return Upsert("library", profile, body["p_items"]!, "content_id", "content_type");
            case "sync_push_watched_items": return Upsert("watched", profile, body["p_items"]!, "content_id", "season", "episode");
            case "sync_push_watch_progress": return Upsert("progress", profile, body["p_entries"]!, "progress_key");
            case "sync_delete_library_items": return Delete("library", profile, body["p_keys"]!, "content_id", "content_type");
            case "sync_delete_watched_items": return Delete("watched", profile, body["p_keys"]!, "content_id", "season", "episode");
            case "sync_delete_watch_progress":
                Table("progress", profile).RemoveAll(r => body["p_keys"]!.AsArray().Any(k => (string)k! == (string)r["progress_key"]!));
                return NoContent();
            default: return Error(404, path);
        }
    }

    private HttpResponseMessage Upsert(string table, int profile, JsonNode rows, params string[] key)
    {
        Delete(table, profile, rows, key);
        Table(table, profile).AddRange(Copy(rows));
        return NoContent();
    }

    private HttpResponseMessage Delete(string table, int profile, JsonNode keys, params string[] key)
    {
        Table(table, profile).RemoveAll(r => keys.AsArray().Any(k => key.All(f => JsonNode.DeepEquals(r[f], k![f]))));
        return NoContent();
    }

    private HttpResponseMessage Tokens()
    {
        (_access, _refresh) = ($"access-{++_issued}", $"refresh-{_issued}");
        return Ok($$$"""{"access_token":"{{{_access}}}","refresh_token":"{{{_refresh}}}","expires_in":3600,"user":{"id":"user-1","email":"me@example.com"}}""");
    }

    private static IEnumerable<JsonObject> Copy(JsonNode rows) => rows.AsArray().Select(r => r!.DeepClone().AsObject());
    private static HttpResponseMessage NoContent() => new(HttpStatusCode.NoContent);
    private static HttpResponseMessage Rows(IEnumerable<JsonObject> rows) => Ok(new JsonArray([.. rows.Select(r => r.DeepClone())]).ToJsonString());
    private static HttpResponseMessage Ok(string json) => new(HttpStatusCode.OK) { Content = new StringContent(json) };
    private static HttpResponseMessage Error(int status, string code) =>
        new((HttpStatusCode)status) { Content = new StringContent($$"""{"error_code":"{{code}}","msg":"{{code}}"}""") };
}
