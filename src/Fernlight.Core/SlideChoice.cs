namespace Fernlight.Core;

/// <summary>The slides for the next start, which can then appear before any add-on has answered.</summary>
public sealed record RememberedSlides
{
    /// <summary>Whose they are, and which rows of Home they came from.</summary>
    public string Owner { get; set; } = "";
    public string Rows { get; set; } = "";
    public IReadOnlyList<MediaDetails> Slides { get; set; } = [];

    /// <summary>Leaves out what the slideshow does not need.</summary>
    public static RememberedSlides Of(string owner, string rows, IEnumerable<MediaDetails> slides) =>
        new() { Owner = owner, Rows = rows, Slides = [.. slides.Select(s => new MediaDetails { Item = s.Item, Runtime = s.Runtime, Logo = s.Logo, Genres = s.Genres })] };
}

/// <summary>Chooses what the slideshow on Home shows.</summary>
public static class SlideChoice
{
    public const int Count = 8;
    /// <summary>Some titles turn out to have no large picture.</summary>
    private const int Spare = 4;

    /// <summary>Takes turns between the rows, so that a long one does not crowd out the others.</summary>
    public static IReadOnlyList<MediaItem> Pick(IEnumerable<IEnumerable<MediaItem>> rows, Random random)
    {
        var shuffled = rows.Select(r => r.OrderBy(_ => random.Next()).ToList()).OrderBy(_ => random.Next()).ToList();
        return
        [
            .. Enumerable.Range(0, shuffled.Select(r => r.Count).DefaultIfEmpty().Max())
                .SelectMany(turn => shuffled.Where(r => turn < r.Count).Select(r => r[turn]))
                .DistinctBy(i => i.Key).Take(Count + Spare),
        ];
    }

    /// <summary>Adds what the catalogue already said. Null if there is no large picture.</summary>
    public static MediaDetails? Complete(MediaItem item, MediaDetails? details)
    {
        details ??= new MediaDetails { Item = item };
        var found = details.Item with
        {
            // The card's own id leads back to it, and its shape fits the poster.
            Id = item.Id, Type = item.Type, Shape = item.Shape, Poster = item.Poster ?? details.Item.Poster,
            Background = details.Item.Background ?? item.Background, Description = details.Item.Description ?? item.Description,
            ReleaseInfo = details.Item.ReleaseInfo ?? item.ReleaseInfo, Rating = details.Item.Rating ?? item.Rating,
        };
        return found.Background is null ? null : details with { Item = found };
    }
}
