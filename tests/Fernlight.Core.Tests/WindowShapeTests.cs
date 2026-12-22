using Xunit;

namespace Fernlight.Core.Tests;

public class WindowShapeTests
{
    private const double Wide = 16.0 / 9;
    private static readonly Box Screen = new(0, 0, 1920, 1040);

    [Theory]
    [InlineData(2, 0, 0, 1616, 909)] // Right: the top left corner stays.
    [InlineData(6, 0, 0, 1440 + 16, 819)] // Bottom
    [InlineData(4, 0, 9, 1616, 918)] // Top left: the bottom right corner stays.
    public void Dragging_keeps_the_shape_and_the_opposite_side(int side, int left, int top, int right, int bottom)
    {
        var box = side switch { 2 => new Box(0, 0, 1616, 500), 6 => new Box(0, 0, 900, 819), _ => new Box(0, 18, 1616, 918) };
        Assert.Equal(new Box(left, top, right, bottom), WindowShape.Drag(box, side, Wide, (16, 9), 320, Screen));
    }

    [Fact]
    public void Dragging_stops_at_the_smallest_width() =>
        Assert.Equal(new Box(0, 0, 320, 180), WindowShape.Drag(new Box(0, 0, 100, 50), 8, Wide, (0, 0), 320, Screen));

    [Fact]
    public void A_window_grows_to_leave_room_for_the_controls() =>
        Assert.Equal(800, WindowShape.Around(new Box(100, 100, 500, 400), Screen, Wide, (0, 0), 800).Width);

    [Fact]
    public void Dragging_an_upright_video_stops_at_the_height_of_the_screen() =>
        Assert.Equal(new Box(0, 0, 585, 1040), WindowShape.Drag(new Box(0, 0, 900, 700), 2, 9.0 / 16, (0, 0), 360, Screen));

    [Fact]
    public void A_new_shape_stays_on_the_screen_and_around_the_middle()
    {
        Assert.Equal(new Box(400, 130, 1520, 610), WindowShape.Around(new Box(400, 55, 1520, 685), Screen, 1120 / 480.0, (0, 0)));
        var tall = WindowShape.Around(new Box(100, 100, 1700, 1000), Screen, 9.0 / 16, (0, 0));
        Assert.Equal((585, 1040, 0), (tall.Width, tall.Height, tall.Top));
        Assert.Equal(new Box(1424, 754, 1904, 1024), WindowShape.Corner(Screen, 480, 16, Wide, (0, 0)));
    }
}
