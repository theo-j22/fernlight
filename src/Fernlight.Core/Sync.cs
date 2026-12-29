using System.Text.Json;
using System.Text.Json.Nodes;

namespace Fernlight.Core;

/// <summary>A change made on this PC that the account has not received yet.</summary>
/// <param name="Area">What it belongs to: library, progress, watched or addon.</param>
/// <param name="Value">The row to store, or null to delete it.</param>
public sealed record PendingChange(string Area, string Key, JsonObject? Value, JsonNode? DeleteKey);

/// <summary>
/// Keeps the stores and a Nuvio account in step. Changes made here are queued on disk and sent first. Then the
/// account's state replaces the local copy, so the account always decides and nothing is lost while offline.
/// </summary>
public sealed class SyncService
{
    private const int LibraryPage = 500, WatchedPage = 900, Batch = 200;
    private static readonly TimeSpan Soon = TimeSpan.FromSeconds(2), DuringPlayback = TimeSpan.FromSeconds(60);

    private readonly AccountClient _account;
    private readonly LibraryStore _library;
    private readonly ProgressStore _progress;
    private readonly AddonStore _addons;
    private readonly string _root;
    private readonly SemaphoreSlim _running = new(1, 1);
    private readonly Lock _gate = new();
    private JsonFile<List<PendingChange>>? _file;
    private List<PendingChange> _pending = [];
    private CancellationTokenSource? _timer;
    private DateTimeOffset _due = DateTimeOffset.MaxValue;

    public SyncService(string root, AccountClient account, LibraryStore library, ProgressStore progress, AddonStore addons)
    {
        (_root, _account, _library, _progress, _addons) = (root, account, library, progress, addons);
        library.Edited += OnLibrary;
        progress.Recorded += OnRecorded;
        progress.Removed += OnRemoved;
        addons.Edited += OnAddon;
        account.SessionLost += Close;
        if (account.Session is not null) OpenFolder();
    }

    /// <summary>Raised on any thread after <see cref="LastSync"/> or <see cref="Problem"/> changes.</summary>
    public event Action? StatusChanged;

    public DateTimeOffset? LastSync { get; private set; }
    public string? Problem { get; private set; }

    public bool HasPending
    {
        get { lock (_gate) return _pending.Count > 0; }
    }

    private string AccountFolder => Path.Combine(_root, "accounts", SafeName(_account.Session!.Server.Host), SafeName(_account.Session.UserId));

    public async Task<IReadOnlyList<Profile>> GetProfilesAsync(CancellationToken ct = default)
    {
        var profiles = Rows(await _account.CallAsync("sync_pull_profiles", ct: ct).ConfigureAwait(false))
            .Select(r => r.Deserialize(StoredJson.Default.Profile)!).OrderBy(p => p.Index).ToList();
        if (profiles.Count == 0) return [new Profile { Name = "Main" }];
        return profiles.Any(p => p.AvatarId is not null && string.IsNullOrEmpty(p.Picture)) ? await AddPicturesAsync(profiles, ct).ConfigureAwait(false) : profiles;
    }

    /// <summary>Profiles name a ready-made picture by id. The server's list says where each one is.</summary>
    private async Task<IReadOnlyList<Profile>> AddPicturesAsync(List<Profile> profiles, CancellationToken ct)
    {
        try
        {
            var paths = Rows(await _account.CallAsync("get_avatar_catalog", ct: ct).ConfigureAwait(false))
                .Where(r => Text(r, "id") is not null && Text(r, "storage_path") is not null)
                .GroupBy(r => Text(r, "id")!).ToDictionary(g => g.Key, g => Text(g.First(), "storage_path")!);
            return [.. profiles.Select(p => string.IsNullOrEmpty(p.Picture) && p.AvatarId is { } id && paths.TryGetValue(id, out var path)
                ? p with { Picture = path.StartsWith("http") ? path : $"{_account.Session!.Server.Url}/storage/v1/object/public/avatars/{path}" }
                : p)];
        }
        catch (Exception e) when (e is AccountException or InvalidOperationException)
        {
            // Initials do instead.
            return profiles;
        }
    }

    /// <summary>Returns null when the PIN is right, or the reason it was refused.</summary>
    public async Task<string?> CheckPinAsync(Profile profile, string pin, CancellationToken ct = default)
    {
        var row = Rows(await _account.CallAsync("verify_profile_pin",
            new JsonObject { ["p_profile_id"] = profile.Index, ["p_pin"] = pin }, ct).ConfigureAwait(false)).FirstOrDefault();
        return row?["unlocked"]?.GetValueKind() == JsonValueKind.True ? null : Text(row, "message") ?? "That PIN is not right.";
    }

    /// <summary>Switches the app to a profile of the signed-in account. What was on this PC before stays separate.</summary>
    public async Task UseProfileAsync(Profile profile)
    {
        if (HasPending) await SyncAsync().ConfigureAwait(false);
        await _running.WaitAsync().ConfigureAwait(false);
        try
        {
            _account.SelectProfile(profile);
            OpenFolder();
        }
        finally { _running.Release(); }
        await SyncAsync().ConfigureAwait(false);
    }

    public async Task SignOutAsync()
    {
        if (_account.Session is null) return;
        if (HasPending) await SyncAsync().ConfigureAwait(false);
        await _running.WaitAsync().ConfigureAwait(false);
        try
        {
            var folder = AccountFolder;
            await _account.SignOutAsync().ConfigureAwait(false);
            Close();
            // Unsent changes are kept and go out the next time this account signs in here.
            if (!Directory.Exists(folder)) return;
            foreach (var profile in Directory.GetDirectories(folder))
            {
                if (new JsonFile<List<PendingChange>>(Path.Combine(profile, "unsent.json")).Load().Count == 0) Directory.Delete(profile, recursive: true);
            }
        }
        finally { _running.Release(); }
    }

    /// <summary>Sends and fetches everything. Problems are reported in <see cref="Problem"/>, not thrown.</summary>
    public async Task SyncAsync()
    {
        if (_account.Session is null) return;
        await _running.WaitAsync().ConfigureAwait(false);
        try
        {
            if (_account.Session is not { } session) return;
            await PushAsync(session).ConfigureAwait(false);
            await PullAsync(session).ConfigureAwait(false);
            (LastSync, Problem) = (DateTimeOffset.Now, null);
        }
        catch (AccountException e) { Problem = e.Message; }
        catch (Exception e) when (e is JsonException or InvalidOperationException or FormatException)
        {
            Problem = "The account server sent something unexpected. Nothing was changed.";
        }
        finally { _running.Release(); }
        StatusChanged?.Invoke();
        if (_account.Session is not null) await DescribeAsync().ConfigureAwait(false);
    }

    /// <summary>Sends queued changes shortly, for example when playback stops.</summary>
    public void SendSoon()
    {
        if (HasPending) Schedule(Soon);
    }

    private void OpenFolder()
    {
        var session = _account.Session!;
        var folder = Path.Combine(AccountFolder, session.Profile.ToString());
        lock (_gate)
        {
            _file = new(Path.Combine(folder, "unsent.json"));
            _pending = _file.Load();
        }
        _library.Open(folder);
        _progress.Open(folder);
        _addons.Open(folder);
        _addons.LockedReason = session.AddonProfile == session.Profile ? null
            : "This profile uses the main profile's add-ons. Switch to the main profile to change them.";
        (LastSync, Problem) = (null, null);
        StatusChanged?.Invoke();
    }

    /// <summary>Goes back to what is stored on this PC only.</summary>
    private void Close()
    {
        lock (_gate)
        {
            _timer?.Cancel();
            (_file, _pending, _due) = (null, [], DateTimeOffset.MaxValue);
        }
        _library.Open(_root);
        _progress.Open(_root);
        _addons.Open(_root);
        (LastSync, Problem) = (null, null);
        StatusChanged?.Invoke();
    }

    // Changes made on this PC

    private void OnLibrary(LibraryEntry entry, bool added)
    {
        var item = entry.Item;
        var key = new JsonObject { ["content_id"] = item.Id, ["content_type"] = item.Type };
        Queue(new PendingChange("library", item.Key, added ? LibraryRow(entry) : null, key), Soon);
    }

    private void OnRecorded(ProgressEntry e)
    {
        if (e.Item.IsLoose) return;
        if (e.DurationMs > 0 || e.PositionMs > 0)
            Queue(new PendingChange("progress", e.Key, ProgressRow(e), ServerKey(e)), e.Completed ? Soon : DuringPlayback);
        if (e.Completed) Queue(new PendingChange("watched", e.Key, WatchedRow(e), WatchedKey(e)), Soon);
    }

    private void OnRemoved(ProgressEntry e)
    {
        if (e.Item.IsLoose) return;
        Queue(new PendingChange("progress", e.Key, null, ServerKey(e)), Soon);
        if (e.Completed) Queue(new PendingChange("watched", e.Key, null, WatchedKey(e)), Soon);
    }

    private void OnAddon(string url, InstalledAddon? addon) => Queue(new PendingChange("addon", url, addon is null ? null : new JsonObject
    {
        ["url"] = url, ["name"] = addon.DisplayName, ["enabled"] = addon.Enabled,
    }, null), Soon);

    private void Queue(PendingChange change, TimeSpan delay)
    {
        lock (_gate)
        {
            if (_file is null) return;
            // Only the latest change to a row matters.
            _pending.RemoveAll(p => p.Area == change.Area && p.Key == change.Key);
            _pending.Add(change);
            _file.Save(_pending);
        }
        Schedule(delay);
    }

    private void Schedule(TimeSpan delay)
    {
        CancellationToken token;
        lock (_gate)
        {
            // An earlier appointment covers this change too.
            var due = DateTimeOffset.Now + delay;
            if (_due <= due) return;
            _timer?.Cancel();
            _timer = new CancellationTokenSource();
            (_due, token) = (due, _timer.Token);
        }
        _ = Task.Run(async () =>
        {
            try { await Task.Delay(delay, token).ConfigureAwait(false); }
            catch (OperationCanceledException) { return; }
            lock (_gate)
            {
                if (token.IsCancellationRequested) return;
                _due = DateTimeOffset.MaxValue;
            }
            await SendAsync().ConfigureAwait(false);
        }, CancellationToken.None);
    }

    private async Task SendAsync()
    {
        await _running.WaitAsync().ConfigureAwait(false);
        try
        {
            if (_account.Session is not { } session) return;
            await PushAsync(session).ConfigureAwait(false);
            Problem = null;
        }
        catch (AccountException e) { Problem = e.Message; }
        finally { _running.Release(); }
        StatusChanged?.Invoke();
    }

    private async Task PushAsync(AccountSession session)
    {
        List<PendingChange> work;
        lock (_gate) work = [.. _pending];

        foreach (var (area, put, delete, list) in ((string, string, string, string)[])
        [
            ("library", "sync_push_library_items", "sync_delete_library_items", "p_items"),
            ("progress", "sync_push_watch_progress", "sync_delete_watch_progress", "p_entries"),
            ("watched", "sync_push_watched_items", "sync_delete_watched_items", "p_items"),
        ])
        {
            foreach (var batch in work.Where(c => c.Area == area && c.Value is not null).Chunk(Batch))
            {
                await _account.CallAsync(put, Arguments(session.Profile, list, batch.Select(c => c.Value))).ConfigureAwait(false);
                Done(batch);
            }
            foreach (var batch in work.Where(c => c.Area == area && c.Value is null).Chunk(Batch))
            {
                await _account.CallAsync(delete, Arguments(session.Profile, "p_keys", batch.Select(c => c.DeleteKey))).ConfigureAwait(false);
                Done(batch);
            }
        }

        var addons = work.Where(c => c.Area == "addon").ToList();
        if (addons.Count == 0) return;

        // The server only accepts the whole list, so the changes are applied to its current one. Sending this PC's
        // copy instead could undo what another device did in the meantime.
        var rows = await GetAddonRowsAsync(session.AddonProfile).ConfigureAwait(false);
        foreach (var change in addons)
        {
            var index = rows.FindIndex(r => AddonUrls.NormalizeManifestUrl(Text(r, "url")) == change.Key);
            if (change.Value is null) { if (index >= 0) rows.RemoveAt(index); }
            else if (index < 0) rows.Add((JsonObject)change.Value.DeepClone());
            else rows[index]["enabled"] = change.Value["enabled"]!.DeepClone();
        }
        var next = rows.Select((r, i) => (JsonNode)new JsonObject
        {
            ["url"] = Text(r, "url"), ["name"] = Text(r, "name") ?? "", ["enabled"] = Flag(r, "enabled", true), ["sort_order"] = i,
        });
        await _account.CallAsync("sync_push_addons", Arguments(session.AddonProfile, "p_addons", next)).ConfigureAwait(false);
        Done(addons);
    }

    /// <summary>Clears what was sent, unless the same row changed again in the meantime.</summary>
    private void Done(IEnumerable<PendingChange> sent)
    {
        lock (_gate)
        {
            foreach (var change in sent) _pending.RemoveAll(p => ReferenceEquals(p, change));
            _file?.Save(_pending);
        }
    }

    // The account's state

    private async Task PullAsync(AccountSession session)
    {
        var library = await PagesAsync("sync_pull_library", LibraryPage,
            page => new JsonObject { ["p_limit"] = LibraryPage, ["p_offset"] = page * LibraryPage }, session.Profile).ConfigureAwait(false);
        var watched = await PagesAsync("sync_pull_watched_items", WatchedPage,
            page => new JsonObject { ["p_page"] = page + 1, ["p_page_size"] = WatchedPage }, session.Profile).ConfigureAwait(false);
        var progress = Rows(await _account.CallAsync("sync_pull_watch_progress", new JsonObject { ["p_profile_id"] = session.Profile }).ConfigureAwait(false));
        var addons = await GetAddonRowsAsync(session.AddonProfile).ConfigureAwait(false);

        var entries = library.Select(ReadLibrary).OfType<LibraryEntry>().ToList();
        var history = Merge(progress, watched, entries);
        if (_account.Session?.UserId != session.UserId) return;

        // A change made while the answers were on their way is newer than they are. Leave that area for the next sync.
        if (!IsPending("library")) _library.Replace(entries);
        if (!IsPending("progress") && !IsPending("watched")) _progress.Replace([.. history, .. _progress.YouTubeHistory()]); // The account does not have those.
        if (!IsPending("addon"))
        {
            await _addons.ReplaceAsync([.. addons
                .Select(r => (Url: AddonUrls.NormalizeManifestUrl(Text(r, "url")), Row: r))
                .Where(a => a.Url is not null)
                .Select(a => new InstalledAddon(a.Url!, Flag(a.Row, "enabled", true)) { CustomName = Text(a.Row, "name") })]).ConfigureAwait(false);
        }
    }

    private bool IsPending(string area)
    {
        lock (_gate) return _pending.Any(p => p.Area == area);
    }

    private async Task<List<JsonObject>> GetAddonRowsAsync(int profile) =>
        [.. Rows(await _account.GetAsync($"/rest/v1/addons?select=url,name,enabled,sort_order&profile_id=eq.{profile}&order=sort_order.asc").ConfigureAwait(false))
            .Where(r => Text(r, "url") is not null)];

    private async Task<List<JsonObject>> PagesAsync(string procedure, int size, Func<int, JsonObject> arguments, int profile)
    {
        List<JsonObject> all = [];
        for (var page = 0; ; page++)
        {
            var call = arguments(page);
            call["p_profile_id"] = profile;
            var rows = Rows(await _account.CallAsync(procedure, call).ConfigureAwait(false));
            all.AddRange(rows);
            if (rows.Count < size) return all;
        }
    }

    /// <summary>The server keeps positions and watched marks apart. Here one entry per episode holds both.</summary>
    private List<ProgressEntry> Merge(List<JsonObject> progress, List<JsonObject> watched, List<LibraryEntry> library)
    {
        // Rows carry ids but no artwork, so names come from the library and from what this PC already knew.
        var known = _progress.All.Select(e => e.Item).Concat(library.Select(e => e.Item with { Description = null }))
            .Where(i => i.Name.Length > 0).GroupBy(i => i.Id).ToDictionary(g => g.Key, g => g.First());
        var titles = _progress.All.Where(e => e.EpisodeTitle is not null).GroupBy(e => e.Key).ToDictionary(g => g.Key, g => g.First().EpisodeTitle);
        MediaItem Item(JsonObject row) => known.GetValueOrDefault(Text(row, "content_id")!) ??
            new MediaItem { Id = Text(row, "content_id")!, Type = Text(row, "content_type") ?? "movie", Name = Text(row, "title") ?? "" };

        Dictionary<string, ProgressEntry> result = [];
        foreach (var row in progress.Where(r => Text(r, "content_id") is not null))
        {
            var (position, duration) = (Number(row, "position") ?? 0, Number(row, "duration") ?? 0);
            var entry = new ProgressEntry
            {
                Item = Item(row),
                VideoId = Text(row, "video_id") ?? Text(row, "content_id")!,
                Season = (int?)Number(row, "season"),
                Number = (int?)Number(row, "episode"),
                PositionMs = position,
                DurationMs = duration,
                Completed = ProgressRules.IsComplete(position, duration, ended: false),
                UpdatedAt = Time(Number(row, "last_watched")),
                ServerKey = Text(row, "progress_key"),
            };
            entry = entry with { EpisodeTitle = titles.GetValueOrDefault(entry.Key) };
            if (!result.TryGetValue(entry.Key, out var other) || other.UpdatedAt < entry.UpdatedAt) result[entry.Key] = entry;
        }
        foreach (var row in watched.Where(r => Text(r, "content_id") is not null))
        {
            var id = Text(row, "content_id")!;
            var (season, number) = ((int?)Number(row, "season"), (int?)Number(row, "episode"));
            var entry = new ProgressEntry
            {
                Item = Item(row),
                VideoId = season is null || number is null ? id : $"{id}:{season}:{number}",
                Season = season,
                Number = number,
                Completed = true,
                UpdatedAt = Time(Number(row, "watched_at")),
            };
            entry = entry with { EpisodeTitle = titles.GetValueOrDefault(entry.Key) };
            if (!result.TryGetValue(entry.Key, out var position)) result[entry.Key] = entry;
            // Started again after finishing it: the newer position wins.
            else if (position.Completed || position.UpdatedAt <= entry.UpdatedAt) result[entry.Key] = position with { Completed = true };
        }
        return [.. result.Values];
    }

    /// <summary>Looks up titles in Continue watching that arrived without a name.</summary>
    private async Task DescribeAsync()
    {
        var unnamed = _progress.All.Where(e => e.Item.Name.Length == 0 && !e.Completed)
            .OrderByDescending(e => e.UpdatedAt).DistinctBy(e => e.Item.Id).Take(ProgressRules.ContinueWatchingLimit).ToList();
        if (unnamed.Count == 0) return;
        await _addons.EnsureLoadedAsync().ConfigureAwait(false);
        foreach (var entry in unnamed)
        {
            try
            {
                if (await _addons.GetDetailsAsync(entry.Item).ConfigureAwait(false) is { } details)
                    _progress.Describe(details.Item with { Id = entry.Item.Id, Type = entry.Item.Type });
            }
            catch (AddonException)
            {
                // It stays out of Continue watching until an add-on knows it.
            }
        }
    }

    // Rows

    private static JsonObject Arguments(int profile, string name, IEnumerable<JsonNode?> rows) =>
        new() { ["p_profile_id"] = profile, [name] = new JsonArray([.. rows.Select(r => r?.DeepClone())]) };

    private static JsonObject LibraryRow(LibraryEntry entry) => new()
    {
        ["content_id"] = entry.Item.Id,
        ["content_type"] = entry.Item.Type,
        ["name"] = entry.Item.Name,
        ["poster"] = entry.Item.Poster,
        ["poster_shape"] = entry.Item.Shape.ToString().ToUpperInvariant(),
        ["background"] = entry.Item.Background,
        ["logo"] = null,
        ["description"] = entry.Item.Description,
        ["release_info"] = entry.Item.ReleaseInfo,
        ["imdb_rating"] = double.TryParse(entry.Item.Rating, System.Globalization.CultureInfo.InvariantCulture, out var rating) ? rating : null,
        ["genres"] = new JsonArray(),
        ["addon_base_url"] = null,
        ["added_at"] = entry.SavedAt.ToUnixTimeMilliseconds(),
        ["status"] = entry.Status is { } status ? LibraryLists.WireName(status) : null,
        ["status_updated_at"] = entry.StatusAt?.ToUnixTimeMilliseconds(),
    };

    private static LibraryEntry? ReadLibrary(JsonObject row) => Text(row, "content_id") is not { } id ? null : new LibraryEntry(new MediaItem
    {
        Id = id,
        Type = Text(row, "content_type") ?? "movie",
        Name = Text(row, "name") ?? id,
        Poster = Text(row, "poster"),
        Background = Text(row, "background"),
        Description = Text(row, "description"),
        ReleaseInfo = Text(row, "release_info"),
        Rating = row["imdb_rating"] is JsonValue v && v.TryGetValue<double>(out var rating)
            ? rating.ToString("0.0", System.Globalization.CultureInfo.InvariantCulture) : null,
        Shape = Enum.TryParse<ArtworkShape>(Text(row, "poster_shape"), ignoreCase: true, out var shape) ? shape : ArtworkShape.Poster,
    }, Time(Number(row, "added_at")))
    {
        Status = LibraryLists.FromWire(Text(row, "status")),
        StatusAt = Number(row, "status_updated_at") is > 0 and var changed ? Time(changed) : null,
    };

    private static JsonObject ProgressRow(ProgressEntry e) => new()
    {
        ["content_id"] = e.Item.Id,
        ["content_type"] = e.Item.Type,
        ["video_id"] = e.VideoId,
        ["season"] = e.Season,
        ["episode"] = e.Number,
        ["position"] = e.PositionMs,
        ["duration"] = e.DurationMs,
        ["last_watched"] = e.UpdatedAt.ToUnixTimeMilliseconds(),
        ["progress_key"] = ServerKey(e),
    };

    private static string ServerKey(ProgressEntry e) =>
        e.ServerKey ?? (e.Season is null || e.Number is null ? e.Item.Id : $"{e.Item.Id}_s{e.Season}e{e.Number}");

    private static JsonObject WatchedRow(ProgressEntry e) => new()
    {
        ["content_id"] = e.Item.Id,
        ["content_type"] = e.Item.Type,
        ["title"] = e.Item.Name,
        ["season"] = e.Season,
        ["episode"] = e.Number,
        ["watched_at"] = e.UpdatedAt.ToUnixTimeMilliseconds(),
    };

    private static JsonObject WatchedKey(ProgressEntry e) => new() { ["content_id"] = e.Item.Id, ["season"] = e.Season, ["episode"] = e.Number };

    private static List<JsonObject> Rows(JsonNode? node) => node switch
    {
        JsonArray list => [.. list.OfType<JsonObject>()],
        JsonObject one => [one],
        null => [],
        _ => throw new FormatException("Expected rows."),
    };

    private static string? Text(JsonNode? row, string name) =>
        row is JsonObject o && o[name] is JsonValue v && v.TryGetValue<string>(out var text) && text.Length > 0 ? text : null;

    private static long? Number(JsonObject row, string name) =>
        row[name] is JsonValue v ? v.TryGetValue<long>(out var whole) ? whole : v.TryGetValue<double>(out var real) ? (long)real : null : null;

    private static bool Flag(JsonObject row, string name, bool fallback) =>
        row[name] is JsonValue v && v.TryGetValue<bool>(out var value) ? value : fallback;

    /// <summary>Reads milliseconds since 1970. Some older rows hold the digits of a date instead, such as 20260131203000.</summary>
    private static DateTimeOffset Time(long? value)
    {
        if (value is not > 0) return DateTimeOffset.UnixEpoch;
        if (value > 19_000_000_000_000 && DateTimeOffset.TryParseExact(value.ToString(), "yyyyMMddHHmmss",
                System.Globalization.CultureInfo.InvariantCulture, System.Globalization.DateTimeStyles.AssumeUniversal, out var date)) return date;
        return DateTimeOffset.FromUnixTimeMilliseconds(Math.Min(value.Value, DateTimeOffset.MaxValue.ToUnixTimeMilliseconds()));
    }

    private static string SafeName(string text) => string.Concat(text.Select(c => char.IsAsciiLetterOrDigit(c) || c is '-' or '.' ? c : '_')).Trim('.');
}
