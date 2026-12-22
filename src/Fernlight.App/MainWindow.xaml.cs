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

        ApplyTheme();
        ColorWindowButtons();
        HandPointer.Attach(Root);
        Activated += Window_Activated;
        AppWindow.Changed += (_, _) => _player?.Dock();
        Closed += (_, _) =>
        {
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

    private void Download_Finished(Download download) => DispatcherQueue.TryEnqueue(() =>
        _tray?.Tell("Ready to watch offline", Ui.Join(download.Item.Name, download.Target.Subtitle)));

    private void ShowDownloads()
    {
        var active = App.Services.Downloads.All.Count(d => d.IsActive);
        DownloadBadge.Value = Math.Max(1, active);
        DownloadBadge.Visibility = Ui.When(active > 0);
        DisplayAwake.SetSaving(active > 0);
    }

    private void Quit()
    {
        _quitting = true;
        Close();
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

    public void ShowCatalog(CatalogRef catalog) => Pages.Navigate(typeof(CatalogPage), catalog);

    public void ShowFolder(CollectionFolder folder) => Pages.Navigate(typeof(CatalogPage), folder);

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
        if (request.Source is { } source && !request.IsLocal && request.Target.Item.Type != "file" && App.Services.Settings.Current.ReuseHours > 0)
            App.Services.Sources.Remember(request.Target, source, DateTimeOffset.Now);
        var before = _player;
        if (!stay) before?.Close();
        if (App.Services.Settings.Current.UseOtherPlayer && OtherPlayer.CanPlay(request.Url, request.Source) && OtherPlayer.Play(request.Url)) return;
        var player = _player = new PlayerWindow(this, request);
        player.Left += () => PlayerLeft?.Invoke();
        player.Closed += (_, _) =>
        {
            if (ReferenceEquals(player, _player)) _player = null;
            PlayerLeft?.Invoke();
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
    }

    public void ShowDownloadsPage() => Nav.SelectedItem = Nav.MenuItems[3];

    public void ShowAddons() => Nav.SelectedItem = Nav.MenuItems[4];

    public void GoBack()
    {
        if (Pages.CanGoBack) Pages.GoBack();
    }

    /// <summary>Catches up with other devices at startup and when the user comes back to the app.</summary>
    private async void Window_Activated(object sender, WindowActivatedEventArgs args)
    {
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
        var index = e.SourcePageType == typeof(HomePage) ? 0
            : e.SourcePageType == typeof(LibraryPage) ? 1
            : e.SourcePageType == typeof(CalendarPage) ? 2
            : e.SourcePageType == typeof(DownloadsPage) ? 3
            : e.SourcePageType == typeof(AddonsPage) ? 4 : -1;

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

    private void FindKey(KeyboardAccelerator sender, KeyboardAcceleratorInvokedEventArgs args)
    {
        SearchBox.Focus(FocusState.Keyboard);
        args.Handled = true;
    }

    private void SearchBox_QuerySubmitted(AutoSuggestBox sender, AutoSuggestBoxQuerySubmittedEventArgs args)
    {
        var query = args.QueryText.Trim();
        if (query.Length == 0) return;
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
                foreach (var extension in (string[])[".mkv", ".mp4", ".m4v", ".webm", ".avi", ".mov", ".ts", ".m2ts"])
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
