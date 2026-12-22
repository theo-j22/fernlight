using System.Collections.ObjectModel;
using Fernlight.App.Controls;
using Fernlight.Core;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Navigation;

namespace Fernlight.App.Pages;

public sealed partial class SearchPage : Page
{
    private readonly CancellationTokenSource _leaving = new();

    public SearchPage() => InitializeComponent();

    public ObservableCollection<RowModel> Rows { get; } = [];

    protected override async void OnNavigatedTo(NavigationEventArgs e)
    {
        var query = (string)e.Parameter;
        Heading.Text = $"Results for “{query}”";
        Status.Text = "Asking your add-ons…";
        await App.Services.Addons.EnsureLoadedAsync();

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
                var page = await App.Services.Client.GetCatalogAsync(catalog, search: query, ct: _leaving.Token);
                if (page.Items.Count == 0) return;
                var row = new RowModel(catalog.Title, catalog.Addon.DisplayName);
                row.Fill(page.Items);
                Rows.Add(row);
            }
            catch (AddonException) { failures++; }
            catch (OperationCanceledException) { }
        }));

        Waiting.Visibility = Visibility.Collapsed;
        var unanswered = failures switch { 0 => "", 1 => "1 catalogue did not answer.", _ => $"{failures} catalogues did not answer." };
        Status.Text = Rows.Count == 0 ? $"Nothing found. {unanswered}".Trim() : unanswered;
    }

    protected override void OnNavigatedFrom(NavigationEventArgs e) => _leaving.Cancel();
}
