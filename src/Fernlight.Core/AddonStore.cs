namespace Fernlight.Core;

/// <summary>Someone who may have sources for a video.</summary>
public sealed record SourceProvider(string Name, Func<CancellationToken, Task<IReadOnlyList<StreamSource>>> LoadAsync)
{
    /// <summary>One of many, and failing often is part of its work.</summary>
    public bool IsPlugin { get; init; }
}

/// <summary>Installed add-ons and the questions the app asks of all of them together.</summary>
public sealed class AddonStore
{
    private readonly AddonClient _client;
    private readonly Lock _gate = new();
    private JsonFile<List<InstalledAddon>> _file = null!;
    private List<InstalledAddon> _addons = [];
    private Task? _loading;

    public AddonStore(string folder, AddonClient client)
    {
        _client = client;
        Open(folder);
    }

    public event Action? Changed;

    /// <summary>The user installed or switched an add-on (its new state) or removed it (null).</summary>
    public event Action<string, InstalledAddon?>? Edited;

    /// <summary>Why add-ons cannot be changed here, or null if they can.</summary>
    public string? LockedReason { get; set; }

    /// <summary>Switches to the add-ons in another folder.</summary>
    public void Open(string folder)
    {
        lock (_gate)
        {
            _file = new(Path.Combine(folder, "addons.json"));
            _addons = _file.Load();
            _loading = null;
            LockedReason = null;
        }
        Changed?.Invoke();
    }

    /// <summary>Takes over the list from an account, keeping manifests that are already loaded.</summary>
    public async Task ReplaceAsync(IReadOnlyList<InstalledAddon> addons)
    {
        lock (_gate)
        {
            var known = _addons.ToDictionary(a => a.ManifestUrl);
            var next = addons.DistinctBy(a => a.ManifestUrl)
                .Select(a => known.TryGetValue(a.ManifestUrl, out var old) ? a with { Manifest = old.Manifest, Error = old.Error } : a).ToList();
            if (next.SequenceEqual(_addons)) return;
            _addons = next;
            _file.Save(_addons);
        }
        await ReloadAsync(a => a.Manifest is null).ConfigureAwait(false);
    }

    public IReadOnlyList<InstalledAddon> All
    {
        get { lock (_gate) return [.. _addons]; }
    }

    private IEnumerable<InstalledAddon> Active => All.Where(a => a is { Enabled: true, Manifest: not null });

    /// <summary>Loads every manifest once. Later calls wait for the same work.</summary>
    public Task EnsureLoadedAsync()
    {
        lock (_gate) return _loading ??= ReloadAsync(a => a.Manifest is null);
    }

    public Task ReloadAsync() => ReloadAsync(_ => true);

    private async Task ReloadAsync(Func<InstalledAddon, bool> which)
    {
        await Task.WhenAll(All.Where(which).Select(async addon =>
        {
            InstalledAddon result;
            try { result = addon with { Manifest = await _client.GetManifestAsync(addon.ManifestUrl).ConfigureAwait(false), Error = null }; }
            catch (AddonException e) { result = addon with { Error = e.Message }; }
            Replace(addon.ManifestUrl, a => a with { Manifest = result.Manifest, Error = result.Error });
        })).ConfigureAwait(false);
        Changed?.Invoke();
    }

    public async Task<InstalledAddon> InstallAsync(string input, CancellationToken ct = default)
    {
        if (LockedReason is { } reason) throw new AddonException(reason);
        var url = AddonUrls.NormalizeManifestUrl(input) ?? throw new AddonException("That is not a web address.");
        if (All.Any(a => a.ManifestUrl == url)) throw new AddonException("That add-on is already installed.");

        var manifest = await _client.GetManifestAsync(url, ct).ConfigureAwait(false);
        if (manifest.ConfigurationRequired)
            throw new AddonException($"{manifest.Name} has to be configured on its website first. Paste the address it gives you afterwards.");

        var addon = new InstalledAddon(url) { Manifest = manifest };
        lock (_gate)
        {
            if (_addons.Any(a => a.ManifestUrl == url)) throw new AddonException("That add-on is already installed.");
            _addons = [.. _addons, addon];
            _file.Save(_addons);
        }
        Edited?.Invoke(url, addon);
        Changed?.Invoke();
        return addon;
    }

    public void Remove(string manifestUrl)
    {
        if (LockedReason is not null) return;
        lock (_gate)
        {
            _addons = [.. _addons.Where(a => a.ManifestUrl != manifestUrl)];
            _file.Save(_addons);
        }
        Edited?.Invoke(manifestUrl, null);
        Changed?.Invoke();
    }

    public void SetEnabled(string manifestUrl, bool enabled)
    {
        if (LockedReason is not null) return;
        if (All.FirstOrDefault(a => a.ManifestUrl == manifestUrl) is not { } addon || addon.Enabled == enabled) return;
        Replace(manifestUrl, a => a with { Enabled = enabled });
        lock (_gate) _file.Save(_addons);
        Edited?.Invoke(manifestUrl, addon with { Enabled = enabled });
        Changed?.Invoke();
    }

    public IReadOnlyList<CatalogRef> HomeCatalogs() => Catalogs(c => c.IsBrowsable);

    public IReadOnlyList<CatalogRef> SearchCatalogs() => Catalogs(c => c.IsSearchable);

    /// <summary>The first catalogue that lists one of these genres, trying the title's main genre first.</summary>
    public (CatalogRef Catalog, string Genre)? GenreCatalog(string type, IReadOnlyList<string> genres)
    {
        var catalogs = Catalogs(c => c.Type == type);
        foreach (var genre in genres)
            foreach (var catalog in catalogs)
                if (catalog.Catalog.MatchGenre(genre) is { } match) return (catalog, match);
        return null;
    }

    /// <summary>The catalogue a folder names. Another add-on may have the same one, for example after a reinstall.</summary>
    public CatalogRef? CatalogFor(FolderSource source)
    {
        var same = Catalogs(c => c.Type == source.Type);
        var own = same.Where(c => c.Addon.Manifest!.Id == source.AddonId).ToList();
        return own.Find(c => c.Catalog.Id == source.CatalogId) ?? own.Find(c => c.Catalog.Id == source.CatalogId?.Split(',')[0])
            ?? same.FirstOrDefault(c => c.Catalog.Id == source.CatalogId);
    }

    /// <summary>Asks add-ons in order until one knows the title.</summary>
    public async Task<MediaDetails?> GetDetailsAsync(MediaItem item, CancellationToken ct = default)
    {
        AddonException? failure = null;
        foreach (var addon in Active.Where(a => a.Manifest!.Supports("meta", item.Type, item.Id)))
        {
            try
            {
                if (await _client.GetDetailsAsync(addon, item.Type, item.Id, ct).ConfigureAwait(false) is { } details) return details;
            }
            catch (AddonException e) { failure ??= e; }
        }
        return failure is null ? null : throw failure;
    }

    /// <summary>Places other than add-ons to look for sources, which come first.</summary>
    public Func<PlaybackTarget, IReadOnlyList<SourceProvider>> OwnSources { get; set; } = _ => [];

    /// <summary>Plugins, which are slower and come last.</summary>
    public Func<PlaybackTarget, IReadOnlyList<SourceProvider>> PluginSources { get; set; } = _ => [];

    /// <summary>Has a last look at the sources of an add-on.</summary>
    public Func<IReadOnlyList<StreamSource>, CancellationToken, Task<IReadOnlyList<StreamSource>>> CheckSources { get; set; } = (sources, _) => Task.FromResult(sources);

    /// <summary>Everyone who may have sources for a film or episode.</summary>
    public IReadOnlyList<SourceProvider> SourcesFor(PlaybackTarget target) =>
    [
        .. OwnSources(target),
        .. Active.Where(a => a.Manifest!.Supports("stream", target.Item.Type, target.VideoId)).Select(a => new SourceProvider(a.DisplayName, async ct =>
            await CheckSources(await _client.GetStreamsAsync(a, target.Item.Type, target.VideoId, ct).ConfigureAwait(false), ct).ConfigureAwait(false))),
        .. PluginSources(target).Select(p => p with { LoadAsync = async ct => await CheckSources(await p.LoadAsync(ct).ConfigureAwait(false), ct).ConfigureAwait(false) }),
    ];

    /// <summary>Finds a source without asking the user. Returns null if none will do.</summary>
    public async Task<StreamSource?> FindSourceAsync(PlaybackTarget target, SourceWish wish, TimeSpan limit, CancellationToken ct = default)
    {
        await EnsureLoadedAsync().ConfigureAwait(false);
        var providers = SourcesFor(target);
        var picker = new SourcePicker(wish, providers.Count + 1);
        if (picker.Add(0, target.Episode?.Streams ?? []) is { } own) return own;
        using var time = CancellationTokenSource.CreateLinkedTokenSource(ct);
        time.CancelAfter(limit);
        var asking = providers.Select(async (provider, index) =>
        {
            try { return (index, Sources: await provider.LoadAsync(time.Token).ConfigureAwait(false)); }
            catch (Exception e) when (e is AddonException or SourceException or OperationCanceledException) { return (index, Sources: []); }
        }).ToList();
        await foreach (var answer in Task.WhenEach(asking).ConfigureAwait(false))
        {
            var (index, sources) = await answer.ConfigureAwait(false);
            if (picker.Add(index + 1, sources) is not { } found) continue;
            time.Cancel();
            return found;
        }
        ct.ThrowIfCancellationRequested();
        return null;
    }

    public async Task<IReadOnlyList<SubtitleTrack>> GetSubtitlesAsync(string type, string videoId, CancellationToken ct = default)
    {
        var lists = await Task.WhenAll(Active
            .Where(a => a.Manifest!.Supports("subtitles", type, videoId))
            .Select(async a =>
            {
                try { return await _client.GetSubtitlesAsync(a, type, videoId, ct).ConfigureAwait(false); }
                catch (AddonException) { return []; }
            })).ConfigureAwait(false);
        return [.. lists.SelectMany(l => l).DistinctBy(s => s.Url)];
    }

    private IReadOnlyList<CatalogRef> Catalogs(Func<AddonCatalog, bool> filter) =>
        [.. Active.SelectMany(a => a.Manifest!.Catalogs.Where(filter).Select(c => new CatalogRef(a, c)))];

    private void Replace(string manifestUrl, Func<InstalledAddon, InstalledAddon> change)
    {
        lock (_gate) _addons = [.. _addons.Select(a => a.ManifestUrl == manifestUrl ? change(a) : a)];
    }
}
