using System.Numerics;
using Fernlight.App.Services;
using Fernlight.Core;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Microsoft.UI.Xaml.Input;

namespace Fernlight.App.Controls;

/// <summary>A video, channel or playlist of YouTube.</summary>
public sealed partial class YouTubeCard : UserControl
{
    private const double Growth = 4;
    private const int VideoWidth = 300, VideoHeight = 169, ChannelSize = 148;

    public static readonly DependencyProperty ItemProperty = DependencyProperty.Register(
        nameof(Item), typeof(object), typeof(YouTubeCard), new PropertyMetadata(null, (d, _) => ((YouTubeCard)d).Show()));

    public YouTubeCard()
    {
        InitializeComponent();
        Loaded += (_, _) =>
        {
            Highlight(false);
            ShowProgress();
            ShowFollowed();
            App.Services.Progress.Changed += Progress_Changed;
            App.Services.YouTubeFollows.Changed += Follows_Changed;
        };
        Unloaded += (_, _) =>
        {
            App.Services.Progress.Changed -= Progress_Changed;
            App.Services.YouTubeFollows.Changed -= Follows_Changed;
            HoverPreview.Stop(Art);
        };
    }

    /// <summary>A <see cref="YouTubeItem"/>.</summary>
    public object? Item
    {
        get => GetValue(ItemProperty);
        set => SetValue(ItemProperty, value);
    }

    /// <summary>It is a suggestion in the player, whose place the video then takes.</summary>
    public bool InPlayer { get; set; }

    // A sync changes the progress on another thread.
    private void Progress_Changed() => DispatcherQueue.TryEnqueue(ShowProgress);

    private void Follows_Changed() => DispatcherQueue.TryEnqueue(ShowFollowed);

    private void Show()
    {
        // A list gives its cards to other items as it scrolls.
        HoverPreview.Stop(Art);
        if (Item is not YouTubeItem item) return;
        var scale = App.Services.Settings.Current.PosterPercent / 100.0;
        var channel = item is YouTubeChannel;
        (Art.Width, Art.Height) = channel ? (ChannelSize * scale, ChannelSize * scale) : (VideoWidth * scale, VideoHeight * scale);
        Art.CornerRadius = Ring.CornerRadius = new CornerRadius(channel ? Art.Width / 2 : App.Services.Settings.Current.PosterCorner);
        Card.Width = Art.Width + 12;
        Artwork.Show(Picture, item.Picture, (int)Math.Ceiling(Art.Width));
        Caption.Text = item.Title;
        Caption.TextAlignment = channel ? TextAlignment.Center : TextAlignment.Left;
        // The same height for all, so that rows line up.
        Caption.MinHeight = channel ? 0 : 40;
        Detail.Text = item switch
        {
            YouTubeVideo video => Ui.Join(video.Channel, video.Published is { } at ? Ago(at) : null),
            YouTubePlaylist list => list.Channel ?? "",
            _ => "",
        };
        Detail.Visibility = Ui.When(!channel);
        Detail.Margin = new Thickness(0, 0, item is YouTubeVideo && !InPlayer ? 28 : 0, 0);
        BadgeText.Text = item switch
        {
            YouTubeVideo { Duration: { } length } => Ui.Time((long)length.TotalMilliseconds),
            YouTubeVideo { IsLive: true } => "Live",
            YouTubePlaylist => "Playlist",
            _ => "",
        };
        AutomationProperties.SetName(Card, Ui.Join(item.Title, Detail.Text, BadgeText.Text));
        ToolTipService.SetToolTip(Card, item.Title);
        ShowProgress();
        ShowFollowed();
    }

    private static string Ago(DateTimeOffset at)
    {
        var age = DateTimeOffset.Now - at;
        return age.TotalMinutes < 60 ? "Just now" : age.TotalHours < 24 ? Count((int)age.TotalHours, "hour") : age.TotalDays < 14 ? Count((int)age.TotalDays, "day") : at.LocalDateTime.ToString("d");

        static string Count(int number, string unit) => $"{number} {unit}{(number == 1 ? "" : "s")} ago";
    }

    private void ShowProgress()
    {
        var entry = Item is YouTubeVideo video ? App.Services.Progress.Find(video.Target) : null;
        var begun = entry is { Completed: false, Fraction: > 0 };
        Progress.Visibility = Ui.When(begun);
        if (begun) Progress.Show(entry!, Art.Width);
        // The time that is left takes the place of the length.
        Badge.Visibility = Ui.When(!begun && BadgeText.Text.Length > 0);
        WatchedBadge.Visibility = Ui.When(entry?.Completed == true);
    }

    private void Card_Click(object sender, RoutedEventArgs e) => Open();

    private void Open()
    {
        HoverPreview.Stop(Art);
        if (Item is YouTubeVideo video) App.Shell.PlayYouTube(video, stay: InPlayer);
        else if (Item is YouTubeItem list) App.Shell.ShowYouTube(list);
    }

    private void Card_ContextRequested(UIElement sender, ContextRequestedEventArgs args)
    {
        if (Item is not YouTubeItem item) return;
        args.Handled = true;
        var menu = YouTubeActions.Menu(item, Open, App.Shell.Tell, InPlayer);
        if (args.TryGetPosition(Card, out var at)) menu.ShowAt(Card, new FlyoutShowOptions { Position = at });
        else menu.ShowAt(Card);
    }

    /// <summary>The player has this in its menu, where there is room for it.</summary>
    private void ShowFollowed()
    {
        FollowButton.Visibility = Ui.When(!InPlayer && Item is YouTubeVideo { Channel.Length: > 0 });
        if (InPlayer || Item is not YouTubeVideo video) return;
        var follows = App.Services.YouTubeFollows.Contains(video);
        FollowIcon.Glyph = follows ? "\uE73E" : "\uE710";
        var text = YouTubeActions.FollowText(video, follows);
        ToolTipService.SetToolTip(FollowButton, text);
        AutomationProperties.SetName(FollowButton, text);
    }

    private void Follow_Click(object sender, RoutedEventArgs e)
    {
        if (Item is YouTubeVideo video) YouTubeActions.ToggleFollow(video, App.Shell.Tell);
    }

    private void Card_PointerEntered(object sender, PointerRoutedEventArgs e)
    {
        Highlight(true);
        // In the player something is playing already.
        if (!InPlayer && Item is YouTubeVideo video) HoverPreview.Start(Art, Picture, video);
    }

    private void Card_PointerLeft(object sender, PointerRoutedEventArgs e)
    {
        Highlight(false);
        HoverPreview.Stop(Art);
    }

    private void Highlight(bool on)
    {
        var scale = (float)(1 + 2 * Growth / Math.Max(Art.Width, Art.Height));
        Ring.Opacity = on ? 1 : 0;
        Art.CenterPoint = new Vector3((float)Art.Width / 2, (float)Art.Height / 2, 0);
        Art.Scale = on && PosterMotion.Enabled ? new Vector3(scale, scale, 1) : Vector3.One;
    }
}
