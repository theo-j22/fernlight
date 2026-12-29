using Fernlight.App.Controls;
using Fernlight.App.Pages;
using Fernlight.App.Services;
using Fernlight.Core;
using Microsoft.UI;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Animation;
using Microsoft.UI.Xaml.Navigation;
using Windows.ApplicationModel.DataTransfer;
using Windows.Gaming.Input;
using Windows.Graphics;
using Windows.System;

namespace Fernlight.App;

public sealed partial class MainWindow : Window
{
    private bool _syncingSelection, _choosing, _started;
    private PlayerWindow? _player;
    private const int MinimumWidth = 640, MinimumHeight = 480;
    // Made here because native code does not recognise the kind of presenter that a new window has.
    private readonly OverlappedPresenter _frame = OverlappedPresenter.Create();

    public MainWindow()
    {
        InitializeComponent();
        AppWindow.SetPresenter(_frame);
        ExtendsContentIntoTitleBar = true;
        SetTitleBar(Bar);
        Root.ActualThemeChanged += (_, _) =>
        {
            ColorWindowButtons();
            ColorBackground();
        };
        // The title bar cuts off what does not fit beside its buttons.
        Root.SizeChanged += (_, e) => SearchBox.Width = Math.Clamp(e.NewSize.Width - 420, 160, 360);
        AppWindow.SetIcon(Path.Combine(AppContext.BaseDirectory, "Assets", "Fernlight.ico"));
        Root.Loaded += (_, _) =>
        {
            LimitSize();
            Root.XamlRoot.Changed += (_, _) => LimitSize();
        };
        var area = DisplayArea.GetFromWindowId(AppWindow.Id, DisplayAreaFallback.Nearest).WorkArea;
        AppWindow.Resize(new SizeInt32(Math.Min(1600, area.Width * 4 / 5), Math.Min(1000, area.Height * 4 / 5)));
        RestorePlace();
        _taskbar = new Taskbar(WinRT.Interop.WindowNative.GetWindowHandle(this));

        ApplyTheme();
        ColorWindowButtons();
        HandPointer.Attach(Root);
        MouseKeys.Attach(Root, GoBack, GoForward);
        // The keys for back and forward that some keyboards have. XAML knows their names only while it is compiled.
        KeyboardAccelerator back = new() { Key = Windows.System.VirtualKey.GoBack }, forward = new() { Key = Windows.System.VirtualKey.GoForward };
        back.Invoked += BackKey;
        forward.Invoked += ForwardKey;
        Root.KeyboardAccelerators.Add(back);
        Root.KeyboardAccelerators.Add(forward);
        Activated += Window_Activated;
        AppWindow.Changed += (_, args) =>
        {
            if (args.DidPositionChange || args.DidSizeChange || args.DidPresenterChange) NotePlace();
            _player?.Dock();
        };
        GameController.Attach(this, Pad_Pressed);
        Closed += (_, _) =>
        {
            SavePlace();
            Notifications.Stop();
            ClosePlayer();
            _tray?.Hide();
            App.Services.Downloads.Changed -= Downloads_Changed;
            // They go on at the next start. Without this they would have to check more of what they have.
            Task.WhenAll(App.Services.Downloads.StopAsync(), App.Services.Trakt.FlushAsync()).Wait(TimeSpan.FromSeconds(4));
        };
        App.Services.Downloads.Changed += Downloads_Changed;
        App.Services.Downloads.Finished += Download_Finished;
        ShowDownloads();
        AppWindow.Closing += AppWindow_Closing;
        if (ProfilePicker.IsNeeded) ChooseProfile();
        else
        {
            Start();
            _lastSync = default; // The first activation syncs.
        }
    }

    private TrayIcon? _tray;
    private bool _quitting;

    private void AppWindow_Closing(AppWindow sender, AppWindowClosingEventArgs args)
    {
        if (_quitting) return;
        if (!App.Services.Settings.Current.CloseToTray)
        {
            if (!App.Services.Downloads.HasActive) return;
            args.Cancel = true;
            _ = AskToKeepSavingAsync();
            return;
        }
        args.Cancel = HideToTray();
    }

    private bool HideToTray()
    {
        _tray ??= new TrayIcon(WinRT.Interop.WindowNative.GetWindowHandle(this), Path.Combine(AppContext.BaseDirectory, "Assets", "Fernlight.ico"), ComeForward, Quit);
        if (!_tray.Show()) return false;
        ClosePlayer();
        SavePlace();
        AppWindow.Hide();
        return true;
    }

    private async Task AskToKeepSavingAsync()
    {
        var dialog = new ContentDialog
        {
            XamlRoot = Root.XamlRoot,
            RequestedTheme = Root.ActualTheme,
            Title = "Keep saving videos?",
            Content = new TextBlock { Text = "Some downloads are not finished. Fernlight can go on in the background, with an icon next to the clock. If you quit, they go on the next time you open it.", TextWrapping = TextWrapping.Wrap },
            PrimaryButtonText = "Keep saving",
            SecondaryButtonText = "Quit",
            CloseButtonText = "Cancel",
            DefaultButton = ContentDialogButton.Primary,
        };
        ContentDialogResult answer;
        try { answer = await dialog.ShowAsync(); }
        catch (System.Runtime.InteropServices.COMException) { return; } // Another dialog is open, and only one can be.
        if (answer == ContentDialogResult.Secondary || (answer == ContentDialogResult.Primary && !HideToTray())) Quit();
    }

    private void Downloads_Changed() => DispatcherQueue.TryEnqueue(ShowDownloads);

    private void Download_Finished(Download download) => DispatcherQueue.TryEnqueue(async () =>
    {
        // Whoever is looking at the app sees it there.
        if (_active) return;
        var (title, text) = ("Ready to watch offline", Ui.Join(download.Item.Name, download.Target.Subtitle));
        if (!await Notifications.ShowAsync(title, text, download.Item.Background ?? download.Item.Poster,
            new Notifications.Choice("", ("do", "downloads")), new Notifications.Choice("Play", ("do", "download"), ("id", download.Id)))) _tray?.Tell(title, text);
    });

    private void ShowDownloads()
    {
        var running = App.Services.Downloads.All.Where(d => d.IsActive).ToList();
        var active = running.Count;
        _taskbar?.SetProgress(active > 0 ? running.Average(d => d.Fraction) : null);
        DownloadBadge.Value = Math.Max(1, active);
        DownloadBadge.Visibility = Ui.When(active > 0);
        DisplayAwake.SetSaving(active > 0);
    }

    private void Quit()
    {
        _quitting = true;
        Close();
    }

    private readonly Taskbar? _taskbar;
    private WindowPlace? _place;
    private bool _active;

    /// <summary>Where the window was when it was last closed, if that is still on a screen.</summary>
    private void RestorePlace()
    {
        if (App.Services.Settings.Current.Window is not { } last) return;
        var area = DisplayArea.GetFromRect(new RectInt32(last.X, last.Y, last.Width, last.Height), DisplayAreaFallback.Nearest).WorkArea;
        _place = last.Within(new Box(area.X, area.Y, area.X + area.Width, area.Y + area.Height));
        AppWindow.MoveAndResize(new RectInt32(_place.X, _place.Y, _place.Width, _place.Height));
        if (_place.Maximized) _frame.Maximize();
    }

    /// <summary>Remembers the ordinary place also while the window is maximised.</summary>
    private void NotePlace()
    {
        if (!AppWindow.IsVisible) return;
        if (_frame.State == OverlappedPresenterState.Restored)
            _place = new WindowPlace(AppWindow.Position.X, AppWindow.Position.Y, AppWindow.Size.Width, AppWindow.Size.Height, false);
        else if (_place is not null && _frame.State == OverlappedPresenterState.Maximized) _place = _place with { Maximized = true };
    }

    private void SavePlace()
    {
        if (_place is not null) App.Services.Settings.Update(s => s with { Window = _place });
    }

    private static readonly TimeSpan SyncInterval = TimeSpan.FromMinutes(5);
    private DateTimeOffset _lastSync;

    /// <summary>Physical pixels per unit of layout.</summary>
    public double PixelScale => Root.XamlRoot?.RasterizationScale ?? 1;

    private void LimitSize()
    {
        var (width, height) = ((int)(MinimumWidth * PixelScale), (int)(MinimumHeight * PixelScale));
        if (_frame.PreferredMinimumWidth != width) (_frame.PreferredMinimumWidth, _frame.PreferredMinimumHeight) = (width, height);
    }

    public void ApplyTheme()
    {
        Root.RequestedTheme = App.Services.Settings.Current.Theme switch
        {
            "Light" => ElementTheme.Light,
            "Dark" or "Black" => ElementTheme.Dark,
            _ => ElementTheme.Default,
        };
        ColorBackground();
    }

    /// <summary>The black theme is the dark one without the tinted window and page.</summary>
    private void ColorBackground()
    {
        var black = App.Services.Settings.Current.Theme == "Black";
        Root.Background = black ? new SolidColorBrush(Colors.Black) : null;
        // These are the ordinary colours of this brush in WinUI.
        ((SolidColorBrush)Nav.Resources["NavigationViewContentBackground"]).Color = black ? Colors.Transparent
            : Root.ActualTheme == ElementTheme.Dark ? Windows.UI.Color.FromArgb(0x4C, 0x3A, 0x3A, 0x3A) : Windows.UI.Color.FromArgb(0x80, 0xFF, 0xFF, 0xFF);
    }

    /// <summary>The poster's own movement replaces the usual page transition, here and on the way back.</summary>
    public void ShowDetails(MediaItem item) => Pages.Navigate(typeof(DetailsPage), item, new SuppressNavigationTransitionInfo());

    /// <summary>Asks for a source of something in Continue watching.</summary>
    public async void Resume(ProgressEntry entry, bool ask = false)
    {
        if (entry.Item.Type == YouTube.ItemType)
        {
            PlayYouTube(YouTubeVideo.From(entry));
            return;
        }
        IReadOnlyList<Episode> episodes = [];
        if (entry.Number is not null)
        {
            // Without the list of episodes it still plays, but does not know what comes next.
            using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(5));
            try { episodes = (await App.Services.Addons.GetDetailsAsync(entry.Item, limit.Token))?.Episodes ?? []; }
            catch (Exception error) when (error is AddonException or OperationCanceledException) { }
        }
        var episode = entry.Season is null && entry.Number is null ? null : episodes.FirstOrDefault(entry.IsFor)
            ?? new Episode { Id = entry.VideoId, Title = entry.EpisodeTitle ?? "", Season = entry.Season, Number = entry.Number };
        ShowSources(new SourcesRequest(new PlaybackTarget(entry.Item, episode?.Id ?? entry.VideoId, episode), episodes, ask));
    }

    /// <summary>Plays a film, or the episode of a series to go on with.</summary>
    public async void PlayTitle(MediaItem item, bool ask = false)
    {
        var details = await TitleActions.FindAsync(item);
        if (TitleActions.Next(item, details) is { } target) ShowSources(new SourcesRequest(target, details?.Episodes ?? [], ask));
        else Tell(details is null ? "None of your add-ons could say which episodes this series has." : "No episode of this series is out yet.");
    }

    /// <summary>Says something at the top of the page for a while.</summary>
    public async void Tell(string message)
    {
        (Notice.Message, Notice.IsOpen) = (message, true);
        await Task.Delay(TimeSpan.FromSeconds(8));
        if (Notice.Message == message) Notice.IsOpen = false;
    }

    private NewVersion? _update;

    public void ShowUpdate(NewVersion update)
    {
        _update = update;
        (UpdateNotice.Message, UpdateNotice.IsOpen) = ($"Fernlight {update.Version} can be downloaded.", true);
    }

    private async void Update_Click(object sender, RoutedEventArgs e) => await Launcher.LaunchUriAsync(_update!.Page);

    private void UpdateNotice_CloseButtonClick(InfoBar sender, object args) => App.Services.Settings.Update(s => s with { UpdateIgnored = _update!.Version });

    public void ShowPerson(Person person) => Pages.Navigate(typeof(CatalogPage), person);

    public void ShowCatalog(CatalogRef catalog) => Pages.Navigate(typeof(CatalogPage), catalog);

    public void ShowFolder(CollectionFolder folder) => Pages.Navigate(typeof(CatalogPage), folder);

    /// <summary>The videos of a channel or a playlist.</summary>
    /// <summary>Opens what an address at YouTube points to.</summary>
    public async Task OpenYouTubeAsync(string address)
    {
        using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(30));
        try
        {
            var found = await Task.Run(() => App.Services.YouTube.FindAsync(address, limit.Token));
            if (found is YouTubeVideo video) PlayYouTube(video);
            else if (found is not null) ShowYouTube(found);
        }
        catch (ServiceException error) { Tell(error.Message); }
        catch (OperationCanceledException) { Tell("YouTube took too long to answer."); }
    }

    public void ShowYouTube(YouTubeItem list) => Pages.Navigate(typeof(YouTubeListPage), list);

    /// <param name="stay">Takes the place of the video that is playing.</param>
    public void PlayYouTube(YouTubeVideo video, bool stay = false, int unattended = 0) =>
        Play(new PlayerRequest(video.Target, "") { Video = video, Unattended = unattended }, stay);

    /// <summary>Asks which source to use, then plays it.</summary>
    public async void ShowSources(SourcesRequest request)
    {
        if (_choosing) return;
        if (request is { Ask: false, Save: false } && App.Services.Downloads.Find(request.Target, App.Services.Owner) is { } saved)
        {
            Play(new PlayerRequest(request.Target, saved.Local().Url!, saved.Local(), request.Episodes));
            return;
        }
        var settings = App.Services.Settings.Current;
        if (request is { Ask: false, Save: false } && settings.ReuseHours > 0 && App.Services.Sources.Find(request.Target, TimeSpan.FromHours(settings.ReuseHours), DateTimeOffset.Now) is { } last
            && !App.Services.Resolver.NeedsConsent(last))
        {
            Play(new PlayerRequest(request.Target, last.Url ?? "", last, request.Episodes) { IsReused = true });
            return;
        }
        _choosing = true;
        ComeForward(); // The player's own window may cover this one.
        var view = new SourcesView(request);
        var dialog = new ContentDialog
        {
            XamlRoot = Root.XamlRoot,
            RequestedTheme = Root.ActualTheme,
            Title = request.Save ? $"Save offline: {request.Target.Title}" : request.Target.Title,
            Content = view,
            CloseButtonText = "Cancel",
        };
        dialog.Resources["ContentDialogMaxWidth"] = 720.0;
        PlayerRequest? chosen = null;
        var save = false;
        view.Chosen += (source, saves) =>
        {
            chosen = new PlayerRequest(request.Target, source.Url ?? "", source, request.Episodes);
            save = saves;
            dialog.Hide();
        };
        try { await dialog.ShowAsync(); }
        finally
        {
            view.Cancel();
            _choosing = false;
        }
        if (chosen?.Source is not { } picked || !App.Services.Resolver.NeedsConsent(picked) || await AllowTorrentsAsync())
        {
            if (chosen is null) return;
            if (save) SaveOffline(request.Target, chosen.Source!);
            else Play(chosen);
        }
    }

    private async void SaveOffline(PlaybackTarget target, StreamSource source)
    {
        try { App.Services.Downloads.Add(target, source, App.Services.Owner, DateTimeOffset.Now); }
        catch (DownloadException error)
        {
            await new ContentDialog
            {
                XamlRoot = Root.XamlRoot, RequestedTheme = Root.ActualTheme, Title = "This source cannot be saved",
                Content = new TextBlock { Text = error.Message, TextWrapping = TextWrapping.Wrap }, CloseButtonText = "OK",
            }.ShowAsync();
        }
    }

    /// <summary>Plays a saved video. This works without internet.</summary>
    public async void Play(Download download)
    {
        var source = download.Local();
        // With internet, the add-ons know all episodes.
        IReadOnlyList<Episode> episodes = [];
        if (download.Episode is not null)
        {
            using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(2));
            try { episodes = (await App.Services.Addons.GetDetailsAsync(download.Item, limit.Token))?.Episodes ?? []; }
            catch (Exception error) when (error is AddonException or OperationCanceledException) { }
            if (!episodes.Any(e => e.Id == download.VideoId)) episodes = App.Services.Downloads.Following(download);
        }
        Play(new PlayerRequest(download.Target, source.Url!, source, episodes));
    }

    /// <summary>Closes the player if it is playing this video.</summary>
    public void StopPlaying(Download download)
    {
        if (_player?.Request.Url == download.Local().Url) ClosePlayer();
    }

    /// <summary>Asks once, before the first torrent.</summary>
    private async Task<bool> AllowTorrentsAsync()
    {
        if (App.Services.Settings.Current.AllowTorrents) return true;
        var dialog = new ContentDialog
        {
            XamlRoot = Root.XamlRoot,
            RequestedTheme = Root.ActualTheme,
            Title = "Use torrent sources?",
            Content = new TextBlock { Text = TorrentNotice, TextWrapping = TextWrapping.Wrap },
            PrimaryButtonText = "Allow torrents",
            CloseButtonText = "Cancel",
            DefaultButton = ContentDialogButton.Close,
        };
        if (await dialog.ShowAsync() != ContentDialogResult.Primary) return false;
        App.Services.Settings.Update(s => s with { AllowTorrents = true });
        return true;
    }

    public const string TorrentNotice =
        "A torrent comes from other people's computers. While it plays, Fernlight also uploads parts of the video to them, " +
        "and everyone sharing it can see your IP address. In many countries sharing copyrighted videos without permission is illegal. " +
        "The video is stored on this PC while it plays and deleted afterwards, unless you save it offline.";

    /// <summary>Raised when the player closes or shrinks, so that pages can show the new position.</summary>
    public event Action? PlayerLeft;

    /// <summary>Opens the video in a window of its own, in place of the one that is playing.</summary>
    /// <param name="stay">Takes over the place of the present window, for an episode that follows by itself.</param>
    public void Play(PlayerRequest request, bool stay = false)
    {
        if (request.Source is { } source && !request.IsLocal && !request.Target.Item.IsLoose && App.Services.Settings.Current.ReuseHours > 0)
            App.Services.Sources.Remember(request.Target, source, DateTimeOffset.Now);
        var before = _player;
        if (!stay) before?.Close();
        if (App.Services.Settings.Current.UseOtherPlayer && OtherPlayer.CanPlay(request.Url, request.Source)
            && OtherPlayer.Play(request.Url, request.Target, App.Services.Progress.ResumePosition(request.Target))) return;
        var player = _player = new PlayerWindow(this, request);
        player.Left += () => PlayerLeft?.Invoke();
        player.Closed += (_, _) =>
        {
            if (ReferenceEquals(player, _player)) _player = null;
            PlayerLeft?.Invoke();
            UpdateJumpList();
        };
        if (stay && before is not null) player.TakeOver(before);
        else player.Activate();
    }

    public void ClosePlayer() => _player?.Close();

    /// <summary>Shows this window, also if it was minimised or closed to the icon.</summary>
    public void ComeForward()
    {
        AppWindow.Show();
        _tray?.Hide();
        if (_frame.State == OverlappedPresenterState.Minimized) _frame.Restore();
        Activate();
    }

    /// <summary>Windows only knows its own theme, not the one chosen in the app.</summary>
    private void ColorWindowButtons()
    {
        var bar = AppWindow.TitleBar;
        var dark = Root.ActualTheme == ElementTheme.Dark;
        var front = dark ? Colors.White : Colors.Black;
        bar.ButtonBackgroundColor = bar.ButtonInactiveBackgroundColor = Colors.Transparent;
        bar.ButtonForegroundColor = bar.ButtonHoverForegroundColor = bar.ButtonPressedForegroundColor = front;
        bar.ButtonInactiveForegroundColor = dark ? Colors.LightGray : Colors.DimGray;
        bar.ButtonHoverBackgroundColor = Windows.UI.Color.FromArgb(0x22, front.R, front.G, front.B);
        bar.ButtonPressedBackgroundColor = Windows.UI.Color.FromArgb(0x33, front.R, front.G, front.B);
    }

    private void ChooseProfile()
    {
        var picker = new ProfilePicker();
        picker.Done += () =>
        {
            PickerHost.Child = null;
            Start();
        };
        PickerHost.Child = picker;
        Nav.Visibility = SearchBox.Visibility = Visibility.Collapsed;
        Bar.IsPaneToggleButtonVisible = false;
    }

    private void Start()
    {
        _started = true;
        _lastSync = DateTimeOffset.Now;
        Nav.Visibility = SearchBox.Visibility = Visibility.Visible;
        Bar.IsPaneToggleButtonVisible = true;
        Nav.SelectedItem = Nav.MenuItems[0];
        UpdateJumpList();
        _ = LookForNewsAsync();
        if (_request is { } request)
        {
            _request = null;
            // App.Shell does not exist before the constructor has ended.
            DispatcherQueue.TryEnqueue(() => Open(request));
        }
    }

    private void UpdateJumpList() => DispatcherQueue.TryEnqueue(Microsoft.UI.Dispatching.DispatcherQueuePriority.Low, JumpList.Update);

    // Opening from outside the app

    private OpenRequest? _request;

    /// <summary>Opens what Windows started the app with.</summary>
    public void Open(OpenRequest request)
    {
        if (!_started) _request = request; // After the question about the profile.
        else if (request.File is { } file) OpenFile(file);
        else if (App.Services.ContinueWatching().FirstOrDefault(p => p.Key == request.ResumeKey) is { } entry) Resume(entry);
        else Tell("That title is no longer in Continue watching.");
    }

    public void OpenFile(string path)
    {
        if (!File.Exists(path)) Tell($"There is no file {path}");
        else if (!OpenRequest.IsVideo(path)) Tell($"Fernlight does not open files like {Path.GetFileName(path)}");
        else PlayLoose(new Uri(path).AbsoluteUri, Path.GetFileName(path));
    }

    private void Root_DragOver(object sender, DragEventArgs e)
    {
        if (!e.DataView.Contains(StandardDataFormats.StorageItems)) return;
        e.AcceptedOperation = DataPackageOperation.Copy;
        e.DragUIOverride.Caption = "Play in Fernlight";
    }

    private async void Root_Drop(object sender, DragEventArgs e)
    {
        if (e.DataView.Contains(StandardDataFormats.StorageItems) && (await e.DataView.GetStorageItemsAsync()).FirstOrDefault()?.Path is { Length: > 0 } path) OpenFile(path);
    }

    /// <summary>The user clicked a notification.</summary>
    public async void OpenNotification(IDictionary<string, string> choice)
    {
        ComeForward();
        if (!_started || !choice.TryGetValue("do", out var action)) return;
        if (action == "downloads") ShowDownloadsPage();
        else if (action == "download")
        {
            if (App.Services.Downloads.All.FirstOrDefault(d => d.Id == choice["id"]) is { IsPlayable: true } download) Play(download);
            else ShowDownloadsPage();
        }
        else if (action is "details" or "episode")
        {
            var item = new MediaItem { Id = choice["id"], Type = "series", Name = choice["name"] };
            item = App.Services.Library.Find(item)?.Item ?? App.Services.Progress.For(item).FirstOrDefault()?.Item ?? item;
            if (action == "details")
            {
                ShowDetails(item);
                return;
            }
            var details = await TitleActions.FindAsync(item);
            if (details?.Episodes.FirstOrDefault(x => x.Id == choice["episode"]) is { } episode)
                ShowSources(new SourcesRequest(new PlaybackTarget(item, episode.Id, episode), details.Episodes));
            else ShowDetails(item);
        }
    }

    // News

    private static readonly TimeSpan NewsInterval = TimeSpan.FromHours(1), FirstNews = TimeSpan.FromSeconds(20);
    private const int MaxNews = 3;

    /// <summary>Looks for a new version once a day, and for new episodes every hour, as long as the app runs.</summary>
    private async Task LookForNewsAsync()
    {
        await Task.Delay(FirstNews);
        while (!_quitting)
        {
            try
            {
                await LookForVersionAsync();
                await LookForEpisodesAsync();
            }
            catch (Exception error) { Log.Write(error); } // The next hour brings another try.
            await Task.Delay(NewsInterval);
        }
    }

    private async Task LookForVersionAsync()
    {
        var settings = App.Services.Settings;
        if (!settings.Current.CheckUpdates || DateTimeOffset.Now - settings.Current.UpdateCheckedAt < Updates.Interval) return;
        settings.Update(s => s with { UpdateCheckedAt = DateTimeOffset.Now });
        using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(20));
        try
        {
            if (await Updates.FindAsync(App.Services.ServiceHttp, AppServices.Version, limit.Token) is { } update && update.Version != settings.Current.UpdateIgnored) ShowUpdate(update);
        }
        catch (Exception error) when (error is ServiceException or OperationCanceledException) { }
    }

    private static async Task LookForEpisodesAsync()
    {
        var settings = App.Services.Settings;
        if (!settings.Current.NotifyEpisodes) return;
        var (told, now) = (settings.Current.EpisodesToldAt, DateTimeOffset.Now);
        if (told == default)
        {
            // From now on. What came out before is no news.
            settings.Update(s => s with { EpisodesToldAt = now });
            return;
        }
        await App.Services.Addons.EnsureLoadedAsync();
        var series = EpisodeCalendar.Followed(App.Services.Library.Entries.Where(l => l.List is not (WatchStatus.Dropped or WatchStatus.OnHold)), App.Services.Progress.All, now);
        using var limit = new CancellationTokenSource(TimeSpan.FromMinutes(2));
        var (episodes, _) = await App.Services.Calendar.GetAsync(series, limit.Token);
        settings.Update(s => s with { EpisodesToldAt = now });
        // One for each series, because a whole season can come out at once.
        var news = EpisodeCalendar.News(episodes, told, App.Services.Progress.All, now).GroupBy(a => a.Series.Id).ToList();
        foreach (var group in news.Take(MaxNews))
        {
            var airing = group.First();
            var text = group.Count() == 1 ? Ui.Join(airing.Episode.Label, airing.Episode.Title) : $"{group.Count()} new episodes";
            (string, string)[] about = [("id", airing.Series.Id), ("name", airing.Series.Name), ("episode", airing.Episode.Id)];
            await Notifications.ShowAsync(airing.Series.Name, text, airing.Episode.Thumbnail ?? airing.Series.Background ?? airing.Series.Poster,
                new Notifications.Choice("", [("do", "details"), .. about]), new Notifications.Choice("Play", [("do", "episode"), .. about]), new Notifications.Choice("Show details", [("do", "details"), .. about]));
        }
        if (news.Count > MaxNews) await Notifications.ShowAsync("More new episodes", string.Join(", ", news.Skip(MaxNews).Select(g => g.First().Series.Name)), null, new Notifications.Choice("", ("do", "")));
    }

    // Game controller

    private void Pad_Pressed(GamepadButtons button)
    {
        var popups = VisualTreeHelper.GetOpenPopupsForXamlRoot(Root.XamlRoot).Where(p => p.Child is not (null or ToolTip)).ToList();
        var focused = FocusManager.GetFocusedElement(Root.XamlRoot);
        // Menus and lists know what to do with the arrow keys themselves.
        var own = focused is MenuFlyoutItemBase or ComboBoxItem or ListViewItem;
        switch (button)
        {
            case GamepadButtons.DPadUp: Move(FocusNavigationDirection.Up, VirtualKey.Up); break;
            case GamepadButtons.DPadDown: Move(FocusNavigationDirection.Down, VirtualKey.Down); break;
            case GamepadButtons.DPadLeft: Move(FocusNavigationDirection.Left, VirtualKey.Left); break;
            case GamepadButtons.DPadRight: Move(FocusNavigationDirection.Right, VirtualKey.Right); break;
            case GamepadButtons.A: GameController.Press(own || focused is TextBox ? VirtualKey.Enter : VirtualKey.Space); break;
            case GamepadButtons.X or GamepadButtons.Menu when focused is not null && popups.Count == 0: GameController.Press(VirtualKey.Application); break;
            case GamepadButtons.B when popups.Count > 0: GameController.Press(VirtualKey.Escape); break;
            case GamepadButtons.B: GoBack(); break;
            case GamepadButtons.Y when popups.Count == 0 && _started: SearchBox.Focus(FocusState.Keyboard); break;
        }

        void Move(FocusNavigationDirection direction, VirtualKey key)
        {
            if (own || (focused is Slider && key is VirtualKey.Left or VirtualKey.Right))
            {
                GameController.Press(key);
                return;
            }
            var within = popups.Count > 0 ? popups[0].Child : Root;
            var next = focused is null ? FocusManager.FindFirstFocusableElement(within)
                : FocusManager.FindNextElement(direction, new FindNextElementOptions { SearchRoot = within });
            if (next is not null) _ = FocusManager.TryFocusAsync(next, FocusState.Keyboard);
        }
    }

    private void Root_PreviewKeyDown(object sender, KeyRoutedEventArgs e) => e.Handled = GameController.IsPadKey(e.Key);

    public void ShowDownloadsPage() => Nav.SelectedItem = Nav.MenuItems[4];

    public void ShowAddons() => Nav.SelectedItem = Nav.MenuItems[5];

    public void GoBack()
    {
        if (_started && Pages.CanGoBack) Pages.GoBack();
    }

    private void GoForward()
    {
        if (_started && Pages.CanGoForward) Pages.GoForward();
    }

    /// <summary>Catches up with other devices at startup and when the user comes back to the app.</summary>
    private async void Window_Activated(object sender, WindowActivatedEventArgs args)
    {
        _active = args.WindowActivationState != WindowActivationState.Deactivated;
        if (!_started || args.WindowActivationState == WindowActivationState.Deactivated || DateTimeOffset.Now - _lastSync < SyncInterval) return;
        _lastSync = DateTimeOffset.Now;
        await App.Services.Sync.SyncAsync();
    }

    private void Nav_SelectionChanged(NavigationView sender, NavigationViewSelectionChangedEventArgs args)
    {
        if (_syncingSelection) return;
        var page = args.IsSettingsSelected ? typeof(SettingsPage) : (args.SelectedItemContainer?.Tag as string) switch
        {
            "home" => typeof(HomePage),
            "library" => typeof(LibraryPage),
            "calendar" => typeof(CalendarPage),
            "youtube" => typeof(YouTubePage),
            "downloads" => typeof(DownloadsPage),
            "addons" => typeof(AddonsPage),
            "account" => typeof(AccountPage),
            _ => null,
        };
        if (page is not null && Pages.CurrentSourcePageType != page) Pages.Navigate(page);
    }

    private void Pages_Navigated(object sender, NavigationEventArgs e)
    {
        Bar.IsBackButtonEnabled = Pages.CanGoBack;
        // The setting can only change on a page.
        SearchBox.PlaceholderText = App.Services.Settings.Current.UnifyYouTube ? "Search your add-ons and YouTube" : "Search your add-ons";
        var index = e.SourcePageType == typeof(HomePage) ? 0
            : e.SourcePageType == typeof(LibraryPage) ? 1
            : e.SourcePageType == typeof(CalendarPage) ? 2
            : e.SourcePageType == typeof(YouTubePage) || e.SourcePageType == typeof(YouTubeListPage) ? 3
            : e.SourcePageType == typeof(DownloadsPage) ? 4
            : e.SourcePageType == typeof(AddonsPage) ? 5 : -1;

        _syncingSelection = true;
        Nav.SelectedItem = index >= 0 ? Nav.MenuItems[index]
            : e.SourcePageType == typeof(AccountPage) ? Nav.FooterMenuItems[1]
            : e.SourcePageType == typeof(SettingsPage) ? Nav.SettingsItem : null;
        _syncingSelection = false;
    }

    private void Pages_NavigationFailed(object sender, NavigationFailedEventArgs e) => Log.Write(e.Exception);

    private void Bar_BackRequested(TitleBar sender, object args) => GoBack();

    private void Bar_PaneToggleRequested(TitleBar sender, object args) => Nav.IsPaneOpen = !Nav.IsPaneOpen;

    private void BackKey(KeyboardAccelerator sender, KeyboardAcceleratorInvokedEventArgs args)
    {
        GoBack();
        args.Handled = true;
    }

    private void ForwardKey(KeyboardAccelerator sender, KeyboardAcceleratorInvokedEventArgs args)
    {
        GoForward();
        args.Handled = true;
    }

    private void FindKey(KeyboardAccelerator sender, KeyboardAcceleratorInvokedEventArgs args)
    {
        SearchBox.Focus(FocusState.Keyboard);
        args.Handled = true;
    }

    private void SearchBox_QuerySubmitted(AutoSuggestBox sender, AutoSuggestBoxQuerySubmittedEventArgs args)
    {
        var query = args.QueryText.Trim();
        if (query.Length == 0) return;
        if (App.Services.Settings.Current.UnifyYouTube && YouTube.IsAddress(query))
        {
            _ = OpenYouTubeAsync(query);
            return;
        }
        App.Services.Settings.AddSearch(query);
        sender.IsSuggestionListOpen = false;
        Pages.Navigate(typeof(SearchPage), query);
    }

    private void SearchBox_GotFocus(object sender, RoutedEventArgs e)
    {
        // Not when the window starts with the focus here.
        if ((e.OriginalSource as Control)?.FocusState is FocusState.Pointer or FocusState.Keyboard) SuggestSearches();
    }

    private void SearchBox_TextChanged(AutoSuggestBox sender, AutoSuggestBoxTextChangedEventArgs args)
    {
        if (args.Reason == AutoSuggestionBoxTextChangeReason.UserInput) SuggestSearches();
    }

    /// <summary>Earlier searches that contain what has been typed so far.</summary>
    private void SuggestSearches()
    {
        var typed = SearchBox.Text.Trim();
        var searches = App.Services.Settings.Current.Searches
            .Where(q => q.Contains(typed, StringComparison.CurrentCultureIgnoreCase) && !q.Equals(typed, StringComparison.CurrentCultureIgnoreCase)).ToList();
        SearchBox.ItemsSource = Items.From(searches);
        SearchBox.IsSuggestionListOpen = searches.Count > 0;
    }

    private async void OpenMedia_Tapped(object sender, TappedRoutedEventArgs e) => await OpenMediaAsync();

    private async void OpenMedia_KeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (e.Key is not (VirtualKey.Enter or VirtualKey.Space)) return;
        e.Handled = true;
        await OpenMediaAsync();
    }

    private async Task OpenMediaAsync()
    {
        var address = new TextBox { Header = "Video address", PlaceholderText = "https://" };
        var dialog = new ContentDialog
        {
            XamlRoot = Root.XamlRoot,
            RequestedTheme = Root.RequestedTheme,
            Title = "Open media",
            Content = address,
            PrimaryButtonText = "Play address",
            SecondaryButtonText = "Choose a file",
            CloseButtonText = "Cancel",
            DefaultButton = ContentDialogButton.Primary,
            IsPrimaryButtonEnabled = false,
        };
        Uri? uri = null;
        address.TextChanged += (_, _) => dialog.IsPrimaryButtonEnabled =
            Uri.TryCreate(address.Text.Trim(), UriKind.Absolute, out uri) && uri.Scheme is "http" or "https";

        switch (await dialog.ShowAsync())
        {
            case ContentDialogResult.Primary when uri is not null:
                PlayLoose(uri.AbsoluteUri, Path.GetFileName(uri.LocalPath) is { Length: > 0 } name ? name : uri.Host);
                break;
            case ContentDialogResult.Secondary:
                var picker = new Microsoft.Windows.Storage.Pickers.FileOpenPicker(AppWindow.Id);
                foreach (var extension in OpenRequest.VideoTypes)
                    picker.FileTypeFilter.Add(extension);
                if (await picker.PickSingleFileAsync() is { } file) PlayLoose(new Uri(file.Path).AbsoluteUri, Path.GetFileName(file.Path));
                break;
        }
    }

    private void PlayLoose(string url, string name)
    {
        var item = new MediaItem { Id = url, Type = "file", Name = name };
        Play(new PlayerRequest(new PlaybackTarget(item, url), url));
    }
}
