using Fernlight.App.Controls;
using Fernlight.App.Services;
using Fernlight.Core;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Navigation;

namespace Fernlight.App.Pages;

/// <summary>Searches YouTube, suggests videos, and shows what is new in the channels that are followed.</summary>
public sealed partial class YouTubePage : Page
{
    private const int MaxBegun = 20, MaxLatest = 30;
    private static readonly TimeSpan Fresh = TimeSpan.FromMinutes(15);
    private string _query = "";
    private string? _shownChannels;
    private DateTimeOffset _latestAt, _suggestedAt;
    private bool _popular;
    private bool _opening, _mixed;

    public YouTubePage()
    {
        InitializeComponent();
        Found.Attach(Scroller);
    }

    protected override void OnNavigatedTo(NavigationEventArgs e)
    {
        App.Services.Progress.Changed += Queue;
        App.Services.YouTubeFollows.Changed += Queue;
        ShowStart();
    }

    protected override void OnNavigatedFrom(NavigationEventArgs e)
    {
        App.Services.Progress.Changed -= Queue;
        App.Services.YouTubeFollows.Changed -= Queue;
    }

    private void Queue() => DispatcherQueue.TryEnqueue(ShowStart);

    /// <summary>What is there without a search.</summary>
    private void ShowStart()
    {
        var searching = _query.Length > 0;
        Kinds.Visibility = Ui.When(searching);
        Start.Visibility = Ui.When(!searching);
        if (searching) return;

        var history = App.Services.Progress.YouTubeHistory();
        var begun = history.Where(p => !p.Completed).Take(MaxBegun).ToList();
        var channels = App.Services.YouTubeFollows.Channels;
        Strip.Fill(Begun, "Continue watching", begun);
        Strip.Fill(Followed, "Channels you follow", channels);
        Hint.Text = string.Join(' ', new[] { history.Count == 0 ? "These are popular now. Once you have watched something, videos like it show up here." : null,
            channels.Count == 0 ? "Choose + below a video to follow its channel. New videos of the channels you follow then show up here." : null }.OfType<string>());
        Hint.Visibility = Ui.WhenText(Hint.Text);
        SuggestedTitle.Text = history.Count == 0 ? "Popular now" : "Suggested for you";

        // Both look again after a while, but keep the place when the user only comes back from a video.
        var names = string.Join(' ', channels.Select(c => c.Id));
        if (names != _shownChannels || DateTimeOffset.Now - _latestAt >= Fresh)
        {
            (_shownChannels, _latestAt) = (names, DateTimeOffset.Now);
            _ = ShowLatestAsync(names, channels);
        }
        if (_popular == (history.Count == 0) && DateTimeOffset.Now - _suggestedAt < Fresh) return;
        (_popular, _suggestedAt) = (history.Count == 0, DateTimeOffset.Now);
        var seeds = _mixed ? history.Take(MaxBegun).OrderBy(_ => Random.Shared.Next()).Concat(history.Skip(MaxBegun)) : history;
        _mixed = false;
        Found.Open(App.Services.YouTubeSuggestions.For([.. seeds.Select(YouTubeVideo.From)]), "YouTube has no suggestions right now.");
    }

    private async Task ShowLatestAsync(string names, IReadOnlyList<YouTubeChannel> channels)
    {
        IReadOnlyList<YouTubeVideo> videos = [];
        try
        {
            if (channels.Count > 0) videos = await Task.Run(() => App.Services.YouTube.GetLatestAsync(channels, CancellationToken.None));
        }
        catch (ServiceException error)
        {
            Log.Write(error);
            _latestAt = DateTimeOffset.Now - Fresh + TimeSpan.FromMinutes(1); // Tries again soon.
            return;
        }
        if (names == _shownChannels) Strip.Fill(Latest, "New from your channels", [.. videos.Take(MaxLatest)]);
    }

    private async void Query_QuerySubmitted(AutoSuggestBox sender, AutoSuggestBoxQuerySubmittedEventArgs args)
    {
        var text = args.QueryText.Trim();
        if (text.Length == 0 || _opening) return;
        if (!YouTube.IsAddress(text))
        {
            _query = text;
            Search();
            return;
        }
        _opening = true;
        await App.Shell.OpenYouTubeAsync(text);
        _opening = false;
    }

    /// <summary>Asks YouTube again, and begins with other videos of the history, so that the suggestions differ.</summary>
    private void Refresh_Click(object sender, RoutedEventArgs e)
    {
        if (_query.Length > 0)
        {
            Search();
            return;
        }
        App.Services.YouTube.ForgetLatest();
        App.Services.YouTubeSuggestions.Forget();
        (_latestAt, _suggestedAt, _mixed) = (default, default, true);
        ShowStart();
    }

    private void Query_TextChanged(AutoSuggestBox sender, AutoSuggestBoxTextChangedEventArgs args)
    {
        if (sender.Text.Length > 0 || _query.Length == 0) return;
        // An empty box leads back to the start.
        (_query, _suggestedAt) = ("", default);
        ShowStart();
    }

    private void Kinds_SelectionChanged(SelectorBar sender, SelectorBarSelectionChangedEventArgs args)
    {
        // Fires while the page is still being built.
        if (Found is not null && _query.Length > 0) Search();
    }

    private void Search()
    {
        ShowStart();
        Scroller.ChangeView(null, 0, null, true);
        var kind = ReferenceEquals(Kinds.SelectedItem, ChannelsTab) ? YouTubeKind.Channels : ReferenceEquals(Kinds.SelectedItem, PlaylistsTab) ? YouTubeKind.Playlists : YouTubeKind.Videos;
        Found.Open(App.Services.YouTube.Search(_query, kind), "Nothing found.");
    }
}
