using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Windows.Foundation;

namespace Fernlight.App.Controls;

/// <summary>Lays its children out like words in a text.</summary>
public sealed partial class WrapPanel : Panel
{
    private const double Gap = 8;

    protected override Size MeasureOverride(Size availableSize)
    {
        foreach (var child in Children) child.Measure(new Size(availableSize.Width, double.PositiveInfinity));
        return Place(availableSize.Width, (_, _) => { });
    }

    protected override Size ArrangeOverride(Size finalSize)
    {
        Place(finalSize.Width, (child, at) => child.Arrange(new Rect(at, child.DesiredSize)));
        return finalSize;
    }

    private Size Place(double width, Action<UIElement, Point> place)
    {
        double x = 0, y = 0, line = 0, widest = 0;
        foreach (var child in Children)
        {
            var size = child.DesiredSize;
            if (x > 0 && x + size.Width > width) (x, y, line) = (0, y + line + Gap, 0);
            place(child, new Point(x, y));
            (x, line) = (x + size.Width + Gap, Math.Max(line, size.Height));
            widest = Math.Max(widest, x - Gap);
        }
        return new Size(widest, y + line);
    }
}
