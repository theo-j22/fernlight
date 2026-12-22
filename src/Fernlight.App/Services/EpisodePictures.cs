using Fernlight.Core;

namespace Fernlight.App.Services;

/// <summary>Finds wide pictures for Continue watching. Each title is asked for once while the app runs.</summary>
internal static class EpisodePictures
{
    private static readonly Dictionary<string, Task<MediaDetails?>> Asked = [];

    /// <summary>What is known at once, and otherwise the poster.</summary>
    public static string? Known(ProgressEntry entry) =>
        (Asked.TryGetValue(entry.Item.Key, out var asked) && asked.IsCompletedSuccessfully ? Choose(entry, asked.Result) : null) ?? entry.Item.Background ?? entry.Item.Poster;

    public static async Task<string?> FindAsync(ProgressEntry entry)
    {
        if (entry.Number is null && entry.Item.Background is not null) return entry.Item.Background;
        if (!Asked.TryGetValue(entry.Item.Key, out var asked)) Asked[entry.Item.Key] = asked = AskAsync(entry.Item);
        var details = await asked;
        // An add-on that did not answer may do so the next time.
        if (details is null) Asked.Remove(entry.Item.Key);
        return Choose(entry, details);
    }

    private static string? Choose(ProgressEntry entry, MediaDetails? details)
    {
        // The setting hides pictures of episodes that may give something away.
        var still = App.Services.Settings.Current.HideUnwatched ? null : details?.Episodes.FirstOrDefault(entry.IsFor)?.Thumbnail;
        return still ?? details?.Item.Background ?? entry.Item.Background;
    }

    private static async Task<MediaDetails?> AskAsync(MediaItem item)
    {
        using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(15));
        try
        {
            await App.Services.Addons.EnsureLoadedAsync();
            return await App.Services.Addons.GetDetailsAsync(item, limit.Token);
        }
        catch (Exception error) when (error is AddonException or OperationCanceledException) { return null; }
    }
}
