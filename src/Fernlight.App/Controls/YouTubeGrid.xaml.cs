using System.Collections.ObjectModel;
using Fernlight.App.Services;
using Fernlight.Core;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Fernlight.App.Controls;

/// <summary>Cards of a list at YouTube, which loads more as it is scrolled.</summary>
public sealed partial class YouTubeGrid : UserControl
{
    private CancellationTokenSource _leaving = new();
    private YouTubePages? _pages;
    private ScrollViewer? _scroller;
    private bool _busy, _more;

    public YouTubeGrid() => InitializeComponent();

    internal ObservableCollection<YouTubeItem> Items { get; } = [];

    /// <summary>The page that this scrolls with.</summary>
    public void Attach(ScrollViewer scroller)
    {
        _scroller = scroller;
        scroller.ViewChanged += (_, _) => LoadIfNear();
    }

    /// <summary>Shows another list, or none.</summary>
    /// <param name="empty">What to say if there is nothing in it.</param>
    public void Open(YouTubePages? pages, string empty = "")
    {
        _leaving.Cancel();
        _leaving = new CancellationTokenSource();
        Items.Clear();
        (_pages, _more, _busy, Empty.Text) = (pages, pages is not null, false, empty);
        Empty.Visibility = Problem.Visibility = Visibility.Collapsed;
        ShowBusy(false);
        if (pages is not null) _ = LoadMoreAsync();
    }

    private async Task LoadMoreAsync()
    {
        if (_busy || !_more || _pages is not { } pages) return;
        var leaving = _leaving;
        ShowBusy(true);
        Problem.Visibility = Visibility.Collapsed;
        try
        {
            var found = await Task.Run(() => pages.NextAsync(leaving.Token));
            if (leaving.IsCancellationRequested) return;
            foreach (var item in found ?? []) Items.Add(item);
            _more = found is not null;
            Empty.Visibility = Ui.When(!_more && Items.Count == 0);
        }
        catch (ServiceException error)
        {
            if (leaving == _leaving) (ProblemText.Text, Problem.Visibility) = (error.Message, Visibility.Visible);
        }
        catch (OperationCanceledException) { }
        catch (Exception error)
        {
            Log.Write(error);
            if (leaving == _leaving) (ProblemText.Text, Problem.Visibility) = ("This list could not be shown.", Visibility.Visible);
        }
        finally
        {
            // Another list may have been opened meanwhile, which is then loading.
            if (leaving == _leaving)
            {
                ShowBusy(false);
                // One part may not fill a large window, which then cannot be scrolled.
                DispatcherQueue.TryEnqueue(DispatcherQueuePriority.Low, LoadIfNear);
            }
        }
    }

    private void LoadIfNear()
    {
        if (_scroller is { ViewportHeight: > 0 } s && IsLoaded && Problem.Visibility == Visibility.Collapsed && s.VerticalOffset > s.ScrollableHeight - s.ViewportHeight) _ = LoadMoreAsync();
    }

    private void ShowBusy(bool on)
    {
        _busy = on;
        Waiting.Visibility = Ui.When(on && Items.Count == 0);
        Busy.IsActive = on && Items.Count > 0;
        Busy.Visibility = Ui.When(Busy.IsActive);
    }

    private void Retry_Click(object sender, RoutedEventArgs e) => _ = LoadMoreAsync();
}
