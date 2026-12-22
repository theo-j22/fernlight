namespace Fernlight.Core;

/// <summary>An episode with the day it comes out.</summary>
public sealed record Airing(MediaItem Series, Episode Episode, DateTimeOffset At)
{
    /// <summary>Add-ons that only know the day say midnight UTC, which must not turn into the day before or a time of day.</summary>
    public bool HasTime => At.UtcDateTime.TimeOfDay != TimeSpan.Zero;

    public DateOnly Day(TimeZoneInfo zone) => DateOnly.FromDateTime(HasTime ? TimeZoneInfo.ConvertTime(At, zone).DateTime : At.UtcDateTime);
}

/// <summary>Finds out when the series that the user follows have episodes.</summary>
public sealed class EpisodeCalendar(Func<MediaItem, CancellationToken, Task<MediaDetails?>> details, TimeProvider? time = null)
{
    public const int DaysBack = 7, DaysAhead = 90;
    private const int MaxSeries = 100, AtOnce = 6;
    private static readonly TimeSpan RecentlyWatched = TimeSpan.FromDays(90), Fresh = TimeSpan.FromHours(6);

    private readonly TimeProvider _time = time ?? TimeProvider.System;
    private readonly Dictionary<string, (DateTimeOffset At, MediaDetails? Details)> _known = [];

    /// <summary>Series in the library, and those watched lately.</summary>
    public static IReadOnlyList<MediaItem> Followed(IEnumerable<LibraryEntry> library, IEnumerable<ProgressEntry> progress, DateTimeOffset now) =>
    [
        .. progress.Where(p => p.UpdatedAt > now - RecentlyWatched).OrderByDescending(p => p.UpdatedAt).Select(p => p.Item)
            .Concat(library.OrderByDescending(l => l.SavedAt).Select(l => l.Item))
            .Where(i => i.Type == "series").DistinctBy(i => i.Id).Take(MaxSeries),
    ];

    /// <summary>The episodes from a week ago on, in order, and how many series could not be looked up.</summary>
    public async Task<(IReadOnlyList<Airing> Episodes, int Failed)> GetAsync(IReadOnlyList<MediaItem> series, CancellationToken ct)
    {
        var now = _time.GetUtcNow();
        var failed = 0;
        using var slots = new SemaphoreSlim(AtOnce);
        var found = await Task.WhenAll(series.Select(async item =>
        {
            await slots.WaitAsync(ct).ConfigureAwait(false);
            try
            {
                lock (_known)
                    if (_known.TryGetValue(item.Id, out var known) && now - known.At < Fresh) return Airings(item, known.Details, now);
                using var limit = CancellationTokenSource.CreateLinkedTokenSource(ct);
                limit.CancelAfter(TimeSpan.FromSeconds(20));
                var answer = await details(item, limit.Token).ConfigureAwait(false);
                lock (_known) _known[item.Id] = (now, answer);
                return Airings(item, answer, now);
            }
            catch (Exception e) when (e is AddonException or OperationCanceledException && !ct.IsCancellationRequested)
            {
                Interlocked.Increment(ref failed);
                return [];
            }
            finally { slots.Release(); }
        })).ConfigureAwait(false);
        return ([.. found.SelectMany(a => a).OrderBy(a => a.At).ThenBy(a => a.Series.Name, StringComparer.CurrentCulture).ThenBy(a => a.Episode.Number)], failed);
    }

    private static IEnumerable<Airing> Airings(MediaItem item, MediaDetails? details, DateTimeOffset now) =>
        (details?.Episodes ?? []).Where(e => e.Released > now.AddDays(-DaysBack - 1) && e.Released < now.AddDays(DaysAhead))
            .Select(e => new Airing(details!.Item, e, e.Released!.Value));
}
