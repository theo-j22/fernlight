namespace Fernlight.Core;

/// <summary>A rectangle on the screen, in pixels.</summary>
public readonly record struct Box(int Left, int Top, int Right, int Bottom)
{
    public int Width => Right - Left;
    public int Height => Bottom - Top;
}

/// <summary>Keeps a window in the shape of its video. Edge is what the window has around its contents.</summary>
public static class WindowShape
{
    /// <summary>Corrects the rectangle while the user drags an edge, no larger than the screen. Side is Windows' number for it, from WM_SIZING.</summary>
    public static Box Drag(Box box, int side, double ratio, (int Width, int Height) edge, int minimumWidth, Box area)
    {
        double width = box.Width - edge.Width, height = box.Height - edge.Height;
        width = side switch
        {
            3 or 6 => height * ratio, // Top or bottom
            1 or 2 => width, // Left or right
            _ => Math.Max(width, height * ratio), // A corner
        };
        var largest = Math.Min(area.Width - edge.Width, (area.Height - edge.Height) * ratio);
        var (w, h) = Size(Math.Min(Math.Max(width, minimumWidth), largest), ratio, edge);
        // The opposite side stays where it is.
        var (fromLeft, fromTop) = (side is 1 or 4 or 7, side is 3 or 4 or 5);
        return new Box(
            fromLeft ? box.Right - w : box.Left, fromTop ? box.Bottom - h : box.Top,
            fromLeft ? box.Right : box.Left + w, fromTop ? box.Bottom : box.Top + h);
    }

    /// <summary>Gives a window the shape around its middle, inside the given area.</summary>
    public static Box Around(Box box, Box area, double ratio, (int Width, int Height) edge, int minimumWidth = 0)
    {
        double width = Math.Min(Math.Max(box.Width - edge.Width, minimumWidth), area.Width - edge.Width);
        width = Math.Min(width, (area.Height - edge.Height) * ratio);
        var (w, h) = Size(width, ratio, edge);
        var left = Math.Clamp(box.Left + (box.Width - w) / 2, area.Left, area.Right - w);
        var top = Math.Clamp(box.Top + (box.Height - h) / 2, area.Top, area.Bottom - h);
        return new Box(left, top, left + w, top + h);
    }

    /// <summary>A small window in the bottom right corner of an area.</summary>
    public static Box Corner(Box area, int width, int gap, double ratio, (int Width, int Height) edge)
    {
        width = Math.Min(width, area.Width - 2 * gap);
        var (w, h) = Size(Math.Min(width, (area.Height - 2 * gap) * ratio), ratio, edge);
        return new Box(area.Right - gap - w, area.Bottom - gap - h, area.Right - gap, area.Bottom - gap);
    }

    private static (int Width, int Height) Size(double width, double ratio, (int Width, int Height) edge) =>
        ((int)Math.Round(width) + edge.Width, Math.Max(1, (int)Math.Round(width / ratio)) + edge.Height);
}
