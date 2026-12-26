namespace Fernlight.Core;

/// <summary>The lists a title in the library can be in. They match those of Nuvio.</summary>
public enum WatchStatus { Watching, Planned, OnHold, Completed, Dropped }

public static class LibraryLists
{
    // What the account's server calls them.
    private static readonly string[] Wire = ["watching", "plantowatch", "hold", "completed", "dropped"];
    private static readonly string[] Names = ["Watching", "Plan to watch", "On hold", "Completed", "Dropped"];

    public static IReadOnlyList<WatchStatus> All { get; } = [WatchStatus.Watching, WatchStatus.Planned, WatchStatus.OnHold, WatchStatus.Completed, WatchStatus.Dropped];

    public static string Name(WatchStatus status) => Names[(int)status];

    public static string WireName(WatchStatus status) => Wire[(int)status];

    public static WatchStatus? FromWire(string? name) =>
        Array.FindIndex(Wire, w => w.Equals(name, StringComparison.OrdinalIgnoreCase)) is >= 0 and var index ? (WatchStatus)index : null;

    /// <summary>
    /// The list a title belongs in after something was watched, or null if it stays where it is. What the user has
    /// chosen holds until they watch more of it.
    /// </summary>
    /// <param name="progress">Everything known about this title.</param>
    /// <param name="allWatched">Every episode that is out has been watched.</param>
    public static (WatchStatus Status, DateTimeOffset At)? After(LibraryEntry entry, IReadOnlyList<ProgressEntry> progress, bool allWatched)
    {
        if (entry.Item.Type is not ("movie" or "series")) return null;
        var done = progress.Where(p => p.Completed).Select(p => p.UpdatedAt).DefaultIfEmpty().Max();
        var begun = progress.Where(p => p is { Completed: false, PositionMs: > 0 }).Select(p => p.UpdatedAt).DefaultIfEmpty().Max();
        var last = done > begun ? done : begun;
        if (last == default) return null;
        // A film that is not finished stays planned, as in Nuvio.
        if (entry.Item.Type == "movie" && begun > done) return null;
        var status = entry.Item.Type == "movie" || allWatched ? WatchStatus.Completed : WatchStatus.Watching;
        if (status == entry.List) return null;
        if (entry.StatusAt is not { } since || last > since) return (status, last);
        return last == since && entry.List == WatchStatus.Watching && status == WatchStatus.Completed ? (status, last.AddMilliseconds(1)) : null;
    }

    /// <summary>Whether every episode that is out has been watched. Specials do not count.</summary>
    public static bool AllWatched(IReadOnlyList<Episode> episodes, IReadOnlyList<ProgressEntry> progress, DateTimeOffset now)
    {
        var regular = episodes.Where(e => e.Season != 0 && e.IsReleased(now)).ToList();
        return regular.Count > 0 && regular.TrueForAll(e => progress.Any(p => p.Completed && p.IsFor(e)));
    }
}

public enum LibraryOrder { Added, Name, Newest, Oldest, Rating }

public static class LibraryView
{
    /// <param name="status">Null shows all lists.</param>
    /// <param name="type">Null shows films, series and everything else.</param>
    /// <param name="isWatched">Titles for which this is true are left out.</param>
    public static IReadOnlyList<LibraryEntry> Of(IEnumerable<LibraryEntry> entries, string? type, WatchStatus? status, string text, LibraryOrder order, Func<LibraryEntry, bool>? isWatched = null)
    {
        var words = text.Split(' ', StringSplitOptions.RemoveEmptyEntries);
        var shown = entries.Where(e => (type is null || e.Item.Type == type) && (status is null || e.List == status)
            && words.All(w => e.Item.Name.Contains(w, StringComparison.CurrentCultureIgnoreCase)) && isWatched?.Invoke(e) != true);
        return [.. order switch
        {
            LibraryOrder.Name => shown.OrderBy(e => e.Item.Name, StringComparer.CurrentCultureIgnoreCase),
            LibraryOrder.Newest => shown.OrderByDescending(e => Year(e.Item) ?? 0),
            LibraryOrder.Oldest => shown.OrderBy(e => Year(e.Item) ?? int.MaxValue),
            LibraryOrder.Rating => shown.OrderByDescending(e => Rating(e.Item)),
            _ => shown.OrderByDescending(e => e.SavedAt),
        }];
    }

    /// <summary>The first year of "2019-2023" and the like.</summary>
    public static int? Year(MediaItem item) => item.ReleaseInfo is { Length: >= 4 } text && int.TryParse(text.AsSpan(0, 4), out var year) ? year : null;

    private static double Rating(MediaItem item) =>
        double.TryParse(item.Rating, System.Globalization.CultureInfo.InvariantCulture, out var rating) ? rating : 0;
}
