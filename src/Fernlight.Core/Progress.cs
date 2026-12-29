namespace Fernlight.Core;

public sealed record ProgressEntry
{
    public required MediaItem Item { get; init; }
    public required string VideoId { get; init; }
    public int? Season { get; init; }
    public int? Number { get; init; }
    public string? EpisodeTitle { get; init; }
    public long PositionMs { get; init; }
    public long DurationMs { get; init; }
    public bool Completed { get; init; }
    public DateTimeOffset UpdatedAt { get; init; }

    /// <summary>The account server's own name for this row, which has to be reused when changing it.</summary>
    public string? ServerKey { get; init; }

    public string Key => MakeKey(Item, VideoId, Season, Number);

    /// <summary>Add-ons spell episode ids differently, so season and number identify an episode when both are known.</summary>
    public static string MakeKey(MediaItem item, string videoId, int? season, int? number) =>
        season is not null && number is not null ? $"{item.Id}_s{season}e{number}"
        : item.Type == "movie" || videoId == item.Id ? item.Id
        : $"{item.Id}|{videoId}";

    public bool IsFor(Episode episode) =>
        Season is not null && Number is not null ? Season == episode.Season && Number == episode.Number : VideoId == episode.Id;

    public double Fraction => Completed ? 1 : DurationMs <= 0 ? 0 : Math.Clamp((double)PositionMs / DurationMs, 0, 1);
}

/// <summary>What is being played, so that progress can be filed under the right title and episode.</summary>
public sealed record PlaybackTarget(MediaItem Item, string VideoId, Episode? Episode = null)
{
    public string Key => ProgressEntry.MakeKey(Item, VideoId, Episode?.Season, Episode?.Number);
    public string Title => Item.Name;
    public string Subtitle => Episode is null ? "" : $"{Episode.Label}  {Episode.Title}".Trim();
}

/// <summary>
/// Thresholds match the existing app (see WatchingPolicies.kt there) so both agree on what is finished:
/// 90% watched counts as done, and clips of about two minutes or less are not treated as real content.
/// </summary>
public static class ProgressRules
{
    public const int ContinueWatchingLimit = 20;
    private const double CompletedFraction = 0.90;
    private const long MinimumPositionMs = 1_000;
    private const long MinimumRealDurationMs = 121_000;

    private static bool IsPlaceholderClip(long durationMs) => durationMs is > 0 and < MinimumRealDurationMs;

    public static bool ShouldStore(long positionMs, long durationMs, bool ended) =>
        !IsPlaceholderClip(durationMs) && (ended || positionMs >= MinimumPositionMs);

    public static bool IsComplete(long positionMs, long durationMs, bool ended) =>
        !IsPlaceholderClip(durationMs) && (ended || (durationMs > 0 && positionMs >= durationMs * CompletedFraction));

    /// <summary>Unfinished titles, newest first. A series appears once, and only if its latest episode is unfinished.</summary>
    public static IReadOnlyList<ProgressEntry> ContinueWatching(IEnumerable<ProgressEntry> entries) =>
    [
        .. entries.Where(e => e.Item.Name.Length > 0).GroupBy(e => e.Item.Id)
            .Select(g => g.MaxBy(e => e.UpdatedAt)!)
            .Where(e => !e.Completed)
            .OrderByDescending(e => e.UpdatedAt)
            .Take(ContinueWatchingLimit),
    ];

    /// <summary>
    /// The episode the Play button should start: the one in progress, else the first released episode after the
    /// last one finished, else the first episode. Specials are only chosen when there is nothing else.
    /// </summary>
    public static Episode? NextEpisode(IReadOnlyList<Episode> episodes, IReadOnlyList<ProgressEntry> progress, DateTimeOffset now)
    {
        var latest = progress.MaxBy(p => p.UpdatedAt);
        // Something in progress is always the answer, even when the add-on does not list it (yet, or any more).
        if (latest is { Completed: false })
            return episodes.FirstOrDefault(latest.IsFor) ?? new Episode
            {
                Id = latest.VideoId, Title = latest.EpisodeTitle ?? "", Season = latest.Season, Number = latest.Number,
            };

        var released = episodes.Where(e => e.IsReleased(now)).ToList();
        var regular = released.Where(e => e.Season != 0).ToList();
        if (regular.Count == 0) regular = released;
        if (regular.Count == 0) return null;

        if (latest is null) return regular[0];

        var index = regular.FindIndex(latest.IsFor);
        if (index >= 0) return regular[Math.Min(index + 1, regular.Count - 1)];
        // The finished episode is not listed, so its number says what comes after it.
        return latest.Season is null or 0 ? regular[0]
            : regular.Find(e => (e.Season ?? 0, e.Number ?? 0).CompareTo((latest.Season.Value, latest.Number ?? 0)) > 0) ?? regular[^1];
    }

    /// <summary>The last watched episode of every series where that one is finished, newest first.</summary>
    public static IReadOnlyList<ProgressEntry> FinishedSeries(IEnumerable<ProgressEntry> entries) =>
    [
        .. entries.Where(e => e.Item.Name.Length > 0).GroupBy(e => e.Item.Id)
            .Select(g => g.MaxBy(e => e.UpdatedAt)!)
            .Where(e => e is { Completed: true, Number: not null, Season: not 0 })
            .OrderByDescending(e => e.UpdatedAt),
    ];

    /// <summary>The episode after a finished one, unless it is not out yet or was watched before.</summary>
    public static ProgressEntry? UpNext(ProgressEntry finished, IReadOnlyList<Episode> episodes, IReadOnlyList<ProgressEntry> progress, DateTimeOffset now)
    {
        if (episodes.FirstOrDefault(finished.IsFor) is not { } last || EpisodeAfter(episodes, last.Id, now) is not { } next) return null;
        if (progress.Any(p => p.Completed && p.IsFor(next))) return null;
        return new ProgressEntry
        {
            Item = finished.Item, VideoId = next.Id, Season = next.Season, Number = next.Number, EpisodeTitle = next.Title, UpdatedAt = finished.UpdatedAt,
        };
    }

    /// <summary>The episodes up to and including this one that are out. Specials only count among specials.</summary>
    public static IReadOnlyList<Episode> UpTo(IReadOnlyList<Episode> episodes, Episode last, DateTimeOffset now) =>
        [.. episodes.TakeWhile(e => e.Id != last.Id).Append(last).Where(e => (e.Season == 0) == (last.Season == 0) && e.IsReleased(now))];

    public static Episode? EpisodeAfter(IReadOnlyList<Episode> episodes, string videoId, DateTimeOffset now)
    {
        var index = episodes.ToList().FindIndex(e => e.Id == videoId);
        if (index < 0 || index + 1 >= episodes.Count) return null;
        var next = episodes[index + 1];
        return next.IsReleased(now) && (next.Season == 0) == (episodes[index].Season == 0) ? next : null;
    }
}

public sealed class ProgressStore
{
    private readonly Lock _gate = new();
    private JsonFile<List<ProgressEntry>> _file = null!;
    private Dictionary<string, ProgressEntry> _entries = [];

    public ProgressStore(string folder) => Open(folder);

    public event Action? Changed;

    /// <summary>An entry the user created or updated. Not raised for changes that came from an account.</summary>
    public event Action<ProgressEntry>? Recorded;

    /// <summary>An entry the user removed.</summary>
    public event Action<ProgressEntry>? Removed;

    public IReadOnlyList<ProgressEntry> All
    {
        get { lock (_gate) return [.. _entries.Values]; }
    }

    /// <summary>Switches to the history in another folder.</summary>
    public void Open(string folder)
    {
        lock (_gate)
        {
            _file = new(Path.Combine(folder, "progress.json"));
            _entries = Index(_file.Load());
        }
        Changed?.Invoke();
    }

    public ProgressEntry? Find(PlaybackTarget target)
    {
        lock (_gate) return _entries.GetValueOrDefault(target.Key);
    }

    public IReadOnlyList<ProgressEntry> For(MediaItem item)
    {
        lock (_gate) return [.. _entries.Values.Where(e => e.Item.Id == item.Id)];
    }

    /// <param name="youTube">Together with the videos of YouTube.</param>
    public IReadOnlyList<ProgressEntry> ContinueWatching(bool youTube = false)
    {
        lock (_gate) return ProgressRules.ContinueWatching(_entries.Values.Where(e => !e.Item.IsLoose || (youTube && e.Item.Type == YouTube.ItemType)));
    }

    /// <summary>Videos of YouTube that were begun or watched, newest first.</summary>
    public IReadOnlyList<ProgressEntry> YouTubeHistory()
    {
        lock (_gate) return [.. _entries.Values.Where(e => e.Item.Type == YouTube.ItemType).OrderByDescending(e => e.UpdatedAt)];
    }

    /// <summary>Where to resume, or zero to start from the beginning.</summary>
    public long ResumePosition(PlaybackTarget target) =>
        Find(target) is { Completed: false } entry ? entry.PositionMs : 0;

    public void Record(PlaybackTarget target, long positionMs, long durationMs, bool ended, DateTimeOffset now)
    {
        if (!ProgressRules.ShouldStore(positionMs, durationMs, ended)) return;
        Put(Entry(target, now) with
        {
            PositionMs = positionMs,
            DurationMs = durationMs,
            Completed = ProgressRules.IsComplete(positionMs, durationMs, ended),
        });
    }

    public void SetWatched(PlaybackTarget target, bool watched, DateTimeOffset now)
    {
        if (watched) Put(Entry(target, now) with { Completed = true });
        else Remove(e => e.Key == target.Key);
    }

    /// <summary>Marks several episodes at once. The last one counts as watched last.</summary>
    public void SetWatched(IReadOnlyList<PlaybackTarget> targets, bool watched, DateTimeOffset now)
    {
        if (!watched)
        {
            var keys = targets.Select(t => t.Key).ToHashSet();
            Remove(e => keys.Contains(e.Key));
            return;
        }
        var entries = targets.Where(t => Find(t) is not { Completed: true })
            .Select((t, i) => Entry(t, now.AddMilliseconds(i - targets.Count + 1)) with { Completed = true }).ToList();
        if (entries.Count == 0) return;
        lock (_gate)
        {
            foreach (var entry in entries) _entries[entry.Key] = entry;
            _file.Save([.. _entries.Values]);
        }
        entries.ForEach(e => Recorded?.Invoke(e));
        Changed?.Invoke();
    }

    /// <summary>Takes a title out of Continue watching. What was watched to the end stays watched.</summary>
    public void Forget(MediaItem item) => Remove(e => e.Item.Id == item.Id && !e.Completed);

    public void Clear() => Remove(_ => true);

    public void Replace(IEnumerable<ProgressEntry> entries)
    {
        lock (_gate)
        {
            _entries = Index(entries);
            _file.Save([.. _entries.Values]);
        }
        Changed?.Invoke();
    }

    /// <summary>Fills in the name and artwork of a title that arrived from an account as a bare id.</summary>
    public void Describe(MediaItem item) =>
        Replace(All.Select(e => e.Item.Id == item.Id ? e with { Item = item with { Description = null } } : e));

    private static Dictionary<string, ProgressEntry> Index(IEnumerable<ProgressEntry> entries) =>
        entries.GroupBy(e => e.Key).ToDictionary(g => g.Key, g => g.MaxBy(e => e.UpdatedAt)!);

    private ProgressEntry Entry(PlaybackTarget target, DateTimeOffset now) => new()
    {
        Item = target.Item,
        VideoId = target.VideoId,
        Season = target.Episode?.Season,
        Number = target.Episode?.Number,
        EpisodeTitle = target.Episode?.Title,
        UpdatedAt = now,
        ServerKey = Find(target)?.ServerKey,
    };

    private void Put(ProgressEntry entry)
    {
        lock (_gate)
        {
            _entries[entry.Key] = entry;
            _file.Save([.. _entries.Values]);
        }
        Recorded?.Invoke(entry);
        Changed?.Invoke();
    }

    private void Remove(Func<ProgressEntry, bool> match)
    {
        List<ProgressEntry> removed;
        lock (_gate)
        {
            removed = [.. _entries.Values.Where(match)];
            if (removed.Count == 0) return;
            removed.ForEach(e => _entries.Remove(e.Key));
            _file.Save([.. _entries.Values]);
        }
        removed.ForEach(e => Removed?.Invoke(e));
        Changed?.Invoke();
    }
}
