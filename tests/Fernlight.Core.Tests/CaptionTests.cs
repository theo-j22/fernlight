namespace Fernlight.Core.Tests;

public class CaptionTests
{
    private static readonly SubtitleStyle Boxed = new() { BackgroundPercent = 60, Color = 0xFFD700 };

    [Fact]
    public void Only_plain_text_on_a_round_background_is_drawn_here()
    {
        Assert.True(Caption.Suits(Boxed, "subrip"));
        Assert.False(Caption.Suits(Boxed, "ass"));
        Assert.False(Caption.Suits(Boxed, null));
        Assert.False(Caption.Suits(Boxed with { CornerPercent = 0 }, "subrip"));
        Assert.False(Caption.Suits(new SubtitleStyle(), "subrip"));
    }

    [Fact]
    public void Text_stands_at_the_bottom_above_the_controls_or_where_the_subtitle_says()
    {
        Assert.StartsWith(@"{\an2\pos(640,686)", new Caption(Boxed, "a", 1280, false).ToMeasure);
        Assert.StartsWith(@"{\an2\pos(640,542)", new Caption(Boxed, "a", 1280, true).ToMeasure);
        var top = new Caption(Boxed, @"{\an8\pos(1,2)}a" + "\nb", 1280, true).ToMeasure;
        Assert.StartsWith(@"{\an8\pos(640,34)", top);
        Assert.EndsWith(@"{}a\Nb", top);
        Assert.Contains(@"\1c&H00D7FF&", top);
    }

    [Fact]
    public void Background_is_as_high_as_its_lines_whatever_the_letters()
    {
        var caption = new Caption(Boxed, "a", 1280, false);
        var low = caption.WithBackground(600, 670, 684);
        Assert.Equal(low, caption.WithBackground(600, 650, 686));
        Assert.StartsWith(@"{\an7\pos(586.7,644.2)", low);
        Assert.Contains(@"\1a&H66&", low);
        Assert.NotEqual(low, caption.WithBackground(600, 612, 686)); // Wrapped into two lines.

        // Text at the right edge ends where it should, measured in the middle.
        Assert.Contains(@"\an3\pos(1240,686)", new Caption(Boxed, @"{\an3}a", 1280, false).WithBackground(600, 670, 684));
        Assert.StartsWith(@"{\an7\pos(1146.7,", new Caption(Boxed, @"{\an3}a", 1280, false).WithBackground(600, 670, 684));
    }
}
