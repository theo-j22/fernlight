using System.Numerics;
using Fernlight.App.Services;
using Fernlight.Core;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;

namespace Fernlight.App.Controls;

/// <summary>A title in a row or grid. Entries that carry progress are wide and show how far along they are.</summary>
public sealed partial class PosterCard : UserControl
{
    public static readonly DependencyProperty ItemProperty = DependencyProperty.Register(
        nameof(Item), typeof(object), typeof(PosterCard), new PropertyMetadata(null, (d, _) => ((PosterCard)d).Show()));

    public PosterCard()
    {
        InitializeComponent();
        Loaded += (_, _) =>
        {
            Highlight(false);
            // Home keeps its cards while the settings change.
            if (_look != Look) Show();
            if (Media is { } media) PosterMotion.Land(this, media, Art);
        };
    }

    private (int, int, bool) _look;

    private static (int Percent, int Corner, bool HideText) Look =>
        App.Services.Settings.Current is var s ? (s.PosterPercent, s.PosterCorner, s.HidePosterText) : default;

    /// <summary>How high a row is with its text.</summary>
    /// <param name="progress">For Continue watching.</param>
    public static double RowHeight(bool progress) => (progress ? 169 : 225) * Look.Percent / 100.0 + 12 + (Look.HideText && !progress ? 0 : 46);

    /// <summary>A <see cref="MediaItem"/> or a <see cref="ProgressEntry"/>.</summary>
    public object? Item
    {
        get => GetValue(ItemProperty);
        set => SetValue(ItemProperty, value);
    }

    private MediaItem? Media => Item as MediaItem ?? (Item as ProgressEntry)?.Item;

    private void Show()
    {
        if (Media is not { } media) return;
        var progress = Item as ProgressEntry;

        var look = Look;
        _look = look;
        var shape = progress is null ? media.Shape : ArtworkShape.Landscape;
        var (width, height) = shape switch
        {
            ArtworkShape.Square => (180, 180),
            ArtworkShape.Landscape => (300, 169),
            _ => (150, 225),
        };
        (Art.Width, Art.Height) = (width * look.Percent / 100, height * look.Percent / 100);
        Art.CornerRadius = Ring.CornerRadius = new CornerRadius(look.Corner);
        // Progress is nowhere else, so Continue watching keeps its text.
        Labels.Visibility = Ui.When(!look.HideText || progress is not null);
        Card.Width = Art.Width + 12;
        Placeholder.Text = media.Name;
        Artwork.Show(Picture, progress is null ? media.Poster : EpisodePictures.Known(progress), Artwork.WidthFor(shape));
        if (progress is not null) _ = ShowEpisodeAsync(progress);
        Caption.Text = media.Name;
        Detail.Text = progress is null ? Ui.Join(media.ReleaseInfo, media.Rating is { } r ? $"★ {r}" : null) : Ui.Subtitle(progress);
        Watched.Visibility = Ui.When(progress is { Fraction: > 0 });
        Watched.Value = progress?.Fraction ?? 0;
        Badge.Visibility = Watched.Visibility;
        BadgeText.Text = $"{Math.Max(1, (int)(Watched.Value * 100))}% watched";
        AutomationProperties.SetName(Card, Ui.Join(media.Name, Detail.Text));
        ToolTipService.SetToolTip(Card, media.Name);

        if (progress is null)
        {
            Card.ContextFlyout = null;
            return;
        }
        var details = new MenuFlyoutItem { Text = "Show details", Icon = new SymbolIcon(Symbol.List) };
        details.Click += (_, _) => ShowDetails(media);
        var play = new MenuFlyoutItem { Text = "Choose a source", Icon = new SymbolIcon(Symbol.Play) };
        play.Click += (_, _) => App.Shell.Resume(progress, ask: true);
        var forget = new MenuFlyoutItem { Text = "Remove from Continue watching", Icon = new SymbolIcon(Symbol.Delete) };
        forget.Click += (_, _) =>
        {
            if (progress is not { PositionMs: 0, DurationMs: 0 }) App.Services.Progress.Forget(media);
            else App.Services.HideNext(progress);
        };
        Card.ContextFlyout = new MenuFlyout { Items = { details, play, forget } };
    }

    private async Task ShowEpisodeAsync(ProgressEntry entry)
    {
        var before = EpisodePictures.Known(entry);
        var found = await EpisodePictures.FindAsync(entry);
        // The card may show something else by now.
        if (found is not null && found != before && ReferenceEquals(Item, entry)) Artwork.Show(Picture, found, Artwork.LandscapeWidth, keepCurrent: true);
    }

    private void Card_Click(object sender, RoutedEventArgs e)
    {
        if (Media is not { } media) return;
        if (Item is ProgressEntry entry && App.Services.Settings.Current.ContinuePlays) App.Shell.Resume(entry);
        else ShowDetails(media);
    }

    private void ShowDetails(MediaItem media)
    {
        PosterMotion.Leave(this, Art);
        App.Shell.ShowDetails(media);
    }

    private void Card_PointerEntered(object sender, PointerRoutedEventArgs e) => Highlight(true);

    private void Card_PointerLeft(object sender, PointerRoutedEventArgs e) => Highlight(false);

    private void Highlight(bool on)
    {
        Ring.Opacity = on ? 1 : 0;
        Art.CenterPoint = new Vector3((float)Art.Width / 2, (float)Art.Height / 2, 0);
        Art.Scale = on && PosterMotion.Enabled ? new Vector3(1.04f, 1.04f, 1) : Vector3.One;
    }
}
