using Fernlight.App.Services;
using Fernlight.Core;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;

namespace Fernlight.App.Controls;

/// <summary>A folder of one of the user's collections.</summary>
public sealed partial class FolderCard : UserControl
{
    private const double EmojiSize = 48;
    private readonly CollectionFolder _folder;

    public FolderCard(CollectionFolder folder)
    {
        InitializeComponent();
        _folder = folder;
        var settings = App.Services.Settings.Current;
        var (width, height) = folder.Shape switch
        {
            ArtworkShape.Square => (180, 180),
            ArtworkShape.Landscape => (300, 169),
            _ => (150, 225),
        };
        (Art.Width, Art.Height) = (width * settings.PosterPercent / 100, height * settings.PosterPercent / 100);
        Art.CornerRadius = new CornerRadius(settings.PosterCorner);
        Caption.MaxWidth = Art.Width;
        Caption.Text = folder.Title;
        Caption.Visibility = Ui.When(!folder.HideTitle);
        Placeholder.Text = folder.Emoji ?? folder.Title;
        if (folder.Emoji is not null) Placeholder.FontSize = EmojiSize;
        AutomationProperties.SetName(Card, folder.Title);
        ToolTipService.SetToolTip(Card, folder.Title);
        Artwork.Show(Picture, folder.Cover, Artwork.WidthFor(folder.Shape));
    }

    private void Card_Click(object sender, RoutedEventArgs e) => App.Shell.ShowFolder(_folder);
}
