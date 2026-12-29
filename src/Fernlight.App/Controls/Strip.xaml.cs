using Fernlight.App.Services;
using Fernlight.Core;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Fernlight.App.Controls;

/// <summary>A horizontal row of a few things that are not posters.</summary>
public sealed partial class Strip : UserControl
{
    public Strip() => InitializeComponent();

    public string Title
    {
        get => Heading.Text;
        set => Heading.Text = value;
    }

    /// <summary>Puts a row of cards for these in its place, or nothing if there are none.</summary>
    /// <param name="items">Of YouTube, or what was begun there.</param>
    public static void Fill(Border place, string title, IReadOnlyList<object> items)
    {
        place.Visibility = Ui.When(items.Count > 0);
        // New cards would scroll the row back to its start.
        if (place.Tag is List<object> before && before.SequenceEqual(items) && (place.Child as Strip)?.Title == title) return;
        place.Tag = items.ToList();
        if (items.Count == 0)
        {
            place.Child = null;
            return;
        }
        var strip = new Strip { Title = title };
        foreach (var item in items) strip.Add(item is ProgressEntry ? new PosterCard { Item = item } : new YouTubeCard { Item = item });
        place.Child = strip;
    }

    public void Add(UIElement card) => Cards.Children.Add(card);

    private void Left_Click(object sender, RoutedEventArgs e) => Scroller.ScrollBy(-Scroller.ViewportWidth * 0.8, 0);

    private void Right_Click(object sender, RoutedEventArgs e) => Scroller.ScrollBy(Scroller.ViewportWidth * 0.8, 0);
}
