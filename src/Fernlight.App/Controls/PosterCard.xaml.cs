using System.Numerics;
using Fernlight.App.Services;
using Fernlight.Core;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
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
            else ShowBadges();
            App.Services.Library.Changed += Library_Changed;
            TitleActions.Marked += ShowBadges;
            if (Media is { } media) PosterMotion.Land(this, media, Art);
        };
        Unloaded += (_, _) =>
        {
            App.Services.Library.Changed -= Library_Changed;
            TitleActions.Marked -= ShowBadges;
            HoverPreview.Stop(Art);
        };
    }

    /// <summary>The Library page does not need to say what is in the library.</summary>
    public bool HidesSaved { get; set; }

    // A sync changes the library on another thread.
    private void Library_Changed() => DispatcherQueue.TryEnqueue(ShowBadges);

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

    /// <summary>In Continue watching, a video of YouTube can stand among films and series.</summary>
    private YouTubeVideo? Video => Item is ProgressEntry { Item.Type: YouTube.ItemType } entry ? YouTubeVideo.From(entry) : null;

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
        var video = Video;
        Artwork.Show(Picture, video is not null ? video.Picture : progress is null ? media.Poster : EpisodePictures.Known(progress), video is null ? Artwork.WidthFor(shape) : (int)Math.Ceiling(Art.Width));
        if (progress is not null && video is null) _ = ShowEpisodeAsync(progress);
        Caption.Text = media.Name;
        Detail.Text = progress is null ? Ui.Join(media.ReleaseInfo, media.Rating is { } r ? $"★ {r}" : null)
            : progress.EpisodeTitle is { Length: > 0 } title ? title : media.ReleaseInfo ?? "";
        Progress.Visibility = Ui.When(progress is not null);
        if (progress is not null) Progress.Show(progress, Art.Width);
        ShowBadges();
        AutomationProperties.SetName(Card, Ui.Join(media.Name, progress is null ? Detail.Text : Ui.Subtitle(progress)));
        ToolTipService.SetToolTip(Card, media.Name);
    }

    private void ShowBadges()
    {
        var plain = Item as MediaItem;
        SavedBadge.Visibility = Ui.When(plain is not null && !HidesSaved && App.Services.Library.Contains(plain));
        WatchedBadge.Visibility = Ui.When(plain is not null && TitleActions.IsWatched(plain));
    }

    private void Card_ContextRequested(UIElement sender, ContextRequestedEventArgs args)
    {
        if (Media is not { } media) return;
        args.Handled = true;
        var menu = Video is { } video ? YouTubeActions.Menu(video, () => App.Shell.PlayYouTube(video), App.Shell.Tell) : Menu(media, Item as ProgressEntry);
        if (args.TryGetPosition(Card, out var at)) menu.ShowAt(Card, new FlyoutShowOptions { Position = at });
        else menu.ShowAt(Card);
    }

    private MenuFlyout Menu(MediaItem media, ProgressEntry? progress)
    {
        var menu = new MenuFlyout();
        void Add(string text, string glyph, Action choose) => menu.Items.Add(TitleActions.Item(text, glyph, choose));

        Add(progress is null || Ui.IsNext(progress) ? "Play" : "Resume", "\uE768", () => Play(false));
        Add("Choose a source", "\uE8AB", () => Play(true));
        Add("Show details", "\uE946", () => ShowDetails(media));
        if (media.Type is not ("movie" or "series"))
        {
            AddForget();
            return menu;
        }

        menu.Items.Add(new MenuFlyoutSeparator());
        var saved = App.Services.Library.Contains(media);
        Add(saved ? "Remove from library" : "Add to library", saved ? "\uE738" : "\uE710", () => App.Services.Library.Toggle(media, DateTimeOffset.Now));
        var lists = new MenuFlyoutSubItem { Text = saved ? "Move to list" : "Add to list", Icon = new FontIcon { Glyph = "\uE8FD" } };
        foreach (var choice in TitleActions.Lists(media)) lists.Items.Add(choice);
        menu.Items.Add(lists);

        menu.Items.Add(new MenuFlyoutSeparator());
        var series = media.Type == "series";
        if (progress is { Number: not null })
        {
            var target = new PlaybackTarget(progress.Item, progress.VideoId, new Episode
            {
                Id = progress.VideoId, Title = progress.EpisodeTitle ?? "", Season = progress.Season, Number = progress.Number,
            });
            Add("Mark this episode as watched", "\uE73E", () => TitleActions.Mark([target], true));
        }
        var watched = TitleActions.IsWatched(media);
        if (!watched) Add(series ? "Mark all episodes as watched" : "Mark as watched", "\uE73E", () => Mark(true));
        if (watched || (series && App.Services.Progress.For(media).Any(p => p.Completed)))
            Add(series ? "Mark all episodes as not watched" : "Mark as not watched", "\uE711", () => Mark(false));
        AddForget();
        return menu;

        void Play(bool ask)
        {
            if (progress is not null) App.Shell.Resume(progress, ask);
            else App.Shell.PlayTitle(media, ask);
        }

        async void Mark(bool on)
        {
            if (!await TitleActions.MarkAllAsync(media, on)) App.Shell.Tell("The episodes could not be looked up, so nothing was marked.");
        }

        void AddForget()
        {
            if (progress is null) return;
            Add("Remove from Continue watching", "\uE74D", () =>
            {
                if (Ui.IsNext(progress)) App.Services.HideNext(progress);
                else App.Services.Progress.Forget(media);
            });
        }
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
        if (Video is { } video)
        {
            HoverPreview.Stop(Art);
            App.Shell.PlayYouTube(video);
        }
        else if (Item is ProgressEntry entry && App.Services.Settings.Current.ContinuePlays) App.Shell.Resume(entry);
        else ShowDetails(media);
    }

    private void ShowDetails(MediaItem media)
    {
        PosterMotion.Leave(this, Art);
        App.Shell.ShowDetails(media);
    }

    private void Card_PointerEntered(object sender, PointerRoutedEventArgs e)
    {
        Highlight(true);
        if (Video is { } video) HoverPreview.Start(Art, Picture, video);
    }

    private void Card_PointerLeft(object sender, PointerRoutedEventArgs e)
    {
        Highlight(false);
        HoverPreview.Stop(Art);
    }

    private const double Growth = 4;

    private void Highlight(bool on)
    {
        // The button cuts off what reaches past its 6 units of padding, so a wide picture may not grow by more than a tall one.
        var scale = (float)(1 + 2 * Growth / Math.Max(Art.Width, Art.Height));
        Ring.Opacity = on ? 1 : 0;
        Art.CenterPoint = new Vector3((float)Art.Width / 2, (float)Art.Height / 2, 0);
        Art.Scale = on && PosterMotion.Enabled ? new Vector3(scale, scale, 1) : Vector3.One;
    }
}
