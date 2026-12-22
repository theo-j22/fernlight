using Fernlight.App.Services;
using Microsoft.UI;
using Microsoft.UI.Composition;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Hosting;
using Microsoft.UI.Xaml.Media;

namespace Fernlight.App.Controls;

public enum SkeletonKind
{
    /// <summary>One row of posters.</summary>
    Posters,
    /// <summary>Several rows of posters, with their headings.</summary>
    Rows,
    /// <summary>Several rows of posters without headings.</summary>
    Grid,
    /// <summary>Facts and a description.</summary>
    Text,
    /// <summary>A name, facts, a description and a button.</summary>
    Title,
    /// <summary>One row of episodes.</summary>
    Episodes,
    /// <summary>Low cards next to each other.</summary>
    Cards,
    /// <summary>Entries below each other that are as wide as the list.</summary>
    List,
}

/// <summary>Softly pulsing shapes in the place of what is still loading.</summary>
public sealed partial class Skeleton : UserControl
{
    private const int Across = 16;

    public Skeleton()
    {
        IsHitTestVisible = false;
        IsTabStop = false;
        AutomationProperties.SetName(this, "Loading");
        Loaded += (_, _) => Show();
        Unloaded += (_, _) => Pulse(false);
        RegisterPropertyChangedCallback(VisibilityProperty, (_, _) => Show());
    }

    public SkeletonKind Kind { get; set; }

    /// <summary>A hidden element would go on with its animation, at the cost of the processor.</summary>
    private void Show()
    {
        var on = IsLoaded && Visibility == Visibility.Visible;
        if (!on) Content = null;
        else Content ??= Build();
        Pulse(on);
    }

    private UIElement Build()
    {
        var percent = App.Services.Settings.Current.PosterPercent / 100.0;
        // The same places that the real cards take.
        UIElement Poster()
        {
            var poster = Stack(8, Block(150 * percent, 225 * percent, 8), Block(100 * percent, 12));
            poster.Padding = new Thickness(6, 6, 6, 19);
            return poster;
        }
        UIElement Posters() => Repeat(Across, Orientation.Horizontal, 4, Poster, default);
        return Kind switch
        {
            SkeletonKind.Posters => Posters(),
            SkeletonKind.Grid => Fill(18, Poster, new UniformGridLayout { MinColumnSpacing = 4, MinRowSpacing = 20 }),
            SkeletonKind.Rows => Stack(24, Section(), Section(), Section()),
            SkeletonKind.Text => Stack(12, Block(260, 14), Block(480, 12), Block(440, 12), Block(300, 12)),
            SkeletonKind.Title => Stack(14, Block(340, 72, 8), Block(260, 14), Block(480, 12), Block(400, 12), Block(140, 40)),
            SkeletonKind.Episodes => Repeat(Across / 2, Orientation.Horizontal, 24, () => Stack(10, Block(300, 169, 8), Block(200, 14), Block(120, 12)), new Thickness(6)),
            SkeletonKind.Cards => Fill(12, () => Wide(98), new UniformGridLayout { ItemsStretch = UniformGridLayoutItemsStretch.Fill, MinItemWidth = 320, MinItemHeight = 98, MinColumnSpacing = 12, MinRowSpacing = 12 }),
            _ => Stack(6, Wide(80), Wide(80), Wide(80)),
        };

        UIElement Section() => Stack(14, new Border { Padding = new Thickness(6, 0, 0, 0), Child = Block(180, 20) }, Posters());
        static ItemsRepeater Fill(int count, Func<UIElement> create, Layout layout) => new() { ItemsSource = Items.From(Enumerable.Range(0, count).Select(_ => create())), Layout = layout };
        static UIElement Wide(double height)
        {
            var block = Block(double.NaN, height);
            block.HorizontalAlignment = HorizontalAlignment.Stretch;
            return block;
        }
    }

    private static StackPanel Repeat(int count, Orientation orientation, double spacing, Func<UIElement> create, Thickness padding)
    {
        var panel = new StackPanel { Orientation = orientation, Spacing = spacing, Padding = padding };
        for (var i = 0; i < count; i++) panel.Children.Add(create());
        return panel;
    }

    private static StackPanel Stack(double spacing, params UIElement[] children)
    {
        var panel = new StackPanel { Spacing = spacing };
        foreach (var child in children) panel.Children.Add(child);
        return panel;
    }

    /// <summary>This grey is visible on light and on dark.</summary>
    private static Border Block(double width, double height, double corner = 4) => new()
    {
        Width = width, Height = height, CornerRadius = new CornerRadius(corner), HorizontalAlignment = HorizontalAlignment.Left,
        Background = new SolidColorBrush(ColorHelper.FromArgb(0x38, 0x80, 0x80, 0x80)),
    };

    private void Pulse(bool on)
    {
        var visual = ElementCompositionPreview.GetElementVisual(this);
        visual.StopAnimation("Opacity");
        visual.Opacity = 1;
        if (!on || !PosterMotion.Enabled) return;
        var pulse = visual.Compositor.CreateScalarKeyFrameAnimation();
        pulse.InsertKeyFrame(0, 1);
        pulse.InsertKeyFrame(0.5f, 0.4f);
        pulse.InsertKeyFrame(1, 1);
        pulse.Duration = TimeSpan.FromSeconds(1.8);
        pulse.IterationBehavior = AnimationIterationBehavior.Forever;
        visual.StartAnimation("Opacity", pulse);
    }
}
