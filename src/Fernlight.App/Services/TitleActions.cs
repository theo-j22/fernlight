using Fernlight.Core;
using Microsoft.UI.Xaml.Controls;

namespace Fernlight.App.Services;

/// <summary>What the user can do with a title without opening its page.</summary>
internal static class TitleActions
{
    private static readonly TimeSpan Limit = TimeSpan.FromSeconds(15);

    /// <summary>Raised after a title was marked, so that its cards can show it.</summary>
    public static event Action? Marked;

    /// <summary>Null if no add-on knows the title, or none answers.</summary>
    public static async Task<MediaDetails?> FindAsync(MediaItem item)
    {
        using var limit = new CancellationTokenSource(Limit);
        try
        {
            await App.Services.Addons.EnsureLoadedAsync();
            return await App.Services.Addons.GetDetailsAsync(item, limit.Token);
        }
        catch (Exception error) when (error is AddonException or OperationCanceledException) { return null; }
    }

    /// <summary>The film, or the episode to go on with. Null if a series has none.</summary>
    /// <remarks>Progress is filed under the item that was opened, so it matches however an add-on spells the id.</remarks>
    public static PlaybackTarget? Next(MediaItem item, MediaDetails? details)
    {
        var episode = details is { Episodes.Count: > 0 }
            ? ProgressRules.NextEpisode(details.Episodes, App.Services.Progress.For(item), DateTimeOffset.Now) : null;
        if (episode is null && item.Type == "series") return null;
        var known = item with { Poster = item.Poster ?? details?.Item.Poster, Background = details?.Item.Background ?? item.Background };
        return new PlaybackTarget(known, episode?.Id ?? details?.DefaultVideoId ?? item.Id, episode);
    }

    /// <summary>Marks a film, or these episodes, here and at Trakt.</summary>
    public static void Mark(IReadOnlyList<PlaybackTarget> targets, bool watched)
    {
        var fresh = watched ? targets.Where(t => App.Services.Progress.Find(t) is not { Completed: true }).ToList() : [];
        App.Services.Progress.SetWatched(targets, watched, DateTimeOffset.Now);
        foreach (var target in fresh) App.Services.Trakt.AddToHistory(target);
        // Watching more moves a title to the right list by itself, but this does not.
        if (!watched && targets.Count > 0 && App.Services.Library.Find(targets[0].Item) is { List: WatchStatus.Completed } entry)
        {
            var begun = App.Services.Progress.For(entry.Item).Any(p => p.Completed);
            App.Services.Library.SetStatus(entry.Item, begun ? WatchStatus.Watching : WatchStatus.Planned, DateTimeOffset.Now);
        }
        Marked?.Invoke();
    }

    /// <summary>Marks a film, or every episode of a series that is out.</summary>
    /// <returns>False if the episodes of a series are not known.</returns>
    public static async Task<bool> MarkAllAsync(MediaItem item, bool watched)
    {
        if (item.Type != "series")
        {
            Mark([new PlaybackTarget(item, item.Id)], watched);
            return true;
        }
        var episodes = (await FindAsync(item))?.Episodes.Where(e => e.Season != 0 && e.IsReleased(DateTimeOffset.Now)).ToList();
        if (episodes is not { Count: > 0 }) return false;
        Mark([.. episodes.Select(e => new PlaybackTarget(item, e.Id, e))], watched);
        return true;
    }

    public static bool IsWatched(MediaItem item) =>
        item.Type == "series" ? App.Services.Library.Find(item)?.List == WatchStatus.Completed
            : App.Services.Progress.For(item).Any(p => p.Completed);

    /// <summary>The lists of the library, with the present one checked.</summary>
    public static IEnumerable<MenuFlyoutItemBase> Lists(MediaItem item)
    {
        var present = App.Services.Library.Find(item)?.List;
        foreach (var status in LibraryLists.All)
        {
            var choice = new RadioMenuFlyoutItem { Text = LibraryLists.Name(status), GroupName = "list", IsChecked = status == present };
            choice.Click += (_, _) => App.Services.Library.SetStatus(item, status, DateTimeOffset.Now);
            yield return choice;
        }
    }

    public static MenuFlyoutItem Item(string text, string glyph, Action choose)
    {
        var item = new MenuFlyoutItem { Text = text, Icon = new FontIcon { Glyph = glyph } };
        item.Click += (_, _) => choose();
        return item;
    }
}
