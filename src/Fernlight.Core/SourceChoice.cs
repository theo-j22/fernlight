namespace Fernlight.Core;

public enum SourceMode { Ask, First, Match }

/// <summary>What a source has to be like to be played without asking.</summary>
/// <param name="Words">
/// For Match: wishes in order of preference, separated by commas. All words of a wish have to appear, those with a minus
/// must not. For example "2160p hevc, 1080p -cam".
/// </param>
/// <param name="Like">The source of the episode before, which the next one should resemble.</param>
public sealed record SourceWish(SourceMode Mode, string Words, bool AllowTorrents, StreamSource? Like = null)
{
    private const int AsWished = 2, Anything = 100;

    /// <summary>The rank that nothing can beat.</summary>
    public int Best => Like is null ? AsWished : 0;

    /// <summary>Lower is better. Null means it must not be played without asking.</summary>
    public int? Rank(StreamSource source)
    {
        if (source.Kind != SourceKind.Direct && !((AllowTorrents || source.ReadyAt is not null) && source.Torrent is not null)) return null;
        if (Like is not null)
        {
            if (Like.Group is not null && Like.Group == source.Group) return 0;
            if (Like.AddonName == source.AddonName && Like.Kind == source.Kind && Quality(Like) == Quality(source)) return 1;
        }
        if (Mode == SourceMode.First) return AsWished;
        if (Mode == SourceMode.Match)
        {
            var text = string.Join(' ', SourceTag.Of(source).Select(t => t.Name).Concat([source.Name, source.Description, source.FileName]));
            var wishes = Words.Split(',', StringSplitOptions.TrimEntries | StringSplitOptions.RemoveEmptyEntries);
            var index = Array.FindIndex(wishes, w => w.Split(' ', StringSplitOptions.RemoveEmptyEntries).All(word =>
                word.Length > 1 && word[0] == '-' ? !Has(text, word[1..]) : Has(text, word)));
            if (index >= 0) return AsWished + index;
        }
        // The next episode should go on in any case, but a title the user has just picked should not start with the wrong thing.
        return Like is null ? null : Anything;
    }

    private static bool Has(string text, string word) => text.Contains(word, StringComparison.OrdinalIgnoreCase);
    private static string? Quality(StreamSource source) => SourceTag.Of(source).FirstOrDefault(t => t.Group == TagGroup.Quality)?.Name;
}

/// <summary>Decides as answers come in. Add-ons keep their order, however fast they are.</summary>
public sealed class SourcePicker(SourceWish wish, int lists)
{
    private readonly IReadOnlyList<StreamSource>?[] _lists = new IReadOnlyList<StreamSource>?[lists];

    /// <summary>Returns a source once no later answer could change the choice. An add-on that failed gives an empty list.</summary>
    public StreamSource? Add(int list, IReadOnlyList<StreamSource> sources)
    {
        _lists[list] = sources;
        if (_lists.All(l => l is not null)) return Choose();
        return _lists.TakeWhile(l => l is not null).SelectMany(l => l!).FirstOrDefault(s => wish.Rank(s) == wish.Best);
    }

    /// <summary>The best of what is there.</summary>
    public StreamSource? Choose() => _lists.SelectMany(l => l ?? []).Where(s => wish.Rank(s) is not null).MinBy(s => wish.Rank(s));
}

public sealed record RememberedSource(string Key, StreamSource Source, DateTimeOffset SavedAt);

/// <summary>The source each title was last played with. Links expire, so the caller says how old one may be.</summary>
public sealed class SourceMemory(string folder)
{
    private const int Limit = 100;
    private readonly Lock _gate = new();
    private readonly JsonFile<List<RememberedSource>> _file = new(Path.Combine(folder, "sources.json"));
    private List<RememberedSource>? _all;

    public StreamSource? Find(PlaybackTarget target, TimeSpan maxAge, DateTimeOffset now)
    {
        lock (_gate) return All.Find(s => s.Key == target.Key && now - s.SavedAt <= maxAge)?.Source;
    }

    public void Remember(PlaybackTarget target, StreamSource source, DateTimeOffset now)
    {
        lock (_gate) _file.Save(_all = [new(target.Key, source, now), .. All.Where(s => s.Key != target.Key).Take(Limit - 1)]);
    }

    public void Forget(PlaybackTarget target)
    {
        lock (_gate)
            if (All.RemoveAll(s => s.Key == target.Key) > 0) _file.Save(_all!);
    }

    private List<RememberedSource> All => _all ??= _file.Load();
}
