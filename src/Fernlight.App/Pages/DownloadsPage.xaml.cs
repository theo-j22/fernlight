using Fernlight.App.Controls;
using Fernlight.App.Services;
using Fernlight.Core;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Navigation;

namespace Fernlight.App.Pages;

public sealed partial class DownloadsPage : Page
{
    private readonly DispatcherTimer _clock = new() { Interval = TimeSpan.FromSeconds(1) };
    private readonly Dictionary<string, DownloadCard> _cards = [];

    public DownloadsPage()
    {
        InitializeComponent();
        _clock.Tick += (_, _) =>
        {
            if (App.Services.Downloads.HasActive) Show();
        };
    }

    protected override void OnNavigatedTo(NavigationEventArgs e)
    {
        App.Services.Downloads.Changed += Queue;
        App.Shell.PlayerLeft += Show;
        _clock.Start();
        Show();
    }

    protected override void OnNavigatedFrom(NavigationEventArgs e)
    {
        App.Services.Downloads.Changed -= Queue;
        App.Shell.PlayerLeft -= Show;
        _clock.Stop();
    }

    private void Queue() => DispatcherQueue.TryEnqueue(Show);

    private void Show()
    {
        var all = App.Services.Downloads.All;
        var mine = all.Where(d => d.Owner == App.Services.Owner).ToList();
        var active = mine.Where(d => d.State != DownloadState.Done).Reverse().ToList();
        // The title saved last comes first, with its episodes in order.
        var ready = mine.Where(d => d.State == DownloadState.Done).GroupBy(d => d.Item.Id)
            .SelectMany(g => g.OrderBy(d => d.Episode?.Season).ThenBy(d => d.Episode?.Number)).ToList();

        foreach (var gone in _cards.Keys.Except(mine.Select(d => d.Id)).ToList()) _cards.Remove(gone);
        Fill(Active, active);
        Fill(Ready, ready);
        ActiveTitle.Visibility = Ui.When(active.Count > 0);
        ReadyTitle.Visibility = Ui.When(ready.Count > 0);
        Empty.Visibility = Ui.When(mine.Count == 0);

        var others = all.Count - mine.Count;
        Space.Text = Ui.Join($"In {App.Services.DownloadFolder}", $"{Ui.Size(all.Sum(d => d.Bytes))} used", Free() is { } free ? $"{Ui.Size(free)} free" : null,
            others > 0 ? $"{others} saved with other profiles" : null);
    }

    private void Fill(StackPanel panel, List<Download> downloads)
    {
        var cards = downloads.ConvertAll(d =>
        {
            if (_cards.TryGetValue(d.Id, out var card)) card.Show(d);
            else card = _cards[d.Id] = new DownloadCard(d);
            return card;
        });
        if (panel.Children.SequenceEqual(cards)) return;
        panel.Children.Clear();
        foreach (var card in cards)
        {
            // It may still be in the other list.
            (card.Parent as StackPanel)?.Children.Remove(card);
            panel.Children.Add(card);
        }
    }

    private static long? Free()
    {
        try { return new DriveInfo(Path.GetPathRoot(App.Services.DownloadFolder)!).AvailableFreeSpace; }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException or ArgumentException) { return null; }
    }
}
