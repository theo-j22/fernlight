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
        Hdr.IsOn = settings.Current.Hdr;
        using (var hdr = new HdrWatch(App.Shell.AppWindow.Id))
            HdrText.Text = "Used from the next video on, while HDR is turned on in Windows. " + (hdr.Screen is not null
                ? "It is on for this screen." : "It is not on for this screen, so HDR videos are shown with ordinary colours.");
        Stereo.IsOn = settings.Current.Stereo;
        PauseInfo.IsOn = settings.Current.PauseInfo;
        HoldSpeed.SelectedIndex = Math.Max(0, Array.IndexOf(HoldSpeeds, settings.Current.HoldSpeed));
        Audio.Text = settings.Current.AudioLanguage;
        Subtitles.Text = settings.Current.SubtitleLanguage;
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
        Hdr.Toggled += (_, _) => settings.Update(s => s with { Hdr = Hdr.IsOn });
        Stereo.Toggled += (_, _) => settings.Update(s => s with { Stereo = Stereo.IsOn });
        PauseInfo.Toggled += (_, _) => settings.Update(s => s with { PauseInfo = PauseInfo.IsOn });
        HoldSpeed.SelectionChanged += (_, _) => settings.Update(s => s with { HoldSpeed = HoldSpeeds[Math.Max(0, HoldSpeed.SelectedIndex)] });
        Hardware.Toggled += (_, _) => settings.Update(s => s with { HardwareDecoding = Hardware.IsOn });
        Debrid.Toggled += (_, _) => settings.Update(s => s with { UseDebrid = Debrid.IsOn });
        SkipTimes.Toggled += (_, _) => settings.Update(s => s with { SkipTimes = SkipTimes.IsOn });
        ServerRows.Toggled += (_, _) => settings.Update(s => s with { ServerRows = ServerRows.IsOn });
        Torrents.Toggled += (_, _) => settings.Update(s => s with { AllowTorrents = Torrents.IsOn });
    }

    protected override void OnNavigatingFrom(NavigatingCancelEventArgs e) =>
        App.Services.Settings.Update(s => s with { AudioLanguage = Audio.Text.Trim(), SubtitleLanguage = Subtitles.Text.Trim(), SourceWords = SourceWords.Text.Trim() });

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
            var (up, down) = (Arrow("\uE74A", "Move up", index > 0, -1), Arrow("\uE74B", "Move down", index + 1 < _rows.Count, 1));
            Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(shown, $"Show {catalog.Title}");
            shown.Click += (_, _) => Change(index, r => r with { Hidden = shown.IsChecked != true });
            name.TextChanged += (_, _) => Change(index, r => r with { Name = name.Text.Trim() });

            var line = new Grid { ColumnSpacing = 8, ColumnDefinitions = { new() { Width = GridLength.Auto }, new(), new() { Width = GridLength.Auto }, new() { Width = GridLength.Auto } } };
            foreach (var (part, column) in ((FrameworkElement, int)[])[(shown, 0), (name, 1), (up, 2), (down, 3)])
            {
                Grid.SetColumn(part, column);
                line.Children.Add(part);
            }
            HomeRows.Children.Add(line);

            Button Arrow(string glyph, string label, bool enabled, int step)
            {
                var button = new Button { Content = new FontIcon { Glyph = glyph, FontSize = 14 }, IsEnabled = enabled };
                Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(button, label);
                button.Click += (_, _) =>
                {
                    (_rows[index], _rows[index + step]) = (_rows[index + step], _rows[index]);
                    SaveRows();
                    ShowRows();
                };
                return button;
            }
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
            : $"{name} is in the player's More menu. Fernlight does not learn how far you watched there. Torrents and links that need extra headers still play here.";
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
