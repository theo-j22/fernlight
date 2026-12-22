using Fernlight.App.Services;
using Fernlight.Core;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Navigation;

namespace Fernlight.App.Pages;

public sealed partial class LibraryPage : Page
{
    private const string Everything = "Everything";
    private List<string> _types = [];

    public LibraryPage() => InitializeComponent();

    protected override void OnNavigatedTo(NavigationEventArgs e)
    {
        _types = [.. App.Services.Library.Entries.Select(x => x.Item.Type).Distinct().Order()];
        Kind.ItemsSource = Items.From(_types.Select(CatalogRef.TypeLabel).Prepend(Everything));
        Kind.SelectedIndex = 0;
    }

    private void Filter_Changed(object sender, SelectionChangedEventArgs e)
    {
        // Fires while the page is still being built.
        if (Grid is null || Kind.SelectedIndex < 0) return;

        var items = App.Services.Library.Entries.Select(x => x.Item);
        if (Kind.SelectedIndex > 0) items = items.Where(i => i.Type == _types[Kind.SelectedIndex - 1]);
        if (Order.SelectedIndex == 1) items = items.OrderBy(i => i.Name, StringComparer.CurrentCultureIgnoreCase);

        var shown = Items.From(items);
        Grid.ItemsSource = shown;
        Empty.Text = "Nothing saved yet. Open a title and choose Add to library.";
        Empty.Visibility = Ui.When(shown.Count == 0);
    }
}
