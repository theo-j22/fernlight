using Fernlight.Core;
using Microsoft.UI.Xaml.Controls;
using Windows.ApplicationModel.DataTransfer;

namespace Fernlight.App.Services;

/// <summary>What the user can do with something at YouTube.</summary>
internal static class YouTubeActions
{
    private static readonly TimeSpan Limit = TimeSpan.FromSeconds(20);

    /// <param name="open">What a click on its card does.</param>
    /// <param name="tell">Shows a message where the user is looking.</param>
    public static MenuFlyout Menu(YouTubeItem item, Action open, Action<string> tell, bool inPlayer = false)
    {
        var menu = new MenuFlyout();
        var video = item as YouTubeVideo;
        Add(video is not null ? "Play" : "Open", video is not null ? "\uE768" : "\uE8A7", open);
        if (video is not null)
        {
            AddChannel(menu.Items, video, tell, inPlayer);
            if (App.Services.Progress.Find(video.Target) is not null)
                Add("Remove from history", "\uE74D", () => App.Services.Progress.SetWatched(video.Target, false, DateTimeOffset.Now));
        }
        if (item is YouTubeChannel channel)
        {
            var follows = App.Services.YouTubeFollows.Contains(channel.Id);
            Add(follows ? "Stop following" : "Follow in Fernlight", follows ? "\uE738" : "\uE710", () => App.Services.YouTubeFollows.Toggle(channel));
        }
        menu.Items.Add(new MenuFlyoutSeparator());
        Add("Copy link", "\uE8C8", () =>
        {
            var link = new DataPackage();
            link.SetText(item.Page);
            Clipboard.SetContent(link);
        });
        Add("Open in your browser", "\uE774", async () => await Windows.System.Launcher.LaunchUriAsync(new Uri(item.Page)));
        return menu;

        void Add(string text, string glyph, Action choose) => menu.Items.Add(TitleActions.Item(text, glyph, choose));
    }

    /// <summary>Follow its channel, and go there.</summary>
    public static void AddChannel(IList<MenuFlyoutItemBase> items, YouTubeVideo video, Action<string> tell, bool inPlayer)
    {
        if (video.Channel.Length == 0) return;
        var follows = App.Services.YouTubeFollows.Contains(video);
        items.Add(TitleActions.Item(FollowText(video, follows), follows ? "\uE738" : "\uE710", () => ToggleFollow(video, tell)));
        items.Add(TitleActions.Item("Go to channel", "\uE77B", async () =>
        {
            if (await FindChannelAsync(video, tell) is not { } channel) return;
            App.Shell.ShowYouTube(channel);
            if (inPlayer) App.Shell.ComeForward();
        }));
    }

    public static string FollowText(YouTubeVideo video, bool follows) => follows ? $"Stop following {video.Channel}" : $"Follow {video.Channel}";

    public static async void ToggleFollow(YouTubeVideo video, Action<string> tell)
    {
        var follows = App.Services.YouTubeFollows;
        if (follows.Contains(video))
        {
            follows.Toggle(follows.Channels.First(c => video.ChannelId is { } id ? c.Id == id : c.Title == video.Channel));
            tell($"You no longer follow {video.Channel}");
            return;
        }
        if (await FindChannelAsync(video, tell) is not { } channel) return;
        if (!follows.Contains(channel.Id)) follows.Toggle(channel);
        tell($"You follow {channel.Title}. Its new videos are on the YouTube page.");
    }

    private static async Task<YouTubeChannel?> FindChannelAsync(YouTubeVideo video, Action<string> tell)
    {
        using var limit = new CancellationTokenSource(Limit);
        try { return await Task.Run(() => App.Services.YouTube.GetChannelAsync(video, limit.Token)); }
        catch (ServiceException error) { tell(error.Message); }
        catch (OperationCanceledException) { tell("YouTube took too long to answer."); }
        return null;
    }
}
