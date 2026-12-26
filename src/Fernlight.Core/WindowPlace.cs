namespace Fernlight.Core;

/// <summary>Where a window was, in pixels, before it was maximised.</summary>
public sealed record WindowPlace(int X, int Y, int Width, int Height, bool Maximized)
{
    /// <summary>The place for the next start. Screens can be gone or smaller by then, so all of it has to fit.</summary>
    /// <param name="area">The part of the nearest screen that windows can use.</param>
    public WindowPlace Within(Box area)
    {
        var (width, height) = (Math.Min(Width, area.Width), Math.Min(Height, area.Height));
        return this with
        {
            Width = width, Height = height,
            X = Math.Clamp(X, area.Left, area.Right - width), Y = Math.Clamp(Y, area.Top, area.Bottom - height),
        };
    }
}
