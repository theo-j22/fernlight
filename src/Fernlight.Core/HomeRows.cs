namespace Fernlight.Core;

/// <summary>What the user has changed about a row on Home.</summary>
/// <param name="Name">Empty keeps the add-on's own name.</param>
public sealed record HomeRow(string Key, string Name = "", bool Hidden = false)
{
    public static string KeyOf(CatalogRef catalog) => $"{catalog.Addon.Manifest?.Id} {catalog.Catalog.Type} {catalog.Catalog.Id}";

    /// <summary>All rows in the user's order. New ones come last, in the order of the add-ons.</summary>
    public static IReadOnlyList<(CatalogRef Catalog, HomeRow Row)> Arrange(IReadOnlyList<CatalogRef> catalogs, IReadOnlyList<HomeRow> rows)
    {
        var known = rows.Select((row, index) => (row, index)).DistinctBy(r => r.row.Key).ToDictionary(r => r.row.Key);
        return [.. catalogs
            .Select(c => (Catalog: c, Found: known.TryGetValue(KeyOf(c), out var k) ? k : (row: new HomeRow(KeyOf(c)), index: int.MaxValue)))
            .OrderBy(c => c.Found.index)
            .Select(c => (c.Catalog, c.Found.row))];
    }
}
