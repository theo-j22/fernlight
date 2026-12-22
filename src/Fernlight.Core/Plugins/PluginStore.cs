using System.Security.Cryptography;
using System.Text;
using System.Text.Json;

namespace Fernlight.Core;

/// <summary>One plugin of a collection.</summary>
public sealed record Plugin
{
    public required string Id { get; init; }
    public required string Name { get; init; }
    public string Description { get; set; } = "";
    public string Version { get; set; } = "";
    public string Address { get; set; } = "";
    public IReadOnlyList<string> Types { get; set; } = [];
    public bool IsOn { get; set; } = true;
    /// <summary>Its author has switched it off, for example because the site is gone.</summary>
    public bool IsRetired { get; init; }
    public IReadOnlyList<string> Languages { get; set; } = [];

    public bool Supports(string type) => Types.Any(t => Kind(t) == Kind(type));

    internal static string Kind(string type) => type.ToLowerInvariant() is "series" or "show" or "other" or "tv" ? "tv" : type.ToLowerInvariant();
}

/// <summary>An address that offers plugins.</summary>
public sealed record PluginCollection
{
    public required string Address { get; init; }
    public string Name { get; set; } = "";
    public string Description { get; set; } = "";
    public bool FromAccount { get; init; }
    public DateTimeOffset ReadAt { get; init; }
    public string? Problem { get; init; }
    public IReadOnlyList<Plugin> Plugins { get; set; } = [];
}

/// <summary>The plugins of one profile.</summary>
public sealed record PluginState
{
    public bool IsOn { get; set; } = true;
    public IReadOnlyList<PluginCollection> Collections { get; set; } = [];
}

/// <summary>
/// Plugins for Nuvio, which look for sources on websites. Those of the account are used and never changed there. The ones
/// added here stay on this PC.
/// </summary>
/// <param name="owner">Whose plugins these are: every profile has its own.</param>
/// <param name="tmdbId">Finds a title's number at TMDB, which is how plugins know titles.</param>
public sealed class PluginStore(string folder, HttpClient http, AccountClient account, PluginRuntime runtime, Func<string> owner, Func<MediaItem, CancellationToken, Task<string?>> tmdbId, TimeProvider? time = null)
{
    private static readonly TimeSpan Fresh = TimeSpan.FromHours(6), Interval = TimeSpan.FromMinutes(5);
    private const int MaxPlugins = 200, MaxCode = 4 * 1024 * 1024;
    private const string Platform = "windows";

    private readonly TimeProvider _time = time ?? TimeProvider.System;
    private readonly JsonFile<Dictionary<string, PluginState>> _file = new(Path.Combine(folder, "plugins.json"));
    private readonly string _codeFolder = Path.Combine(folder, "plugins");
    private readonly SemaphoreSlim _reading = new(1, 1);
    private readonly Lock _gate = new();
    private Dictionary<string, PluginState>? _states;
    private (string Owner, DateTimeOffset At) _pulled;

    /// <summary>Raised on any thread.</summary>
    public event Action? Changed;

    /// <summary>Why the account's plugins could not be read, or null.</summary>
    public string? Problem { get; private set; }

    public PluginState Current
    {
        get { lock (_gate) return States.GetValueOrDefault(owner()) ?? new PluginState(); }
    }

    private Dictionary<string, PluginState> States => _states ??= _file.Load();

    private void Update(string whose, Func<PluginState, PluginState> change)
    {
        lock (_gate)
        {
            var next = change(States.GetValueOrDefault(whose) ?? new PluginState());
            _states = new(States) { [whose] = next };
            _file.Save(_states);
        }
        Changed?.Invoke();
    }

    public void SetOn(bool on) => Update(owner(), s => s with { IsOn = on });

    public void SetOn(string address, string plugin, bool on) => Update(owner(), s => s with
    {
        Collections = [.. s.Collections.Select(c => c.Address != address ? c : c with { Plugins = [.. c.Plugins.Select(p => p.Id == plugin ? p with { IsOn = on } : p)] })],
    });

    /// <exception cref="SourceException"/>
    public async Task<PluginCollection> AddAsync(string input, CancellationToken ct = default)
    {
        var address = AddonUrls.NormalizeManifestUrl(input) ?? throw new SourceException("That is not a web address.");
        var whose = owner();
        if (Current.Collections.Any(c => c.Address == address)) throw new SourceException("Those plugins are already here.");
        var collection = await ReadAsync(new PluginCollection { Address = address }, ct).ConfigureAwait(false);
        Update(whose, s => s with { Collections = [.. s.Collections.Where(c => c.Address != address), collection] });
        return collection;
    }

    public void Remove(string address) => Update(owner(), s => s with { Collections = [.. s.Collections.Where(c => c.Address != address || c.FromAccount)] });

    /// <summary>Fetches the account's list, and any collection that has not been read for a while. Problems stay with the collection.</summary>
    /// <param name="now">Reads everything again.</param>
    public async Task RefreshAsync(bool now = false, CancellationToken ct = default)
    {
        await _reading.WaitAsync(ct).ConfigureAwait(false);
        try
        {
            var whose = owner();
            if (account.Session is { } session && (now || _pulled.Owner != whose || _time.GetUtcNow() - _pulled.At >= Interval))
            {
                try
                {
                    var rows = await account.GetAsync($"/rest/v1/plugins?select=url,enabled,sort_order&profile_id=eq.{session.PluginProfile ?? session.Profile}&order=sort_order.asc", ct).ConfigureAwait(false);
                    var addresses = ConnectionService.Rows(rows).Select(r => AddonUrls.NormalizeManifestUrl(r.Text("url"))).OfType<string>().Distinct().ToList();
                    if (owner() != whose) return; // The user has switched profiles meanwhile.
                    _pulled = (whose, _time.GetUtcNow());
                    Merge(whose, addresses);
                    Report(null);
                }
                // What is known already will do.
                catch (AccountException e) { Report($"The plugins of your Nuvio profile could not be read. {e.Message}"); }
                catch (Exception e) when (e is JsonException or InvalidOperationException) { Report("The plugins of your Nuvio profile could not be read."); }
            }
            PluginState state;
            lock (_gate) state = States.GetValueOrDefault(whose) ?? new PluginState();
            if (!state.IsOn && !now) return;
            foreach (var known in state.Collections.Where(c => now || _time.GetUtcNow() - c.ReadAt >= Fresh || c.Plugins.Any(p => !File.Exists(CodeFile(c.Address, p.Id)))))
            {
                PluginCollection read;
                try { read = await ReadAsync(known, ct).ConfigureAwait(false); }
                catch (SourceException e) { read = known with { Problem = e.Message }; }
                Update(whose, s => s with { Collections = [.. s.Collections.Select(c => c.Address == known.Address ? Keep(c, read) : c)] });
            }
        }
        finally { _reading.Release(); }

        // The user may have switched a plugin while it was read again.
        static PluginCollection Keep(PluginCollection present, PluginCollection read) => read with
        {
            FromAccount = present.FromAccount,
            Plugins = [.. read.Plugins.Select(p => present.Plugins.FirstOrDefault(o => o.Id == p.Id) is { } old ? p with { IsOn = old.IsOn } : p)],
        };
    }

    private void Report(string? problem)
    {
        if (Problem == problem) return;
        Problem = problem;
        Changed?.Invoke();
    }

    private void Merge(string whose, List<string> addresses)
    {
        PluginState state;
        lock (_gate) state = States.GetValueOrDefault(whose) ?? new PluginState();
        List<PluginCollection> next =
        [
            .. addresses.Select(a => (state.Collections.FirstOrDefault(c => c.Address == a) ?? new PluginCollection { Address = a, Name = new Uri(a).Host }) with { FromAccount = true }),
            .. state.Collections.Where(c => !c.FromAccount && !addresses.Contains(c.Address)),
        ];
        if (!next.Select(c => (c.Address, c.FromAccount)).SequenceEqual(state.Collections.Select(c => (c.Address, c.FromAccount)))) Update(whose, s => s with { Collections = next });
    }

    private async Task<PluginCollection> ReadAsync(PluginCollection known, CancellationToken ct)
    {
        var manifest = Manifest(await GetAsync(known.Address, ct).ConfigureAwait(false), known.Address);
        var plugins = await Task.WhenAll(manifest.Plugins.Select(async p =>
        {
            try
            {
                var code = await GetAsync(p.Address, ct).ConfigureAwait(false);
                if (code.Length > MaxCode) return null;
                Directory.CreateDirectory(_codeFolder);
                var file = CodeFile(known.Address, p.Id);
                await File.WriteAllTextAsync(file + ".tmp", code, ct).ConfigureAwait(false);
                File.Move(file + ".tmp", file, overwrite: true);
            }
            // An older copy still works.
            catch (Exception e) when (e is SourceException or IOException or UnauthorizedAccessException) { if (!File.Exists(CodeFile(known.Address, p.Id))) return null; }
            return known.Plugins.FirstOrDefault(o => o.Id == p.Id) is { } old ? p with { IsOn = old.IsOn } : p;
        })).ConfigureAwait(false);
        return manifest with { FromAccount = known.FromAccount, ReadAt = _time.GetUtcNow(), Plugins = [.. plugins.OfType<Plugin>()] };
    }

    private async Task<string> GetAsync(string address, CancellationToken ct)
    {
        try
        {
            using var response = await http.GetAsync(address, ct).ConfigureAwait(false);
            if (!response.IsSuccessStatusCode) throw new SourceException($"The plugin address answered with error {(int)response.StatusCode}.");
            return await response.Content.ReadAsStringAsync(ct).ConfigureAwait(false);
        }
        catch (Exception e) when (e is HttpRequestException or InvalidOperationException) { throw new SourceException("The plugin address could not be reached."); }
        catch (OperationCanceledException) when (!ct.IsCancellationRequested) { throw new SourceException("The plugin address took too long to answer."); }
    }

    internal static PluginCollection Manifest(string json, string address)
    {
        JsonElement root;
        try
        {
            using var document = JsonDocument.Parse(json);
            root = document.RootElement.Clone();
        }
        catch (JsonException) { throw new SourceException("There is no list of plugins at that address."); }
        if (root.Text("name") is not { } name || !root.List("scrapers").Any())
            throw new SourceException(root.At("resources").ValueKind == JsonValueKind.Array ? "That is an add-on, not a list of plugins. Install it on the Add-ons page." : "There is no list of plugins at that address.");
        var start = new Uri(address);
        return new PluginCollection
        {
            Address = address, Name = name, Description = root.Text("description") ?? "",
            Plugins = [.. root.List("scrapers").Where(IsForWindows).Select(s => Read(s, start)).OfType<Plugin>().DistinctBy(p => p.Id).Take(MaxPlugins)],
        };
    }

    private static Plugin? Read(JsonElement s, Uri start)
    {
        if (s.Text("id") is not { } id || s.Text("filename") is not { } file) return null;
        // A leading slash means the collection's own folder here, not the top of the site.
        if (!Uri.TryCreate(start, file.Contains("://") ? file : "./" + file.TrimStart('/'), out var address) || address.Scheme is not ("http" or "https")) return null;
        var types = Words(s, "supportedTypes");
        return new Plugin
        {
            Id = id, Name = s.Text("name") ?? id, Description = s.Text("description") ?? "", Version = s.Text("version") ?? "", Address = address.AbsoluteUri,
            Types = types.Count > 0 ? types : ["movie", "tv"], IsRetired = s.At("enabled").ValueKind == JsonValueKind.False, Languages = Words(s, "contentLanguage"),
        };
    }

    private static bool IsForWindows(JsonElement s)
    {
        var only = Words(s, "supportedPlatforms");
        // Nuvio's desktop app counts as "desktop" too.
        return (only.Count == 0 || only.Any(IsThis)) && !Words(s, "disabledPlatforms").Any(IsThis);
        static bool IsThis(string platform) => platform.ToLowerInvariant() is Platform or "desktop";
    }

    private static List<string> Words(JsonElement s, string name) =>
        [.. s.List(name).Where(v => v.ValueKind == JsonValueKind.String).Select(v => v.GetString()!).Where(v => v.Length > 0)];

    private string CodeFile(string address, string id) =>
        Path.Combine(_codeFolder, Convert.ToHexStringLower(SHA256.HashData(Encoding.UTF8.GetBytes($"{address}\n{id}")))[..32] + ".js");

    /// <summary>Everyone who may find sources for a film or episode.</summary>
    public IReadOnlyList<SourceProvider> SourcesFor(PlaybackTarget target)
    {
        if (target.Item.Type is not ("movie" or "series") || Current is not { IsOn: true } state) return [];
        // All of them need the same answer.
        var gate = new Lock();
        Task<string>? asking = null;
        return
        [
            .. from collection in state.Collections
               from plugin in collection.Plugins
               where plugin is { IsOn: true, IsRetired: false } && plugin.Supports(target.Item.Type)
               select new SourceProvider(plugin.Name, ct => AskAsync(collection, plugin, ct)) { IsPlugin = true },
        ];

        async Task<IReadOnlyList<StreamSource>> AskAsync(PluginCollection collection, Plugin plugin, CancellationToken ct)
        {
            string code;
            try { code = await File.ReadAllTextAsync(CodeFile(collection.Address, plugin.Id), ct).ConfigureAwait(false); }
            catch (Exception e) when (e is IOException or UnauthorizedAccessException) { throw new SourceException("The plugin is not on this PC. Refresh the plugins."); }
            Task<string> id;
            lock (gate) id = asking ??= IdAsync(ct);
            var question = new PluginQuestion(await id.WaitAsync(ct).ConfigureAwait(false), TypeFor(plugin, target), target.Episode?.Season, target.Episode?.Number);
            var answer = await runtime.RunAsync(plugin.Id, code, question, ct).ConfigureAwait(false);
            try { return AddonParser.PluginSources(answer, plugin.Name); }
            catch (JsonException) { throw new SourceException("The plugin sent something unexpected."); }
        }

        async Task<string> IdAsync(CancellationToken ct)
        {
            var parts = target.Item.Id.Split(':');
            if (parts is ["tmdb", { Length: > 0 } known, ..]) return known;
            // Some plugins can also work with the IMDb id.
            return await tmdbId(target.Item, ct).ConfigureAwait(false) ?? parts[0];
        }
    }

    /// <summary>TMDB says "tv". Plugins that speak of "series" want to hear that for an episode.</summary>
    private static string TypeFor(Plugin plugin, PlaybackTarget target) =>
        target.Item.Type == "movie" ? "movie" : target.Episode is not null && plugin.Types.Any(t => t.Equals("series", StringComparison.OrdinalIgnoreCase)) ? "series" : "tv";
}
