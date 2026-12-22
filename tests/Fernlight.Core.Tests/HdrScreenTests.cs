namespace Fernlight.Core.Tests;

public class HdrScreenTests
{
    private static readonly (string, string)[] Usual = [("target-colorspace-hint", "auto"), ("target-peak", "auto"), ("hdr-reference-white", "auto")];

    [Theory]
    [InlineData("pq")]
    [InlineData("hlg")]
    public void Hdr_video_uses_the_brightness_of_the_screen(string transfer) =>
        Assert.Equal([("target-peak", "1015"), ("hdr-reference-white", "240"), ("target-colorspace-hint", "yes")],
            HdrScreen.MpvOptions(new(1015.4, 240), transfer));

    [Theory]
    [InlineData("bt.1886")]
    [InlineData("srgb")]
    [InlineData(null)]
    public void Other_video_keeps_the_usual_picture_on_an_hdr_screen(string? transfer) =>
        Assert.Equal(Usual, HdrScreen.MpvOptions(new(1000, 200), transfer));

    [Fact]
    public void Hdr_video_keeps_the_usual_picture_on_other_screens() => Assert.Equal(Usual, HdrScreen.MpvOptions(null, "pq"));

    [Fact]
    public void Unknown_brightness_is_left_to_mpv() =>
        Assert.Equal([("target-peak", "auto"), ("hdr-reference-white", "auto"), ("target-colorspace-hint", "yes")], HdrScreen.MpvOptions(new(0, 0), "pq"));

    [Fact]
    public void A_peak_below_white_is_not_believed() =>
        Assert.Equal("auto", HdrScreen.MpvOptions(new(80, 200), "pq")[0].Value);
}
