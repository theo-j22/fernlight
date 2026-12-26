using Fernlight.App.Services;
using Fernlight.Core;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Navigation;

namespace Fernlight.App.Pages;

public sealed partial class LibraryPage : Page
{
    private const string Everything = "Everything";
    // Coming back from a title finds the page as it was left.
    private static (WatchStatus? List, string? Type, int Order, string Words, bool HideWatched) _last;
    private List<string> _types = [];
    private bool _ready;

    public LibraryPage() => InitializeComponent();

    protected override void OnNavigatedTo(NavigationEventArgs e)
    {
        if (e.NavigationMode != NavigationMode.Back) _last.Words = "";
        _types = [.. App.Services.Library.Entries.Select(x => x.Item.Type).Distinct().Order()];
        Kind.ItemsSource = Items.From(_types.Select(CatalogRef.TypeLabel).Prepend(Everything));
        Kind.SelectedIndex = _last.Type is null ? 0 : _types.IndexOf(_last.Type) + 1;
        Order.SelectedIndex = _last.Order;
        Words.Text = _last.Words;
        HideWatched.IsChecked = _last.HideWatched;
        foreach (var list in (WatchStatus?[])[null, .. LibraryLists.All]) Lists.Items.Add(new SelectorBarItem { Text = list is { } status ? LibraryLists.Name(status) : "All" });
        Lists.SelectedItem = Lists.Items[_last.List is { } last ? (int)last + 1 : 0];
        _ready = true;
        Show();
        App.Services.Library.Changed += Library_Changed;
        TitleActions.Marked += Show;
    }

    protected override void OnNavigatedFrom(NavigationEventArgs e)
    {
        App.Services.Library.Changed -= Library_Changed;
        TitleActions.Marked -= Show;
    }

    private void Library_Changed() => DispatcherQueue.TryEnqueue(Show);

    private void Lists_SelectionChanged(SelectorBar sender, SelectorBarSelectionChangedEventArgs args) => Show();
    private void Filter_Changed(object sender, SelectionChangedEventArgs e) => Show();
    private void Words_TextChanged(object sender, TextChangedEventArgs e) => Show();
    private void HideWatched_Click(object sender, RoutedEventArgs e) => Show();

    private void Show()
    {
        if (!_ready || Kind.SelectedIndex < 0 || Order.SelectedIndex < 0 || Lists.SelectedItem is null) return;
        var list = Lists.Items.IndexOf(Lists.SelectedItem);
        _last = (list > 0 ? LibraryLists.All[list - 1] : null, Kind.SelectedIndex > 0 ? _types[Kind.SelectedIndex - 1] : null, Order.SelectedIndex, Words.Text, HideWatched.IsChecked == true);

        var all = App.Services.Library.Entries;
        var entries = LibraryView.Of(all, _last.Type, _last.List, _last.Words, (LibraryOrder)_last.Order, _last.HideWatched ? e => TitleActions.IsWatched(e.Item) : null);
        var items = entries.Select(e => e.Item).ToList();
        // Keeping unchanged cards lets a poster return to the one it came from.
        if (Grid.ItemsSource is not List<object> shown || !shown.SequenceEqual(items)) Grid.ItemsSource = Items.From(items);
        Empty.Text = all.Count == 0 ? "Nothing saved yet. Right-click a poster, or open a title, and choose Add to library." : "Nothing in your library fits this.";
        Empty.Visibility = Ui.When(items.Count == 0);
    }
}
