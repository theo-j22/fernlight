using System.ComponentModel;
using System.Diagnostics;
using Fernlight.App.Services;
using Fernlight.Core;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Fernlight.App.Controls;

/// <summary>One saved or unfinished video.</summary>
public sealed partial class DownloadCard : UserControl
{
    private Download _download;

    public DownloadCard(Download download)
    {
        InitializeComponent();
        _download = download;
        Heading.Text = download.Item.Name;
        Subheading.Text = Ui.Join(download.Target.Subtitle, download.Source.AddonName, download.Source.Name?.ReplaceLineEndings(" "));
        Artwork.Show(Poster, download.Item.Poster, Artwork.WidthFor(download.Item.Shape));
        Show(download);
    }

    public void Show(Download download)
    {
        _download = download;
        var missing = download.State == DownloadState.Done && !download.IsPlayable;
        var watched = download.State == DownloadState.Done ? App.Services.Progress.Find(download.Target) : null;
        Bar.Value = watched?.Fraction ?? download.Fraction;
        Bar.Visibility = Ui.When(download.State != DownloadState.Done || watched is { Completed: false });
        Bar.IsIndeterminate = download.State == DownloadState.Running && (download.Total is null || (download.Bytes == 0 && download.BytesPerSecond == 0));
        Bar.ShowPaused = download.State == DownloadState.Paused;
        Bar.ShowError = download.State == DownloadState.Failed;

        var size = download.Total is { } total && download.State != DownloadState.Done ? $"{Ui.Size(download.Bytes)} of {Ui.Size(total)}" : Ui.Size(download.Bytes);
        Status.Text = download.State switch
        {
            DownloadState.Waiting => Ui.Join("Waiting", download.Bytes > 0 ? size : null),
            DownloadState.Running when download.Problem is { } problem => Ui.Join(size, problem),
            DownloadState.Running => Ui.Join(size, download.BytesPerSecond > 0 ? $"{download.BytesPerSecond / 1e6:0.0} MB/s" : null, Left(download),
                download.Peers is { } peers ? peers == 0 ? "Looking for people who share this torrent" : $"{peers} connected" : null),
            DownloadState.Paused => Ui.Join("Paused", size),
            DownloadState.Failed => download.Problem ?? "This download failed.",
            _ when missing => "The file is no longer there.",
            _ => Ui.Join(size, download.Subtitles.Count > 0 ? $"{download.Subtitles.Count} subtitle files" : null, watched is { Completed: true } ? "Watched" : watched is not null ? Ui.Left(watched) : null),
        };
        Main.Content = download.State switch
        {
            DownloadState.Waiting or DownloadState.Running => "Pause",
            DownloadState.Paused => "Resume",
            DownloadState.Failed => "Try again",
            _ => "Play",
        };
        Main.IsEnabled = !missing;
        FolderItem.IsEnabled = download.IsPlayable;
        RemoveItem.Text = download.State == DownloadState.Done ? "Delete from this PC" : "Cancel and delete";
    }

    private static string? Left(Download download)
    {
        if (download.Total is not { } total || download.BytesPerSecond <= 0) return null;
        var time = TimeSpan.FromSeconds((double)(total - download.Bytes) / download.BytesPerSecond);
        return time.TotalHours >= 1 ? $"{(int)time.TotalHours} h {time.Minutes} min left" : time.TotalMinutes >= 1 ? $"{(int)time.TotalMinutes} min left" : "less than a minute left";
    }

    private void Main_Click(object sender, RoutedEventArgs e)
    {
        var downloads = App.Services.Downloads;
        if (_download.State == DownloadState.Done) App.Shell.Play(_download);
        else if (_download.IsActive) downloads.Pause(_download.Id);
        else downloads.Resume(_download.Id);
    }

    private void Details_Click(object sender, RoutedEventArgs e) => App.Shell.ShowDetails(_download.Item);

    private void Folder_Click(object sender, RoutedEventArgs e)
    {
        try { using var explorer = Process.Start(new ProcessStartInfo("explorer.exe", $"/select,\"{_download.File}\"")); }
        catch (Win32Exception error) { Log.Write(error); }
    }

    private async void Remove_Click(object sender, RoutedEventArgs e)
    {
        if (_download.IsPlayable)
        {
            var dialog = new ContentDialog
            {
                XamlRoot = XamlRoot,
                RequestedTheme = ActualTheme,
                Title = "Delete this video?",
                Content = new TextBlock { Text = $"{Ui.Join(_download.Item.Name, _download.Target.Subtitle)} will be deleted from this PC. You can save it again later.", TextWrapping = TextWrapping.Wrap },
                PrimaryButtonText = "Delete",
                CloseButtonText = "Cancel",
                DefaultButton = ContentDialogButton.Close,
            };
            if (await dialog.ShowAsync() != ContentDialogResult.Primary) return;
            App.Shell.StopPlaying(_download); // Windows does not delete a file that is open.
        }
        App.Services.Downloads.Remove(_download.Id);
    }
}
