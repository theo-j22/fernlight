namespace Fernlight.Core;

/// <summary>An episode with the day it comes out.</summary>
public sealed record Airing(MediaItem Series, Episode Episode, DateTimeOffset At)
{
    /// <summary>Add-ons that only know the day say midnight UTC, which must not turn into the day before or a time of day.</summary>
    public bool HasTime => At.UtcDateTime.TimeOfDay != TimeSpan.Zero;

    /// <summary>The first episode of a series or a season.</summary>
    public bool IsPremiere => Episode is { Number: 1, Season: not 0 };

    public DateOnly Day(TimeZoneInfo zone) => DateOnly.FromDateTime(HasTime ? TimeZoneInfo.ConvertTime(At, zone).DateTime : At.UtcDateTime);
}

/// <summary>Finds out when the series that the user follows have episodes.</summary>
public sealed class EpisodeCalendar(Func<MediaItem, CancellationToken, Task<MediaDetails?>> details, TimeProvider? time = null)
{
    public const int DaysBack = 7, DaysAhead = 90, MonthsBack = 2;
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

    /// <summary>The episodes from some months ago on, in order, and how many series could not be looked up.</summary>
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

    /// <summary>The days a page for this month shows: whole weeks, beginning with the first day of the week in this culture.</summary>
    public static IReadOnlyList<DateOnly> MonthPage(DateOnly month, DayOfWeek firstDay)
    {
        var first = new DateOnly(month.Year, month.Month, 1);
        var start = first.AddDays(-(((int)first.DayOfWeek - (int)firstDay + 7) % 7));
        var weeks = (first.AddMonths(1).DayNumber - start.DayNumber + 6) / 7;
        return [.. Enumerable.Range(0, weeks * 7).Select(start.AddDays)];
    }

    /// <summary>Episodes to announce: out since the last time, but not older than two days, and not watched.</summary>
    public static IReadOnlyList<Airing> News(IEnumerable<Airing> episodes, DateTimeOffset toldAt, IReadOnlyList<ProgressEntry> progress, DateTimeOffset now)
    {
        var since = toldAt > now.AddDays(-2) ? toldAt : now.AddDays(-2);
        return [.. episodes.Where(a => a.At > since && a.At <= now && !progress.Any(p => p.Completed && p.Item.Id == a.Series.Id && p.IsFor(a.Episode)))];
    }

    private static IEnumerable<Airing> Airings(MediaItem item, MediaDetails? details, DateTimeOffset now) =>
        (details?.Episodes ?? []).Where(e => e.Released > now.AddMonths(-MonthsBack - 1) && e.Released < now.AddDays(DaysAhead))
            .Select(e => new Airing(details!.Item, e, e.Released!.Value));
}
