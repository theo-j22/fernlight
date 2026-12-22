namespace Fernlight.Core.Tests;

public class SourceTagTests
{
    private static StreamSource Source(string name, string? file = null, SourceKind kind = SourceKind.Direct, string addon = "A") =>
        new() { Kind = kind, AddonName = addon, Name = name, FileName = file };

    private static string Names(StreamSource source) => string.Join(",", SourceTag.Of(source).Select(t => t.Name));

    [Theory]
    [InlineData("Addon\n4k DV | HDR10+", null, "4K,Dolby Vision,HDR,Direct,A")]
    [InlineData("Addon", "Film.2160p.UHD.DoVi.mkv", "4K,Dolby Vision,Direct,A")]
    [InlineData("Addon 1080p", "Film.2160p.mkv", "1080p,Direct,A")]
    [InlineData("Film_720p_x264", null, "720p,Direct,A")]
    [InlineData("Old 480p DVDRip HDRip", null, "SD,Direct,A")]
    [InlineData("Nothing to see", null, "Direct,A")]
    public void Reads_quality_from_free_text(string name, string? file, string expected) => Assert.Equal(expected, Names(Source(name, file)));

    [Fact]
    public void Offers_only_tags_that_make_a_difference_and_combines_groups()
    {
        var tags = new[] { Source("720p", addon: "B"), Source("4K"), Source("1080p", kind: SourceKind.Torrent) }.Select(SourceTag.Of).ToList();
        Assert.Equal(["4K:1", "1080p:1", "720p:1", "Direct:2", "Torrent:1", "B:1", "A:2"], SourceTag.Useful(tags).Select(t => $"{t.Tag.Name}:{t.Count}"));
        Assert.Empty(SourceTag.Useful([.. tags.Take(1)]));

        SourceTag uhd = new(TagGroup.Quality, "4K"), hd = new(TagGroup.Quality, "1080p"), torrent = new(TagGroup.Kind, "Torrent");
        Assert.Equal([false, true, true], tags.Select(t => SourceTag.Fits(t, [uhd, hd])));
        Assert.Equal([false, false, true], tags.Select(t => SourceTag.Fits(t, [uhd, hd, torrent])));
        Assert.All(tags, t => Assert.True(SourceTag.Fits(t, [])));
    }
}
