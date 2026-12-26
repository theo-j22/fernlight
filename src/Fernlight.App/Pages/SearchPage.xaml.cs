using System.Collections.ObjectModel;
using Fernlight.App.Controls;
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

    public SearchPage() => InitializeComponent();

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
        Kinds.SelectedItem = All;
        Waiting.Visibility = Visibility.Visible;
        Heading.Text = $"Results for “{query}”";
        Status.Visibility = Visibility.Visible;
        Status.Text = "Asking your add-ons…";
        await App.Services.Addons.EnsureLoadedAsync();

        if (search.IsCancellationRequested) return;
        var catalogs = App.Services.Addons.SearchCatalogs();
        if (catalogs.Count == 0)
        {
            Waiting.Visibility = Visibility.Collapsed;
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
        Waiting.Visibility = Visibility.Collapsed;
        var unanswered = failures switch { 0 => "", 1 => "1 catalogue did not answer.", _ => $"{failures} catalogues did not answer." };
        _answer = unanswered;
        ShowStatus();
    }

    private bool Fits(RowModel row) => ReferenceEquals(Kinds.SelectedItem, All)
        || row.Type == (ReferenceEquals(Kinds.SelectedItem, Films) ? "movie" : "series");

    private void Kinds_SelectionChanged(SelectorBar sender, SelectorBarSelectionChangedEventArgs args)
    {
        // Fires while the page is still being built.
        if (Status is null) return;
        Rows.Clear();
        foreach (var row in _found.Where(Fits)) Rows.Add(row);
        ShowStatus();
    }

    /// <summary>Before all add-ons have answered there is nothing to say yet.</summary>
    private void ShowStatus()
    {
        if (_answer is null) return;
        Status.Text = Rows.Count == 0 ? $"{(_found.Count == 0 ? "Nothing found." : "Nothing found of this kind.")} {_answer}".Trim() : _answer;
        Status.Visibility = Services.Ui.WhenText(Status.Text);
    }
}
