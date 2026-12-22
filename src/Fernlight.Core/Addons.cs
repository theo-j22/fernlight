namespace Fernlight.Core;

public sealed record AddonResource(string Name, IReadOnlyList<string> Types, IReadOnlyList<string> IdPrefixes);

public sealed record CatalogExtra(string Name, bool IsRequired, IReadOnlyList<string> Options);

public sealed record AddonCatalog(string Type, string Id, string Name, IReadOnlyList<CatalogExtra> Extra)
{
    private CatalogExtra? Find(string name) =>
        Extra.FirstOrDefault(e => e.Name.Equals(name, StringComparison.OrdinalIgnoreCase));

    public bool SupportsPaging => Find("skip") is not null;

    /// <summary>Can be shown without asking the user anything first.</summary>
    public bool IsBrowsable => Extra.All(e => !e.IsRequired);

    /// <summary>Accepts a search term and needs nothing else.</summary>
    public bool IsSearchable =>
        Find("search") is { } search && Extra.All(e => !e.IsRequired || ReferenceEquals(e, search));

    /// <summary>Can list the titles of this genre, spelled the way the add-on spells it.</summary>
    public string? MatchGenre(string genre) =>
        Find("genre") is { } filter && Extra.All(e => !e.IsRequired || ReferenceEquals(e, filter))
            ? filter.Options.FirstOrDefault(o => o.Equals(genre, StringComparison.OrdinalIgnoreCase)) : null;
}

public sealed record AddonManifest
{
    public required string Id { get; init; }
    public required string Name { get; init; }
    public required string Version { get; init; }
    public string Description { get; init; } = "";
    public IReadOnlyList<AddonResource> Resources { get; init; } = [];
    public IReadOnlyList<AddonCatalog> Catalogs { get; init; } = [];
    public bool ConfigurationRequired { get; init; }

    public bool Supports(string resource, string type, string id) => Resources.Any(r =>
        r.Name == resource &&
        r.Types.Contains(type) &&
        (r.IdPrefixes.Count == 0 || r.IdPrefixes.Any(p => id.StartsWith(p, StringComparison.Ordinal))));
}

/// <summary>An add-on the user installed. The manifest is null until it has loaded once.</summary>
public sealed record InstalledAddon(string ManifestUrl, bool Enabled = true)
{
    /// <summary>A name the user gave it in their Nuvio account.</summary>
    public string? CustomName { get; init; }

    [System.Text.Json.Serialization.JsonIgnore]
    public AddonManifest? Manifest { get; init; }

    [System.Text.Json.Serialization.JsonIgnore]
    public string? Error { get; init; }

    [System.Text.Json.Serialization.JsonIgnore]
    public string DisplayName => CustomName ?? Manifest?.Name ?? new Uri(ManifestUrl).Host;
}

public sealed record CatalogRef(InstalledAddon Addon, AddonCatalog Catalog)
{
    public string Title => $"{Catalog.Name} · {TypeLabel(Catalog.Type)}";

    public static string TypeLabel(string type) => type.ToLowerInvariant() switch
    {
        "movie" => "Movies",
        "series" => "Series",
        "tv" => "TV",
        "channel" => "Channels",
        "" => "Other",
        _ => char.ToUpperInvariant(type[0]) + type[1..],
    };
}
