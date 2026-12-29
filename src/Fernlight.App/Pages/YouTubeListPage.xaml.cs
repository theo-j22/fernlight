using Fernlight.App.Services;
using Fernlight.Core;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Navigation;

namespace Fernlight.App.Pages;

/// <summary>The videos of a channel or a playlist.</summary>
public sealed partial class YouTubeListPage : Page
{
    private readonly CancellationTokenSource _leaving = new();
    private YouTubeChannel? _channel;

    public YouTubeListPage()
    {
        InitializeComponent();
        Found.Attach(Scroller);
    }

    protected override void OnNavigatedTo(NavigationEventArgs e)
    {
        var item = (YouTubeItem)e.Parameter;
        Heading.Text = item.Title;
        _channel = item as YouTubeChannel;
        Portrait.Visibility = Follow.Visibility = Ui.When(_channel is not null);
        About.Text = _channel is not null ? "Channel" : Ui.Join("Playlist", (item as YouTubePlaylist)?.Channel);
        Found.Open(item is YouTubePlaylist list ? App.Services.YouTube.Videos(list) : App.Services.YouTube.Uploads(_channel!), "There are no videos here.");
        if (_channel is null) return;
        ShowFollowed();
        Artwork.Show(Picture, _channel.Picture, 72);
        // A video only names its channel.
        if (_channel.Picture is null) _ = LoadPictureAsync(_channel.Id);
    }

    protected override void OnNavigatedFrom(NavigationEventArgs e)
    {
        _leaving.Cancel();
        Found.Open(null);
    }

    private async Task LoadPictureAsync(string id)
    {
        try
        {
            var found = await Task.Run(() => App.Services.YouTube.GetChannelAsync(id, _leaving.Token));
            if (_leaving.IsCancellationRequested) return;
            _channel = found;
            Heading.Text = found.Title;
            Artwork.Show(Picture, found.Picture, 72);
        }
        catch (Exception error) when (error is ServiceException or OperationCanceledException) { } // The videos are what counts.
    }

    private void ShowFollowed()
    {
        Follow.IsChecked = App.Services.YouTubeFollows.Contains(_channel!.Id);
        Follow.Content = Follow.IsChecked == true ? "Following" : "Follow";
    }

    private void Follow_Click(object sender, RoutedEventArgs e)
    {
        App.Services.YouTubeFollows.Toggle(_channel!);
        ShowFollowed();
    }
}
