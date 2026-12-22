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

    public void Add(UIElement card) => Cards.Children.Add(card);

    private void Left_Click(object sender, RoutedEventArgs e) => Scroller.ScrollBy(-Scroller.ViewportWidth * 0.8, 0);

    private void Right_Click(object sender, RoutedEventArgs e) => Scroller.ScrollBy(Scroller.ViewportWidth * 0.8, 0);
}
