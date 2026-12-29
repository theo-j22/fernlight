using Fernlight.App.Controls;
using Fernlight.App.Services;
using Fernlight.Core;
using Microsoft.UI.Composition;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Hosting;
using Microsoft.UI.Xaml.Navigation;

namespace Fernlight.App.Pages;

public sealed class EpisodeRow(Episode episode, ProgressEntry? progress, Download? download)
{
    public Episode Episode => episode;
    public bool IsReleased { get; } = episode.IsReleased(DateTimeOffset.Now);
    public bool IsWatched => progress?.Completed == true;
    public bool InProgress => progress is { Completed: false };
    public double Fraction => progress?.Fraction ?? 0;
    public object? Still => episode.Thumbnail is { } url ? new Artwork.Still(url, !IsWatched && App.Services.Settings.Current.HideUnwatched) : null;
    public string Title => Ui.Join(episode.Label, episode.Title);
    public string Date => episode.Released is not { } date ? ""
        : IsReleased ? date.LocalDateTime.ToString("d") : $"Available {date.LocalDateTime:d}";
    public bool IsSaved => download?.State == DownloadState.Done;
    public string SaveAction => download is null ? "Save offline" : "Show in Downloads";
    public string WatchedAction => IsWatched ? "Mark as not watched" : "Mark as watched";
}

public sealed partial class DetailsPage : Page
{
    private const double RoomForLabels = 780;
    private readonly CancellationTokenSource _leaving = new();
    private MediaDetails? _details;
    private MediaItem _item = null!;
    private int _season;

    private CompositionPropertySet? _motion;

    public DetailsPage()
    {
        InitializeComponent();
        Loaded += (_, _) => FollowScrolling();
    }

    private bool _fromCard;

    private static ProgressStore Progress => App.Services.Progress;

    protected override async void OnNavigatedTo(NavigationEventArgs e)
    {
        _item = (MediaItem)e.Parameter;
        PosterFrame.Width = Artwork.WidthFor(_item.Shape);
        PosterFrame.Height = PosterFrame.Width * _item.Shape switch
        {
            ArtworkShape.Square => 1,
            ArtworkShape.Landscape => 9.0 / 16,
            _ => 1.5,
        };
        SizeHero(Frame.ActualWidth, Frame.ActualHeight);
        EpisodesWaiting.Visibility = Ui.When(_item.Type == "series");
        Waiting.Visibility = Ui.When(string.IsNullOrEmpty(_item.Description));
        Show(new MediaDetails { Item = _item });
        App.Shell.PlayerLeft += Shell_PlayerLeft;
        App.Services.Downloads.Changed += Downloads_Changed;
        App.Services.Library.Changed += Library_Changed;
        _fromCard = PosterMotion.Arrive(PosterFrame);
        SaveButton.IsEnabled = PlayButton.IsEnabled = PinnedPlay.IsEnabled = false;

        try
        {
            await App.Services.Addons.EnsureLoadedAsync();
            if (await App.Services.Addons.GetDetailsAsync(_item, _leaving.Token) is { } details) Show(details);
            else Tell("None of your add-ons has more information about this title.");
        }
        catch (AddonException error) { Tell(error.Message); }
        catch (OperationCanceledException) { return; }

        Waiting.Visibility = EpisodesWaiting.Visibility = Visibility.Collapsed;
        ShowTrailers(_details!.Trailers);
        _ = ShowRelatedAsync();
        _ = ShowMoreAsync();
        AskButton.Visibility = Ui.When(App.Services.Settings.Current is { SourceMode: not SourceMode.Ask } or { ReuseHours: > 0 });
        EnablePlaying();
        _ = ShowUpcomingAsync();
    }

    protected override void OnNavigatingFrom(NavigatingCancelEventArgs e)
    {
        if (_fromCard && e.NavigationMode == NavigationMode.Back) PosterMotion.Return(_item, PosterFrame, e.SourcePageType);
    }

    protected override void OnNavigatedFrom(NavigationEventArgs e)
    {
        _leaving.Cancel();
        App.Shell.PlayerLeft -= Shell_PlayerLeft;
        App.Services.Downloads.Changed -= Downloads_Changed;
        App.Services.Library.Changed -= Library_Changed;
    }

    /// <summary>Its list can also change by itself, once something was watched.</summary>
    private void Library_Changed() => DispatcherQueue.TryEnqueue(ShowSaved);

    private void Downloads_Changed() => DispatcherQueue.TryEnqueue(() =>
    {
        if (_leaving.IsCancellationRequested) return;
        ShowPlayLabel();
        ShowEpisodes();
    });

    /// <summary>Playback may have moved the position or finished an episode.</summary>
    private void Shell_PlayerLeft()
    {
        ShowPlayLabel();
        ShowEpisodes();
    }

    private void Page_SizeChanged(object sender, SizeChangedEventArgs e)
    {
        SizeHero(e.NewSize.Width, e.NewSize.Height);
        // Without their words all buttons still fit into the smallest window.
        var roomy = e.NewSize.Width >= RoomForLabels;
        SavedLabel.Visibility = SaveLabel.Visibility = Ui.When(roomy);
        PlayButton.MinWidth = roomy ? 140 : 0;
        PlayButton.Padding = new Thickness(roomy ? 20 : 14, 10, roomy ? 20 : 14, 10);
        Settle(true);
    }

    /// <summary>Tall enough for the picture on a wide window. A series keeps room for its episodes, a film uses most of the page.</summary>
    private void SizeHero(double width, double height)
    {
        Hero.MinHeight = _item.Type == "series" ? Math.Clamp(width / 2.4, 440, 600) : Math.Clamp(height * 0.72, 440, 820);
        _motion?.InsertScalar("Distance", (float)Hero.MinHeight - 64);
        BackdropHolder.Height = Hero.MinHeight;
        // Only the top is ever cut off, because the picture fades out at the bottom.
        Backdrop.Width = Math.Max(Hero.MinHeight * 16 / 9, width * 0.75);
        Backdrop.Height = Backdrop.Width * 9 / 16;
        // In a narrow window the text reaches across the picture, so the picture steps back.
        Backdrop.Opacity = Math.Clamp((width - 500) / 1000, 0.4, 1);
    }

    private void Tell(string message) => (Notice.Message, Notice.IsOpen) = (message, true);

    private void Show(MediaDetails details)
    {
        _details = details;
        var item = details.Item;
        Heading.Text = item.Name;
        Facts.Text = Ui.Join(item.ReleaseInfo, details.Runtime, item.Rating is { } r ? $"★ {r}" : null);
        Genres.Text = Ui.Join(details.Genres);
        Description.Text = item.Description ?? "";
        Description.Visibility = Ui.WhenText(item.Description);
        if (!string.IsNullOrEmpty(item.Description)) Waiting.Visibility = Visibility.Collapsed;
        PinnedTitle.Text = item.Name;
        Artwork.Show(PinnedPoster, item.Poster ?? _item.Poster, Artwork.WidthFor(_item.Shape), keepCurrent: true);
        ShowAbout(
            ("Director", string.Join(", ", details.Directors)),
            ("Cast", string.Join(", ", details.Cast.Take(20))),
            ("Genres", string.Join(", ", details.Genres)),
            ("Released", item.ReleaseInfo),
            ("Running time", details.Runtime),
            ("Rating", item.Rating is { } score ? $"{score} out of 10" : null));
        Artwork.Show(Poster, item.Poster ?? _item.Poster, Artwork.WidthFor(_item.Shape), keepCurrent: true);
        Artwork.Show(Backdrop, item.Background ?? _item.Background, 1600, keepCurrent: true, fade: true);
        ShowSaved();
        ShowPlayLabel();

        if (details.Episodes.Count == 0) return;
        EpisodeArea.Visibility = Visibility.Visible;
        Shuffle.Visibility = Ui.When(Shuffled().Count > 1);
        _season = NextEpisode()?.Season is { } next && details.Seasons.Contains(next) ? next : details.Seasons[0];
        ShowSeasons();
        ShowEpisodes();
    }

    private void ShowSeasons()
    {
        SeasonList.Children.Clear();
        foreach (var season in _details!.Seasons)
        {
            var choice = new RadioButton
            {
                Content = season == 0 ? "Specials" : $"Season {season}",
                GroupName = "season",
                IsChecked = season == _season,
                Style = (Style)Application.Current.Resources["DefaultToggleButtonStyle"],
                MinWidth = 0,
                Padding = new Thickness(18, 8, 18, 8),
                CornerRadius = new CornerRadius(18),
            };
            choice.Checked += (_, _) =>
            {
                _season = season;
                ShowEpisodes();
                Reveal(choice, true);
            };
            if (season == _season) choice.Loaded += (_, _) => Reveal(choice, false);
            SeasonList.Children.Add(choice);
        }
    }

    /// <summary>Adds the episodes that the add-on does not list yet, if somebody knows when they come out.</summary>
    private async Task ShowUpcomingAsync()
    {
        if (_item.Type != "series" || !App.Services.Settings.Current.ShowUpcoming) return;
        try
        {
            var found = await Task.Run(() => App.Services.Upcoming.GetAsync(_item, _details!.Episodes, _leaving.Token));
            if (found is null || _leaving.IsCancellationRequested) return;
            var before = _details!;
            _details = before with { Episodes = UpcomingEpisodes.Merge(before.Episodes, found.Episodes) };
            EpisodeArea.Visibility = Visibility.Visible;
            if (before.Episodes.Count == 0) _season = _details.Seasons[0];
            if (!_details.Seasons.SequenceEqual(before.Seasons)) ShowSeasons();
            ShowEpisodes();
            ShowPlayLabel();
            var text = $"Coming episodes from {found.Source}";
            (UpcomingSource.Text, UpcomingLink.Content, UpcomingLink.NavigateUri) = (text, text, found.Page);
            UpcomingSource.Visibility = Ui.When(found.Page is null);
            UpcomingLink.Visibility = Ui.When(found.Page is not null);
            EnablePlaying();
        }
        catch (OperationCanceledException) { }
    }

    private void EnablePlaying() =>
        SaveButton.IsEnabled = AskButton.IsEnabled = PlayButton.IsEnabled = PinnedPlay.IsEnabled = _details!.Episodes.Count == 0 || NextEpisode() is not null;

    private void ShowAbout(params (string Name, string? Value)[] facts)
    {
        About.Children.Clear();
        About.RowDefinitions.Clear();
        foreach (var (name, value) in facts.Where(f => !string.IsNullOrEmpty(f.Value)))
        {
            var row = About.RowDefinitions.Count;
            About.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
            var label = new TextBlock { Text = name, Foreground = Facts.Foreground, Opacity = 0.7 };
            var text = new TextBlock { Text = value, TextWrapping = TextWrapping.Wrap, IsTextSelectionEnabled = true };
            Grid.SetRow(label, row);
            Grid.SetRow(text, row);
            Grid.SetColumn(text, 1);
            About.Children.Add(label);
            About.Children.Add(text);
        }
        AboutArea.Visibility = Ui.When(About.Children.Count > 0);
    }

    /// <summary>What TMDB and MDBList add, if the user has connected them.</summary>
    private async Task ShowMoreAsync()
    {
        try
        {
            var ratings = App.Services.Ratings.GetAsync(_item, _leaving.Token);
            var more = await App.Services.Tmdb.GetAsync(_item, _leaving.Token);
            Scores.Text = Ui.Join([more?.AgeRating, .. (await ratings).Select(r => $"{r.Site} {r.Value}")]);
            Scores.Visibility = Ui.WhenText(Scores.Text);
            ShowTrailers(more?.Trailers ?? []);
            foreach (var person in more?.Cast ?? []) CastRow.Add(Portrait(person));
            CastRow.Visibility = Ui.When(more?.Cast.Count > 0);
            if (more?.Similar is not { Count: > 0 } similar) return;
            var row = new RowModel("More like this", "TMDB");
            row.Fill(similar);
            Similar.Row = row;
            Similar.Visibility = Visibility.Visible;
        }
        catch (OperationCanceledException) { }
    }

    private static FrameworkElement Portrait(Person person)
    {
        var picture = new Image { Stretch = Microsoft.UI.Xaml.Media.Stretch.UniformToFill, HorizontalAlignment = HorizontalAlignment.Center, VerticalAlignment = VerticalAlignment.Center };
        Artwork.Show(picture, person.Picture, 96);
        var frame = new Border { Width = 88, Height = 88, CornerRadius = new CornerRadius(44), HorizontalAlignment = HorizontalAlignment.Center, Child = picture };
        frame.Background = (Microsoft.UI.Xaml.Media.Brush)Application.Current.Resources["CardBackgroundFillColorSecondaryBrush"];
        var quiet = (Style)Application.Current.Resources["Quiet"];
        var card = new StackPanel
        {
            Width = 108,
            Spacing = 4,
            Children =
            {
                frame,
                new TextBlock { Text = person.Name, TextAlignment = TextAlignment.Center, TextWrapping = TextWrapping.Wrap, MaxLines = 2, TextTrimming = TextTrimming.CharacterEllipsis },
                new TextBlock { Text = person.Role ?? "", Style = quiet, TextAlignment = TextAlignment.Center, TextWrapping = TextWrapping.Wrap, MaxLines = 2, TextTrimming = TextTrimming.CharacterEllipsis },
            },
        };
        if (person.Id is null) return card;
        var button = new Button { Content = card, Style = Ui.Style("BareButton"), VerticalAlignment = VerticalAlignment.Top };
        AutomationProperties.SetName(button, Ui.Join(person.Name, person.Role));
        button.Click += (_, _) => App.Shell.ShowPerson(person);
        return button;
    }

    /// <summary>Other titles of the same genre, if an add-on can list them.</summary>
    private async Task ShowRelatedAsync()
    {
        if (App.Services.Addons.GenreCatalog(_item.Type, _details!.Genres) is not var (catalog, genre)) return;
        try
        {
            var page = await App.Services.Client.GetCatalogAsync(catalog, genre: genre, ct: _leaving.Token);
            var others = page.Items.Where(i => i.Key != _item.Key).Take(24).ToList();
            if (others.Count == 0) return;
            var row = new RowModel($"More {genre.ToLowerInvariant()}", catalog.Addon.DisplayName);
            row.Fill(others);
            Related.Row = row;
            Related.Visibility = Visibility.Visible;
        }
        catch (AddonException) { /* The page is complete without it. */ }
        catch (OperationCanceledException) { }
    }

    /// <summary>While the page scrolls, the picture lags behind and the poster and title shrink towards the pinned bar.</summary>
    private void FollowScrolling()
    {
        if (_motion is not null) return;
        var scroll = ElementCompositionPreview.GetScrollViewerManipulationPropertySet(Scroller);
        var compositor = scroll.Compositor;
        _motion = compositor.CreatePropertySet();
        _motion.InsertScalar("Distance", (float)Hero.MinHeight - 64);
        _motion.InsertScalar("Moves", 1);
        ((FrameworkElement)Scroller.Content).SizeChanged += (_, _) => Settle(false);
        Settle(false);
        const string Progress = "Clamp(-scroll.Translation.Y * motion.Moves / motion.Distance, 0, 1)";

        void Follow(UIElement element, string property, string expression)
        {
            var animation = compositor.CreateExpressionAnimation(expression.Replace("progress", Progress));
            animation.SetReferenceParameter("scroll", scroll);
            animation.SetReferenceParameter("motion", _motion);
            ElementCompositionPreview.GetElementVisual(element).StartAnimation(property, animation);
        }

        ElementCompositionPreview.SetIsTranslationEnabled(BackdropHolder, true);
        ElementCompositionPreview.SetIsTranslationEnabled(Pinned, true);
        Follow(BackdropHolder, "Translation.Y", "Max(0, -scroll.Translation.Y) * 0.4 * motion.Moves");
        Follow(BackdropHolder, "CenterPoint", "Vector3(this.Target.Size.X, 0, 0)");
        Follow(BackdropHolder, "Scale", "Vector3(1 - 0.12 * progress, 1 - 0.12 * progress, 1)");
        Follow(BackdropHolder, "Opacity", "1 - 0.8 * progress");
        Follow(PosterHolder, "CenterPoint", "Vector3(0, this.Target.Size.Y, 0)");
        Follow(PosterHolder, "Scale", "Vector3(1 - 0.7 * progress, 1 - 0.7 * progress, 1)");
        Follow(PosterHolder, "Opacity", "Clamp((1 - progress) * 4, 0, 1)");
        Follow(TextHolder, "CenterPoint", "Vector3(0, this.Target.Size.Y, 0)");
        Follow(TextHolder, "Scale", "Vector3(1 - 0.25 * progress, 1 - 0.25 * progress, 1)");
        Follow(TextHolder, "Opacity", "Clamp((1 - progress) * 2, 0, 1)");
        Follow(Pinned, "Opacity", "Clamp((progress - 0.75) * 4, 0, 1)");
        Follow(Pinned, "Translation.Y", "Clamp((progress - 0.75) * 4, 0, 1) * 16 - 16");
    }

    private bool Moves => Scroller.ScrollableHeight >= Hero.MinHeight - 64;

    /// <summary>Puts the poster and picture right after something has changed size.</summary>
    private void Settle(bool window) => DispatcherQueue.TryEnqueue(Microsoft.UI.Dispatching.DispatcherQueuePriority.Low, () =>
    {
        // On a page too short to scroll them away they stay as they are, rather than stop halfway.
        _motion?.InsertScalar("Moves", Moves ? 1 : 0);
        ShowPinned();
        if (!Moves || !window) return;
        // The animations only hear about scrolling, not about a position that changed with the size. A tiny scroll tells them.
        var at = Scroller.VerticalOffset;
        Scroller.ChangeView(null, at > 0 ? at - 1 : 1, null, true);
        DispatcherQueue.TryEnqueue(() => Scroller.ChangeView(null, at, null, true));
    });

    private void Scroller_ViewChanged(object? sender, ScrollViewerViewChangedEventArgs e) => ShowPinned();

    /// <summary>An invisible bar must not take clicks.</summary>
    private void ShowPinned() => Pinned.IsHitTestVisible = Moves && Scroller.VerticalOffset > (Hero.MinHeight - 64) * 0.85;

    /// <summary>Scrolls only the season list. Bringing the button into view would move the whole page too.</summary>
    private void Reveal(FrameworkElement season, bool animate)
    {
        var left = season.TransformToVisual(SeasonList).TransformPoint(default).X;
        SeasonScroller.ChangeView(left - (SeasonScroller.ViewportWidth - season.ActualWidth) / 2, null, null, !animate);
    }

    private Episode? NextEpisode() => ProgressRules.NextEpisode(_details!.Episodes, Progress.For(_item), DateTimeOffset.Now);

    private void ShowPlayLabel()
    {
        var target = Target();
        PlayLabel.Text = $"{(Progress.ResumePosition(target) > 0 ? "Resume" : "Play")} {target.Episode?.Label}".Trim();
        var download = DownloadOf(target);
        SaveIcon.Glyph = download?.State == DownloadState.Done ? "\uE73E" : "\uE896";
        SaveLabel.Text = download is null ? "Save offline" : download.State == DownloadState.Done ? "Saved offline" : "Saving";
        var which = Ui.Join(SaveLabel.Text, target.Episode?.Label);
        ToolTipService.SetToolTip(SaveButton, which);
        AutomationProperties.SetName(SaveButton, which);
        AutomationProperties.SetName(PlayButton, PlayLabel.Text);
        var started = Progress.Find(target);
        Resume.Visibility = Ui.When(started is { Completed: false });
        ResumeBar.Value = started?.Fraction ?? 0;
        ResumeText.Text = started is null ? "" : Ui.Left(started);
    }

    private void ShowSaved()
    {
        var entry = App.Services.Library.Find(_item);
        var saved = entry is not null;
        Saved.IsChecked = saved;
        (SavedIcon.Glyph, SavedLabel.Text) = saved ? ("\uE73E", entry?.Status is { } status ? LibraryLists.Name(status) : "In library") : ("\uE710", "Add to library");
        AutomationProperties.SetName(Saved, SavedLabel.Text);
    }

    private void ShowEpisodes()
    {
        if (_details is not { Episodes.Count: > 0 }) return;
        EpisodeList.ItemsSource = Items.From(_details.Episodes
            .Where(e => (e.Season ?? 1) == _season)
            .Select(e => new EpisodeRow(e, Progress.Find(new PlaybackTarget(_item, e.Id, e)), DownloadOf(new PlaybackTarget(_item, e.Id, e)))));
    }

    /// <summary>Progress is filed under the item the user opened, so it matches however an add-on spells the id.</summary>
    private PlaybackTarget Target(Episode? episode = null)
    {
        var details = _details!;
        episode ??= details.Episodes.Count > 0 ? NextEpisode() : null;
        var item = _item with { Poster = _item.Poster ?? details.Item.Poster, Background = details.Item.Background ?? _item.Background };
        return new PlaybackTarget(item, episode?.Id ?? details.DefaultVideoId ?? _item.Id, episode);
    }

    private void Open(PlaybackTarget target, bool ask = false) => App.Shell.ShowSources(new SourcesRequest(target, _details!.Episodes, ask));

    /// <summary>Lets the user choose even if the settings start a source by themselves.</summary>
    private void Ask_Click(object sender, RoutedEventArgs e) => Open(Target(((sender as FrameworkElement)?.Tag as EpisodeRow)?.Episode), ask: true);

    private static Download? DownloadOf(PlaybackTarget target) =>
        App.Services.Downloads.For(target.Item, App.Services.Owner).FirstOrDefault(d => d.Target.Key == target.Key);

    private void Save_Click(object sender, RoutedEventArgs e)
    {
        var target = Target(((sender as FrameworkElement)?.Tag as EpisodeRow)?.Episode);
        if (DownloadOf(target) is null) App.Shell.ShowSources(new SourcesRequest(target, _details!.Episodes, Save: true));
        else App.Shell.ShowDownloadsPage();
    }

    private void Play_Click(object sender, RoutedEventArgs e) => Open(Target());

    /// <summary>What Shuffle picks from: everything that is out, without specials.</summary>
    private List<Episode> Shuffled() => [.. _details!.Episodes.Where(e => e.Season != 0 && e.IsReleased(DateTimeOffset.Now))];

    private void Shuffle_Click(object sender, RoutedEventArgs e)
    {
        var episodes = Shuffled();
        Open(Target(episodes[Random.Shared.Next(episodes.Count)]));
    }

    private void Episode_Click(object sender, RoutedEventArgs e) => Open(Target(((EpisodeRow)((Button)sender).Tag).Episode));

    private void Watched_Click(object sender, RoutedEventArgs e)
    {
        var row = (EpisodeRow)((MenuFlyoutItem)sender).Tag;
        Mark([row.Episode], !row.IsWatched);
    }

    private void UpTo_Click(object sender, RoutedEventArgs e) =>
        Mark(ProgressRules.UpTo(_details!.Episodes, ((EpisodeRow)((MenuFlyoutItem)sender).Tag).Episode, DateTimeOffset.Now), true);

    private void Mark(IEnumerable<Episode> episodes, bool watched)
    {
        TitleActions.Mark([.. episodes.Where(e => e.IsReleased(DateTimeOffset.Now)).Select(e => Target(e))], watched);
        ShowEpisodes();
        ShowPlayLabel();
    }

    private void MarkMenu_Opening(object? sender, object e)
    {
        MarkMenu.Items.Clear();
        if (_details is not { } details) return;
        var item = LibraryItem();
        foreach (var choice in TitleActions.Lists(item)) MarkMenu.Items.Add(choice);
        MarkMenu.Items.Add(new MenuFlyoutSeparator());
        if (details.Episodes.Count == 0)
        {
            var watched = Progress.Find(Target()) is { Completed: true };
            Add(watched ? "Mark as not watched" : "Mark as watched", watched ? "\uE711" : "\uE73E", () =>
            {
                TitleActions.Mark([Target()], !watched);
                ShowPlayLabel();
            });
            return;
        }
        var season = details.Episodes.Where(x => (x.Season ?? 1) == _season).ToList();
        var name = _season == 0 ? "specials" : $"season {_season}";
        Add($"Mark {name} as watched", "\uE73E", () => Mark(season, true));
        Add($"Mark {name} as not watched", "\uE711", () => Mark(season, false));
        Add("Mark all episodes as watched", "\uE73E", () => Mark(details.Episodes.Where(x => x.Season != 0), true));
        Add("Mark all episodes as not watched", "\uE711", () => Mark(details.Episodes, false));

        void Add(string text, string glyph, Action choose) => MarkMenu.Items.Add(TitleActions.Item(text, glyph, choose));
    }

    /// <summary>Trailers play on YouTube's own page, because YouTube does not let other apps play them directly.</summary>
    private void ShowTrailers(IReadOnlyList<Trailer> trailers)
    {
        if (trailers.Count == 0 || TrailerButton.Visibility == Visibility.Visible) return;
        TrailerButton.Visibility = Visibility.Visible;
        if (trailers.Count == 1)
        {
            TrailerButton.Click += (_, _) => Watch(trailers[0]);
            return;
        }
        var menu = new MenuFlyout();
        foreach (var trailer in trailers) menu.Items.Add(TitleActions.Item(trailer.Name, "\uE8B2", () => Watch(trailer)));
        TrailerButton.Flyout = menu;

        static async void Watch(Trailer trailer) => await Windows.System.Launcher.LaunchUriAsync(trailer.Page);
    }

    private void Saved_Click(object sender, RoutedEventArgs e)
    {
        App.Services.Library.Toggle(LibraryItem(), DateTimeOffset.Now);
        ShowSaved();
    }

    private MediaItem LibraryItem()
    {
        var known = _details!.Item;
        return known with { Id = _item.Id, Type = _item.Type, Poster = known.Poster ?? _item.Poster };
    }
}
