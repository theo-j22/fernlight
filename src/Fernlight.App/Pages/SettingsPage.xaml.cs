using Fernlight.App.Controls;
using Fernlight.App.Playback;
using Fernlight.App.Services;
using Fernlight.Core;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Navigation;

namespace Fernlight.App.Pages;

public sealed partial class SettingsPage : Page
{
    private static readonly int[] ReuseHours = [0, 1, 6, 24, 168];
    private static readonly double[] HoldSpeeds = [0, 1.5, 2, 3];

    public SettingsPage()
    {
        InitializeComponent();
        var settings = App.Services.Settings;
        Theme.SelectedItem = settings.Current.Theme;
        Engine.SelectedIndex = settings.Current.UseMpv ? 1 : 0;
        ShowMpvMissing();
        Hardware.IsOn = settings.Current.HardwareDecoding;
        Torrents.IsOn = settings.Current.AllowTorrents;
        TorrentText.Text = MainWindow.TorrentNotice;
        ShowFolder();
        Debrid.IsOn = settings.Current.UseDebrid;
        SkipTimes.IsOn = settings.Current.SkipTimes;
        ServerRows.IsOn = settings.Current.ServerRows;
        AccentColor.ItemsSource = Items.From([SystemColor, .. Accent.Choices.Select(c => c.Name)]);
        AccentColor.SelectedItem = settings.Current.Accent is { Length: > 0 } accent ? accent : SystemColor;
        CloseToTray.IsOn = settings.Current.CloseToTray;
        ShowNext.IsOn = settings.Current.ShowNext;
        Upscaling.SelectedIndex = (int)settings.Current.Upscaling;
        UseOther.IsOn = settings.Current.UseOtherPlayer;
        ShowOther();
        _rows = [.. HomeRow.Arrange(App.Services.Addons.HomeCatalogs(), settings.Current.HomeRows)];
        ShowRows();
        PosterSize.Value = settings.Current.PosterPercent;
        PosterCorner.Value = settings.Current.PosterCorner;
        PosterText.IsOn = !settings.Current.HidePosterText;
        ShowSlides.IsOn = settings.Current.ShowSlides;
        ShowContinue.IsOn = settings.Current.ShowContinue;
        ContinueClick.SelectedIndex = settings.Current.ContinuePlays ? 1 : 0;
        HideUnwatched.IsOn = settings.Current.HideUnwatched;
        KeepSearches.IsOn = settings.Current.RememberSearches;
        ForgetSearches.IsEnabled = settings.Current.Searches.Count > 0;
        SourceMode.SelectedIndex = (int)settings.Current.SourceMode;
        SourceWords.Text = settings.Current.SourceWords;
        ShowSourceWords();
        Reuse.SelectedIndex = Math.Max(0, Array.IndexOf(ReuseHours, settings.Current.ReuseHours));
        AutoNext.IsOn = settings.Current.AutoNext;
        YouTubeAutoNext.IsOn = settings.Current.YouTubeAutoNext;
        ShowUpcoming.IsOn = settings.Current.ShowUpcoming;
        UnifyYouTube.IsOn = settings.Current.UnifyYouTube;
        YouTubeHoverPlay.IsOn = settings.Current.YouTubeHoverPlay;
        Hdr.IsOn = settings.Current.Hdr;
        using (var hdr = new HdrWatch(App.Shell.AppWindow.Id))
            HdrText.Text = "Used from the next video on, while HDR is turned on in Windows. " + (hdr.Screen is not null
                ? "It is on for this screen." : "It is not on for this screen, so HDR videos are shown with ordinary colours.");
        Stereo.IsOn = settings.Current.Stereo;
        PauseInfo.IsOn = settings.Current.PauseInfo;
        HoldSpeed.SelectedIndex = Math.Max(0, Array.IndexOf(HoldSpeeds, settings.Current.HoldSpeed));
        Audio.Text = settings.Current.AudioLanguage;
        Subtitles.Text = settings.Current.SubtitleLanguage;
        CheckUpdates.IsOn = settings.Current.CheckUpdates;
        MatchRate.IsOn = settings.Current.MatchRefreshRate;
        AutoSkip.IsOn = settings.Current.AutoSkip;
        OfferNext.IsOn = settings.Current.OfferNext;
        Previews.IsOn = settings.Current.Previews;
        Passthrough.IsOn = settings.Current.Passthrough;
        NotifyEpisodes.IsOn = settings.Current.NotifyEpisodes;
        JumpList.IsOn = settings.Current.JumpList;
        Gamepad.IsOn = settings.Current.Gamepad;
        _ratings = [.. Ratings.Known.OrderBy(k => settings.Current.RatingSites.Index().Where(r => r.Item == k.Source).Select(r => r.Index).FirstOrDefault(int.MaxValue))
            .Select(k => (k.Source, k.Site, settings.Current.RatingSites.Count == 0 || settings.Current.RatingSites.Contains(k.Source)))];
        ShowRatings();
        var signedIn = App.Services.Account.Session is not null;
        DataPath.Text = $"The app's files on this PC are in {AppServices.DataFolder}";
        // While signed in this would also erase the history on every other device.
        ClearButton.Visibility = Ui.When(!signedIn);

        Theme.SelectionChanged += (_, _) =>
        {
            settings.Update(s => s with { Theme = Theme.SelectedItem as string ?? s.Theme });
            App.Shell.ApplyTheme();
        };
        Engine.SelectionChanged += (_, _) =>
        {
            settings.Update(s => s with { UseMpv = Engine.SelectedIndex == 1 });
            ShowMpvMissing();
        };
        AccentColor.SelectionChanged += (_, _) => settings.Update(s => s with { Accent = AccentColor.SelectedItem is string name && name != SystemColor ? name : "" });
        CloseToTray.Toggled += (_, _) => settings.Update(s => s with { CloseToTray = CloseToTray.IsOn });
        ShowNext.Toggled += (_, _) => settings.Update(s => s with { ShowNext = ShowNext.IsOn });
        Upscaling.SelectionChanged += (_, _) => settings.Update(s => s with { Upscaling = (Core.Upscaling)Math.Max(0, Upscaling.SelectedIndex) });
        UseOther.Toggled += (_, _) => settings.Update(s => s with { UseOtherPlayer = UseOther.IsOn });
        PosterSize.ValueChanged += (_, e) => settings.Update(s => s with { PosterPercent = (int)e.NewValue });
        PosterCorner.ValueChanged += (_, e) => settings.Update(s => s with { PosterCorner = (int)e.NewValue });
        PosterText.Toggled += (_, _) => settings.Update(s => s with { HidePosterText = !PosterText.IsOn });
        ShowSlides.Toggled += (_, _) => settings.Update(s => s with { ShowSlides = ShowSlides.IsOn });
        ShowContinue.Toggled += (_, _) => settings.Update(s => s with { ShowContinue = ShowContinue.IsOn });
        ContinueClick.SelectionChanged += (_, _) => settings.Update(s => s with { ContinuePlays = ContinueClick.SelectedIndex == 1 });
        HideUnwatched.Toggled += (_, _) => settings.Update(s => s with { HideUnwatched = HideUnwatched.IsOn });
        KeepSearches.Toggled += (_, _) => settings.Update(s => s with { RememberSearches = KeepSearches.IsOn });
        SourceMode.SelectionChanged += (_, _) =>
        {
            settings.Update(s => s with { SourceMode = (Core.SourceMode)Math.Max(0, SourceMode.SelectedIndex) });
            ShowSourceWords();
        };
        Reuse.SelectionChanged += (_, _) => settings.Update(s => s with { ReuseHours = ReuseHours[Math.Max(0, Reuse.SelectedIndex)] });
        AutoNext.Toggled += (_, _) => settings.Update(s => s with { AutoNext = AutoNext.IsOn });
        YouTubeAutoNext.Toggled += (_, _) => settings.Update(s => s with { YouTubeAutoNext = YouTubeAutoNext.IsOn });
        ShowUpcoming.Toggled += (_, _) => settings.Update(s => s with { ShowUpcoming = ShowUpcoming.IsOn });
        UnifyYouTube.Toggled += (_, _) => settings.Update(s => s with { UnifyYouTube = UnifyYouTube.IsOn });
        YouTubeHoverPlay.Toggled += (_, _) => settings.Update(s => s with { YouTubeHoverPlay = YouTubeHoverPlay.IsOn });
        Hdr.Toggled += (_, _) => settings.Update(s => s with { Hdr = Hdr.IsOn });
        Stereo.Toggled += (_, _) => settings.Update(s => s with { Stereo = Stereo.IsOn });
        PauseInfo.Toggled += (_, _) => settings.Update(s => s with { PauseInfo = PauseInfo.IsOn });
        HoldSpeed.SelectionChanged += (_, _) => settings.Update(s => s with { HoldSpeed = HoldSpeeds[Math.Max(0, HoldSpeed.SelectedIndex)] });
        Hardware.Toggled += (_, _) => settings.Update(s => s with { HardwareDecoding = Hardware.IsOn });
        Debrid.Toggled += (_, _) => settings.Update(s => s with { UseDebrid = Debrid.IsOn });
        SkipTimes.Toggled += (_, _) => settings.Update(s => s with { SkipTimes = SkipTimes.IsOn });
        ServerRows.Toggled += (_, _) => settings.Update(s => s with { ServerRows = ServerRows.IsOn });
        CheckUpdates.Toggled += (_, _) => settings.Update(s => s with { CheckUpdates = CheckUpdates.IsOn });
        MatchRate.Toggled += (_, _) => settings.Update(s => s with { MatchRefreshRate = MatchRate.IsOn });
        AutoSkip.Toggled += (_, _) => settings.Update(s => s with { AutoSkip = AutoSkip.IsOn });
        OfferNext.Toggled += (_, _) => settings.Update(s => s with { OfferNext = OfferNext.IsOn });
        Previews.Toggled += (_, _) => settings.Update(s => s with { Previews = Previews.IsOn });
        Passthrough.Toggled += (_, _) => settings.Update(s => s with { Passthrough = Passthrough.IsOn });
        NotifyEpisodes.Toggled += (_, _) => settings.Update(s => s with { NotifyEpisodes = NotifyEpisodes.IsOn });
        JumpList.Toggled += (_, _) =>
        {
            settings.Update(s => s with { JumpList = JumpList.IsOn });
            Services.JumpList.Update();
        };
        Gamepad.Toggled += (_, _) => settings.Update(s => s with { Gamepad = Gamepad.IsOn });
        Torrents.Toggled += (_, _) => settings.Update(s => s with { AllowTorrents = Torrents.IsOn });
    }

    protected override void OnNavigatingFrom(NavigatingCancelEventArgs e) =>
        App.Services.Settings.Update(s => s with { AudioLanguage = Audio.Text.Trim(), SubtitleLanguage = Subtitles.Text.Trim(), SourceWords = SourceWords.Text.Trim() });

    private StackPanel[] Sections => [GeneralPart, HomePart, PlaybackPart, SoundPart, SourcesPart, WindowsPart, AboutPart];

    private void Parts_SelectionChanged(SelectorBar sender, SelectorBarSelectionChangedEventArgs args) => ShowParts();
    private void Search_TextChanged(object sender, TextChangedEventArgs e) => ShowParts();

    /// <summary>One page of settings, or all that fit the search.</summary>
    private void ShowParts()
    {
        // Fires while the page is still being built.
        if (AboutPart is null) return;
        var words = Search.Text.Split(' ', StringSplitOptions.RemoveEmptyEntries);
        var chosen = Parts.Items.IndexOf(Parts.SelectedItem);
        var found = false;
        foreach (var (index, section) in Sections.Index())
        {
            var any = false;
            foreach (var setting in section.Children.OfType<Setting>())
            {
                var fits = setting.Fits(words);
                setting.Visibility = Ui.When(fits);
                any |= fits;
            }
            section.Visibility = Ui.When(words.Length > 0 ? any : index == chosen);
            found |= any;
        }
        Parts.Visibility = Ui.When(words.Length == 0);
        NothingFound.Visibility = Ui.When(!found);
    }

    private async void CheckNow_Click(object sender, RoutedEventArgs e)
    {
        CheckNow.IsEnabled = false;
        UpdateText.Text = "Asking GitHub…";
        using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(20));
        try
        {
            var update = await Updates.FindAsync(App.Services.ServiceHttp, AppServices.Version, limit.Token);
            UpdateText.Text = update is null ? $"This is {AppServices.Version}, and there is no newer release." : $"Fernlight {update.Version} is ready.";
            if (update is not null) App.Shell.ShowUpdate(update);
        }
        catch (ServiceException error) { UpdateText.Text = error.Message; }
        catch (OperationCanceledException) { UpdateText.Text = "GitHub took too long to answer."; }
        CheckNow.IsEnabled = true;
    }

    private async void DefaultApps_Click(object sender, RoutedEventArgs e) => await Windows.System.Launcher.LaunchUriAsync(new Uri("ms-settings:defaultapps"));

    private readonly List<(string Source, string Site, bool Shown)> _ratings;

    /// <summary>One line for each rating site: shown or not, and buttons to move it.</summary>
    private void ShowRatings()
    {
        RatingSites.Children.Clear();
        foreach (var (index, (source, site, isShown)) in _ratings.Index())
        {
            var shown = new CheckBox { Content = site, IsChecked = isShown };
            shown.Click += (_, _) =>
            {
                _ratings[index] = (source, site, shown.IsChecked == true);
                SaveRatings();
            };
            RatingSites.Children.Add(Line(0, shown, Arrow(_ratings, index, -1, SavedRatings), Arrow(_ratings, index, 1, SavedRatings)));
        }

        void SavedRatings()
        {
            SaveRatings();
            ShowRatings();
        }
    }

    private void SaveRatings()
    {
        var usual = _ratings.TrueForAll(r => r.Shown) && _ratings.Select(r => r.Source).SequenceEqual(Ratings.Known.Select(k => k.Source));
        // An empty list means all of them, so none needs a name that no site has.
        IReadOnlyList<string> chosen = usual ? [] : [.. _ratings.Where(r => r.Shown).Select(r => r.Source).DefaultIfEmpty("none")];
        App.Services.Settings.Update(s => s with { RatingSites = chosen });
    }

    /// <param name="wide">The part that takes the room that the others leave.</param>
    private static Grid Line(int wide, params FrameworkElement[] parts)
    {
        var line = new Grid { ColumnSpacing = 8 };
        foreach (var (column, part) in parts.Index())
        {
            line.ColumnDefinitions.Add(new ColumnDefinition { Width = column == wide ? new GridLength(1, GridUnitType.Star) : GridLength.Auto });
            Grid.SetColumn(part, column);
            line.Children.Add(part);
        }
        return line;
    }

    /// <summary>Moves something in a list up (-1) or down (1).</summary>
    private static Button Arrow<T>(List<T> list, int index, int step, Action moved)
    {
        var button = new Button { Content = new FontIcon { Glyph = step < 0 ? "\uE74A" : "\uE74B", FontSize = 14 }, IsEnabled = index + step >= 0 && index + step < list.Count };
        Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(button, step < 0 ? "Move up" : "Move down");
        button.Click += (_, _) =>
        {
            (list[index], list[index + step]) = (list[index + step], list[index]);
            moved();
        };
        return button;
    }

    private const string SystemColor = "From Windows";
    private readonly List<(CatalogRef Catalog, HomeRow Row)> _rows;

    /// <summary>One line for each row: shown or not, its name, and buttons to move it.</summary>
    private void ShowRows()
    {
        HomeRows.Children.Clear();
        NoRows.Visibility = Ui.When(_rows.Count == 0);
        for (var i = 0; i < _rows.Count; i++)
        {
            var (index, (catalog, row)) = (i, _rows[i]);
            var shown = new CheckBox { IsChecked = !row.Hidden, MinWidth = 0 };
            var name = new TextBox { Text = row.Name, PlaceholderText = $"{catalog.Title} ({catalog.Addon.DisplayName})" };
            Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(shown, $"Show {catalog.Title}");
            shown.Click += (_, _) => Change(index, r => r with { Hidden = shown.IsChecked != true });
            name.TextChanged += (_, _) => Change(index, r => r with { Name = name.Text.Trim() });

            HomeRows.Children.Add(Line(1, shown, name, Arrow(_rows, index, -1, Moved), Arrow(_rows, index, 1, Moved)));
        }

        void Moved()
        {
            SaveRows();
            ShowRows();
        }
    }

    private void Change(int index, Func<HomeRow, HomeRow> change)
    {
        _rows[index] = (_rows[index].Catalog, change(_rows[index].Row));
        SaveRows();
    }

    /// <summary>Keeps what is known about rows of add-ons that are turned off.</summary>
    private void SaveRows() => App.Services.Settings.Update(s => s with
    {
        HomeRows = [.. _rows.Select(r => r.Row), .. s.HomeRows.Where(old => _rows.TrueForAll(r => r.Row.Key != old.Key))],
    });

    private void ShowOther()
    {
        var name = OtherPlayer.Name;
        OtherText.Text = name is null
            ? "For example VLC or MPC-HC. The player's More menu can then open a video there."
            : $"{name} is in the player's More menu. {(OtherPlayers.KindOf(App.Services.Settings.Current.OtherPlayer) == OtherPlayerKind.Unknown ? "Fernlight only learns how far you watched from VLC and mpv." : "While both are open, Fernlight notes how far you watched there.")} Torrents and links that need extra headers still play here.";
        ForgetOther.Visibility = UseOther.Visibility = Ui.When(name is not null);
    }

    private async void ChooseOther_Click(object sender, RoutedEventArgs e)
    {
        var picker = new Microsoft.Windows.Storage.Pickers.FileOpenPicker(App.Shell.AppWindow.Id);
        picker.FileTypeFilter.Add(".exe");
        if (await picker.PickSingleFileAsync() is not { } file) return;
        App.Services.Settings.Update(s => s with { OtherPlayer = file.Path });
        ShowOther();
    }

    private void ForgetOther_Click(object sender, RoutedEventArgs e)
    {
        App.Services.Settings.Update(s => s with { OtherPlayer = "", UseOtherPlayer = false });
        UseOther.IsOn = false;
        ShowOther();
    }

    private void ShowFolder() => FolderText.Text = $"Videos you save offline go to {App.Services.DownloadFolder}. Those already saved stay where they are.";

    private async void ChooseFolder_Click(object sender, RoutedEventArgs e)
    {
        var picker = new Microsoft.Windows.Storage.Pickers.FolderPicker(App.Shell.AppWindow.Id);
        if (await picker.PickSingleFolderAsync() is not { } folder) return;
        App.Services.Settings.Update(s => s with { DownloadFolder = folder.Path });
        ShowFolder();
    }

    private void ShowSourceWords() => SourceWords.Visibility = SourceWordsHelp.Visibility = Ui.When(SourceMode.SelectedIndex == 2);

    private void ShowMpvMissing() => MpvMissing.Visibility = Ui.When(Engine.SelectedIndex == 1 && Mpv.Find() is null);

    private async void ChooseMpv_Click(object sender, RoutedEventArgs e)
    {
        var picker = new Microsoft.Windows.Storage.Pickers.FileOpenPicker(App.Shell.AppWindow.Id);
        picker.FileTypeFilter.Add(".dll");
        if (await picker.PickSingleFileAsync() is not { } file) return;
        try { Mpv.Install(file.Path); }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException) { Log.Write(error); }
        ShowMpvMissing();
    }

    private void ForgetSearches_Click(object sender, RoutedEventArgs e)
    {
        App.Services.Settings.Update(s => s with { Searches = [] });
        ForgetSearches.IsEnabled = false;
    }

    private void Clear_Click(object sender, RoutedEventArgs e)
    {
        App.Services.Progress.Clear();
        ClearFlyout.Hide();
    }
}
