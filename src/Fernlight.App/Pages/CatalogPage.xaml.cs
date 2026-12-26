using System.Collections.ObjectModel;
using Fernlight.App.Services;
using Fernlight.Core;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Navigation;

namespace Fernlight.App.Pages;

/// <summary>One whole catalogue or a folder of several, loading more as it is scrolled.</summary>
public sealed partial class CatalogPage : Page
{
    private delegate Task<CatalogResult> Loader(int skip, CancellationToken ct);

    private readonly HashSet<string> _seen = [];
    private readonly Dictionary<SelectorBarItem, Loader> _parts = [];
    private readonly CancellationTokenSource _closed = new();
    private CancellationTokenSource _leaving = new();
    private Loader? _loader;
    private int? _nextSkip;
    private bool _busy;

    public CatalogPage() => InitializeComponent();

    internal ObservableCollection<MediaItem> Items { get; } = [];

    protected override async void OnNavigatedTo(NavigationEventArgs e)
    {
        if (e.Parameter is CatalogRef catalog)
        {
            Heading.Text = catalog.Title;
            await OpenAsync((skip, ct) => App.Services.Client.GetCatalogAsync(catalog, skip, ct: ct));
            return;
        }

        if (e.Parameter is Person person) _ = ShowPersonAsync(person);
        var folder = e.Parameter is Person who ? Work(who) : (CollectionFolder)e.Parameter;
        Heading.Text = folder.Title;
        await App.Services.Addons.EnsureLoadedAsync();
        if (_leaving.IsCancellationRequested) return;
        foreach (var source in folder.Sources)
        {
            var (name, loader) = Describe(source);
            var part = new SelectorBarItem { Text = name };
            _parts[part] = loader;
            Parts.Items.Add(part);
        }
        Parts.Visibility = Ui.When(_parts.Count > 1);
        if (_parts.Count > 0) Parts.SelectedItem = Parts.Items[0];
        else ShowProblem("This folder is empty. You can fill it in Nuvio.");
    }

    /// <summary>The films and series that someone has been in, as TMDB lists them.</summary>
    private static CollectionFolder Work(Person person) => new()
    {
        Id = $"person:{person.Id}",
        Title = person.Name,
        Sources =
        [
            new FolderSource { Provider = "tmdb", Title = "Films", TmdbKind = "PERSON", TmdbId = person.Id },
            new FolderSource { Provider = "tmdb", Title = "Series", TmdbKind = "PERSON", TmdbId = person.Id, IsSeries = true },
        ],
    };

    private async Task ShowPersonAsync(Person person)
    {
        About.Visibility = Visibility.Visible;
        Artwork.Show(Portrait, person.Picture, 160);
        try
        {
            var found = await App.Services.Tmdb.GetPersonAsync(person.Id!, _closed.Token);
            Artwork.Show(Portrait, found.Picture ?? person.Picture, 160, keepCurrent: true);
            Life.Text = Ui.Join(found.Born is { } born ? $"Born {born:d}" : null, found.Birthplace, found.Died is { } died ? $"Died {died:d}" : null);
            Life.Visibility = Ui.WhenText(Life.Text);
            Biography.Text = string.IsNullOrWhiteSpace(found.Text) ? "TMDB has no text about this person." : found.Text.Trim();
            Biography.IsTextTrimmedChanged += (_, _) => MoreText.Visibility = Ui.When(Biography.IsTextTrimmed);
        }
        catch (ServiceException error) { Biography.Text = error.Message; }
        catch (OperationCanceledException) { }
    }

    private void MoreText_Click(object sender, RoutedEventArgs e)
    {
        Biography.MaxLines = 0;
        MoreText.Visibility = Visibility.Collapsed;
    }

    protected override void OnNavigatedFrom(NavigationEventArgs e)
    {
        _closed.Cancel();
        _leaving.Cancel();
    }

    private static (string Name, Loader Loader) Describe(FolderSource source)
    {
        if (source.Provider == "tmdb") return (source.Title ?? "TMDB", (page, ct) => App.Services.Tmdb.GetFolderAsync(source, page, ct));
        if (source.Provider == "trakt") return (source.Title ?? "Trakt", (page, ct) => App.Services.Trakt.GetListAsync(source, page, ct));
        if (source.Provider != "addon") return (source.Title ?? source.Provider, (_, _) => throw new SourceException("Fernlight does not know this kind of list."));
        return App.Services.Addons.CatalogFor(source) is { } catalog
            ? (Ui.Join(source.Title ?? catalog.Title, source.Genre), (skip, ct) => App.Services.Client.GetCatalogAsync(catalog, skip, genre: source.Genre, ct: ct))
            : (source.Title ?? source.CatalogId ?? "Add-on", (_, _) => throw new SourceException("The add-on for this list is not installed or is turned off."));
    }

    private async void Parts_SelectionChanged(SelectorBar sender, SelectorBarSelectionChangedEventArgs args)
    {
        if (sender.SelectedItem is { } part) await OpenAsync(_parts[part]);
    }

    private async Task OpenAsync(Loader loader)
    {
        _leaving.Cancel();
        _leaving = new CancellationTokenSource();
        _loader = loader;
        _nextSkip = 0;
        _busy = false;
        _seen.Clear();
        Items.Clear();
        await LoadMoreAsync();
    }

    private async Task LoadMoreAsync()
    {
        if (_busy || _loader is null || _nextSkip is not { } skip) return;
        var leaving = _leaving;
        ShowBusy(true);
        Problem.Visibility = Visibility.Collapsed;
        try
        {
            var page = await _loader(skip, leaving.Token);
            if (leaving.IsCancellationRequested) return;
            var fresh = page.Items.Where(i => _seen.Add(i.Key)).ToList();
            foreach (var item in fresh) Items.Add(item);
            // An add-on that ignores paging repeats itself. Stop instead of asking forever.
            _nextSkip = fresh.Count > 0 ? page.NextSkip : null;
        }
        catch (Exception error) when (error is AddonException or SourceException)
        {
            if (leaving == _leaving) ShowProblem(error.Message);
        }
        catch (OperationCanceledException) { }
        finally
        {
            // Another part may have been chosen meanwhile, which is then loading.
            if (leaving == _leaving) ShowBusy(false);
        }
    }

    private void ShowBusy(bool on)
    {
        _busy = on;
        Waiting.Visibility = Ui.When(on && Items.Count == 0);
        Busy.IsActive = on && Items.Count > 0;
        Busy.Visibility = Ui.When(Busy.IsActive);
    }

    private void ShowProblem(string text)
    {
        ProblemText.Text = text;
        Problem.Visibility = Visibility.Visible;
    }

    private async void Scroller_ViewChanged(object? sender, ScrollViewerViewChangedEventArgs e)
    {
        var nearEnd = Scroller.VerticalOffset > Scroller.ScrollableHeight - Scroller.ViewportHeight;
        if (nearEnd && Problem.Visibility == Visibility.Collapsed) await LoadMoreAsync();
    }

    private async void Retry_Click(object sender, RoutedEventArgs e) => await LoadMoreAsync();
}
