using System.Collections.ObjectModel;
using Fernlight.App.Controls;
using Fernlight.App.Services;
using Fernlight.Core;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Navigation;

namespace Fernlight.App.Pages;

public sealed partial class SearchPage : Page
{
    private readonly List<RowModel> _found = [];
    private CancellationTokenSource _search = new();
    private string? _query, _answer;

    private (string? Query, YouTubeKind Kind) _opened;
    private bool _asking;

    public SearchPage()
    {
        InitializeComponent();
        Found.Attach(Scroller);
    }

    public ObservableCollection<RowModel> Rows { get; } = [];

    protected override async void OnNavigatedTo(NavigationEventArgs e)
    {
        var query = (string)e.Parameter;
        // Coming back from a title finds the results as they were.
        if (query == _query && e.NavigationMode != NavigationMode.New) return;
        _search.Cancel();
        var search = _search = new CancellationTokenSource();
        (_query, _answer) = (query, null);
        _found.Clear();
        Rows.Clear();
        (_opened, _asking) = (default, true);
        Found.Open(null);
        Strip.Fill(Videos, "YouTube", []);
        var youTube = App.Services.Settings.Current.UnifyYouTube;
        YouTubeTab.Visibility = Ui.When(youTube);
        Kinds.SelectedItem = All;
        ShowParts();
        Heading.Text = $"Results for “{query}”";
        Status.Text = "Asking your add-ons…";
        Status.Visibility = Visibility.Visible;
        if (youTube) _ = ShowVideosAsync(query, search.Token);
        await App.Services.Addons.EnsureLoadedAsync();

        if (search.IsCancellationRequested) return;
        var catalogs = App.Services.Addons.SearchCatalogs();
        if (catalogs.Count == 0)
        {
            _asking = false;
            ShowParts();
            Status.Text = "None of your add-ons can search. Install one that offers a searchable catalogue.";
            return;
        }

        var failures = 0;
        await Task.WhenAll(catalogs.Select(async catalog =>
        {
            try
            {
                var page = await App.Services.Client.GetCatalogAsync(catalog, search: query, ct: search.Token);
                if (page.Items.Count == 0 || search.IsCancellationRequested) return;
                var row = new RowModel(catalog.Title, catalog.Addon.DisplayName, type: catalog.Catalog.Type);
                row.Fill(page.Items);
                _found.Add(row);
                if (Fits(row)) Rows.Add(row);
            }
            catch (AddonException) { failures++; }
            catch (OperationCanceledException) { }
        }));

        if (search.IsCancellationRequested) return;
        _asking = false;
        ShowParts();
        var unanswered = failures switch { 0 => "", 1 => "1 catalogue did not answer.", _ => $"{failures} catalogues did not answer." };
        _answer = unanswered;
        ShowStatus();
    }

    private bool Fits(RowModel row) => ReferenceEquals(Kinds.SelectedItem, All)
        || row.Type == (ReferenceEquals(Kinds.SelectedItem, Films) ? "movie" : "series");

    private void Kinds_SelectionChanged(SelectorBar sender, SelectorBarSelectionChangedEventArgs args)
    {
        // Fires while the page is still being built.
        if (Found is null) return;
        ShowParts();
        if (ReferenceEquals(Kinds.SelectedItem, YouTubeTab))
        {
            OpenYouTube();
            return;
        }
        Rows.Clear();
        foreach (var row in _found.Where(Fits)) Rows.Add(row);
        ShowStatus();
    }

    /// <summary>What belongs to the chosen kind: rows of the add-ons, some videos below them, or all of YouTube.</summary>
    private void ShowParts()
    {
        var youTube = ReferenceEquals(Kinds.SelectedItem, YouTubeTab);
        YouTubeArea.Visibility = Ui.When(youTube);
        Titles.Visibility = Ui.When(!youTube);
        Status.Visibility = Ui.When(!youTube && Status.Text.Length > 0);
        Waiting.Visibility = Ui.When(!youTube && _asking);
        Videos.Visibility = Ui.When(ReferenceEquals(Kinds.SelectedItem, All) && Videos.Child is not null);
    }

    private async Task ShowVideosAsync(string query, CancellationToken ct)
    {
        try
        {
            await using var pages = App.Services.YouTube.Search(query, YouTubeKind.Videos);
            var found = await Task.Run(() => pages.NextAsync(ct));
            if (ct.IsCancellationRequested) return;
            Strip.Fill(Videos, "YouTube", found ?? []);
            ShowParts();
            ShowStatus();
        }
        catch (ServiceException error) { Log.Write(error); } // Its own tab says what is wrong.
        catch (OperationCanceledException) { }
    }

    private void YouTubeKinds_SelectionChanged(SelectorBar sender, SelectorBarSelectionChangedEventArgs args)
    {
        if (Found is not null && ReferenceEquals(Kinds.SelectedItem, YouTubeTab)) OpenYouTube();
    }

    private void OpenYouTube()
    {
        var kind = ReferenceEquals(YouTubeKinds.SelectedItem, ChannelsTab) ? YouTubeKind.Channels : ReferenceEquals(YouTubeKinds.SelectedItem, PlaylistsTab) ? YouTubeKind.Playlists : YouTubeKind.Videos;
        if (_query is not { } query || _opened == (query, kind)) return;
        _opened = (query, kind);
        Found.Open(App.Services.YouTube.Search(query, kind), "Nothing found.");
    }

    /// <summary>Before all add-ons have answered there is nothing to say yet.</summary>
    private void ShowStatus()
    {
        if (_answer is null) return;
        Status.Text = Rows.Count == 0 && Videos.Visibility == Visibility.Collapsed ? $"{(_found.Count == 0 ? "Nothing found." : "Nothing found of this kind.")} {_answer}".Trim() : _answer;
        ShowParts();
    }
}
