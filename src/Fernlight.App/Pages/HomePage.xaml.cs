using System.Collections.ObjectModel;
using Fernlight.App.Controls;
using Fernlight.App.Services;
using Fernlight.Core;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Navigation;

namespace Fernlight.App.Pages;

public sealed partial class HomePage : Page
{
    private const int ItemsPerRow = 24;
    private string? _shownCatalogs;
    private int _load;
    private const int NextEpisodeLimit = 10;
    private readonly Dictionary<ProgressEntry, ProgressEntry?> _next = [];
    private bool _askingNext;

    public HomePage()
    {
        InitializeComponent();
        App.Services.Progress.Changed += () => DispatcherQueue.TryEnqueue(ShowContinueWatching);
        App.Services.NextHidden += ShowContinueWatching;
        App.Services.Connected.Changed += () => DispatcherQueue.TryEnqueue(() =>
        {
            ShowCollections();
            _ = ShowTraktAsync();
            _ = ShowServersAsync();
        });
        App.Services.Trakt.Changed += () => DispatcherQueue.TryEnqueue(() => _ = ShowTraktAsync());
        App.Services.Addons.Changed += () => DispatcherQueue.TryEnqueue(async () => await LoadAsync());
    }

    public ObservableCollection<RowModel> Rows { get; } = [];

    protected override async void OnNavigatedTo(NavigationEventArgs e)
    {
        ShowContinueWatching();
        ShowCollections();
        _ = ShowTraktAsync();
        _ = ShowServersAsync();
        _ = ShowSuggestionsAsync();
        await LoadAsync();
    }

    private void ShowContinueWatching()
    {
        var settings = App.Services.Settings.Current;
        var entries = App.Services.ContinueWatching()
            .Concat(settings.ShowNext ? NextEpisodes(settings.HiddenNext) : [])
            .OrderByDescending(p => p.UpdatedAt).ToList();
        Continue.Visibility = Ui.When(entries.Count > 0 && settings.ShowContinue);
        // Keeping unchanged cards lets a poster return to the one it came from.
        if (entries.Count == 0 || Continue.Row?.Items.SequenceEqual(entries) == true) return;
        var row = new RowModel("Continue watching");
        row.Fill(entries);
        Continue.Row = row;
    }

    /// <summary>The next episodes that are known. Asks the add-ons about the others, and then shows the row again.</summary>
    private IEnumerable<ProgressEntry> NextEpisodes(IReadOnlyList<string> hidden)
    {
        var finished = ProgressRules.FinishedSeries(App.Services.Progress.All).Take(NextEpisodeLimit).ToList();
        if (!_askingNext && finished.Where(f => !_next.ContainsKey(f)).ToList() is { Count: > 0 } unknown) _ = AskNextAsync(unknown);
        return finished.Select(f => _next.GetValueOrDefault(f)).OfType<ProgressEntry>().Where(n => !hidden.Contains(n.Key));
    }

    private async Task AskNextAsync(List<ProgressEntry> finished)
    {
        _askingNext = true;
        await App.Services.Addons.EnsureLoadedAsync();
        await Task.WhenAll(finished.Select(async done =>
        {
            ProgressEntry? next = null;
            using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(15));
            try
            {
                var details = await App.Services.Addons.GetDetailsAsync(done.Item, limit.Token);
                next = ProgressRules.UpNext(done, details?.Episodes ?? [], App.Services.Progress.For(done.Item), DateTimeOffset.Now);
            }
            catch (Exception error) when (error is AddonException or OperationCanceledException) { }
            // Also remembers that there is none, until the app starts again.
            _next[done] = next;
        }));
        _askingNext = false;
        ShowContinueWatching();
    }

    private (string Owner, DateTimeOffset At) _traktShown;

    /// <summary>What was begun on other devices, and the watchlist. Asks Trakt again after some minutes.</summary>
    private async Task ShowTraktAsync()
    {
        var trakt = App.Services.Trakt;
        if (!trakt.IsConnected)
        {
            _traktShown = default;
            TraktStarted.Visibility = Watchlist.Visibility = Visibility.Collapsed;
            return;
        }
        if (_traktShown.Owner == App.Services.Owner && DateTimeOffset.Now - _traktShown.At < TimeSpan.FromMinutes(5)) return;
        if (_traktShown.Owner != App.Services.Owner) TraktStarted.Visibility = Watchlist.Visibility = Visibility.Collapsed;
        var asked = _traktShown = (App.Services.Owner, DateTimeOffset.Now);
        try
        {
            var (started, watchlist) = (trakt.GetStartedAsync(CancellationToken.None), trakt.GetWatchlistAsync(CancellationToken.None));
            await Task.WhenAll(started, watchlist);
            if (_traktShown != asked) return;
            // What this PC knows already is in Continue watching.
            var here = App.Services.Progress.ContinueWatching().Select(p => p.Item.Key).ToHashSet();
            Fill(TraktStarted, "Continue from Trakt", [.. (await started).Where(i => !here.Contains(i.Key))]);
            Fill(Watchlist, "Watchlist", await watchlist);
        }
        catch (ServiceException error) { Log.Write(error); }

        static void Fill(MediaRow view, string title, IReadOnlyList<MediaItem> items)
        {
            view.Visibility = Ui.When(items.Count > 0);
            if (items.Count == 0 || view.Row?.Items.SequenceEqual(items) == true) return;
            var row = new RowModel(title, "Trakt");
            row.Fill([.. items.Take(ItemsPerRow * 2)]);
            view.Row = row;
        }
    }

    private static readonly TimeSpan SuggestionsAge = TimeSpan.FromMinutes(15);
    private (string Owner, DateTimeOffset At) _suggested;

    /// <summary>What YouTube suggests, if the user wants it together with everything else.</summary>
    private async Task ShowSuggestionsAsync()
    {
        if (!App.Services.Settings.Current.UnifyYouTube)
        {
            _suggested = default;
            Suggested.Visibility = Visibility.Collapsed;
            return;
        }
        if (_suggested.Owner == App.Services.Owner && DateTimeOffset.Now - _suggested.At < SuggestionsAge) return;
        var asked = _suggested = (App.Services.Owner, DateTimeOffset.Now);
        var history = App.Services.Progress.YouTubeHistory().Select(YouTubeVideo.From).ToList();
        try
        {
            await using var pages = App.Services.YouTubeSuggestions.For(history);
            var found = await Task.Run(() => pages.NextAsync(CancellationToken.None));
            if (_suggested == asked) Strip.Fill(Suggested, history.Count == 0 ? "Popular on YouTube" : "Suggested on YouTube", [.. (found ?? []).Take(ItemsPerRow)]);
        }
        catch (ServiceException error)
        {
            Log.Write(error);
            if (_suggested == asked) _suggested = default; // Tries again the next time Home opens.
        }
    }

    private IReadOnlyList<MediaCollection> _shownCollections = [];

    private void ShowCollections()
    {
        var collections = App.Services.Connected.Current.Collections;
        // A new answer from the account is a new list, and usually says the same.
        if (System.Text.Json.JsonSerializer.Serialize(collections, StoredJson.Default.IReadOnlyListMediaCollection)
            == System.Text.Json.JsonSerializer.Serialize(_shownCollections, StoredJson.Default.IReadOnlyListMediaCollection)) return;
        _shownCollections = collections;
        CollectionRows.Children.Clear();
        foreach (var collection in collections.OrderByDescending(c => c.PinToTop))
        {
            var strip = new Strip { Title = collection.Title };
            foreach (var folder in collection.Folders) strip.Add(new FolderCard(folder));
            CollectionRows.Children.Add(strip);
        }
    }

    private string? _shownServers;

    /// <summary>One row for each library: what was added last, described by the add-ons.</summary>
    private async Task ShowServersAsync()
    {
        var libraries = !App.Services.Settings.Current.ServerRows ? []
            : App.Services.Servers.SelectMany(s => s.Server.Libraries.Where(l => l.Kind is "movie" or "series" or "mixed").Select(l => (Server: s, Library: l))).ToList();
        var signature = string.Join('\n', libraries.Select(l => $"{l.Server.Server.Id} {l.Library.Id}"));
        if (signature == _shownServers) return;
        _shownServers = signature;
        ServerRows.Children.Clear();
        await App.Services.Addons.EnsureLoadedAsync();
        if (signature != _shownServers) return;
        foreach (var (server, library) in libraries)
        {
            var row = new RowModel($"New in {library.Name}", server.Server.Name);
            var view = new MediaRow { Row = row };
            ServerRows.Children.Add(view);
            _ = FillAsync(server, library, row, view);
        }

        static async Task FillAsync(ServerClient server, ServerLibrary library, RowModel row, MediaRow view)
        {
            using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(40));
            try
            {
                using var slots = new SemaphoreSlim(6);
                var items = await Task.WhenAll((await server.LatestAsync(library, ItemsPerRow, limit.Token)).Select(async title =>
                {
                    await slots.WaitAsync(limit.Token);
                    try { return (await App.Services.Addons.GetDetailsAsync(new MediaItem { Id = title.Imdb, Type = title.Type, Name = "" }, limit.Token))?.Item; }
                    catch (AddonException) { return null; }
                    finally { slots.Release(); }
                }));
                var known = items.OfType<MediaItem>().ToList();
                row.Fill(known);
                view.Visibility = Ui.When(known.Count > 0);
            }
            catch (SourceException error) { row.Fill([], error.Message, Again); }
            catch (OperationCanceledException) { row.Fill([], $"{server.Server.Name} took too long to answer.", Again); }

            void Again()
            {
                row.ShowLoading();
                _ = FillAsync(server, library, row, view);
            }
        }
    }

    private async Task LoadAsync()
    {
        var addons = App.Services.Addons;
        Waiting.Visibility = Ui.When(Rows.Count == 0);
        if (_shownCatalogs is null)
        {
            Slides.Visibility = Ui.When(App.Services.Settings.Current.ShowSlides);
            ShowRememberedSlides();
        }
        await addons.EnsureLoadedAsync();
        Waiting.Visibility = Visibility.Collapsed;

        var catalogs = addons.HomeCatalogs();
        ShowWelcome(addons.All, catalogs.Count);
        var rows = HomeRow.Arrange(catalogs, App.Services.Settings.Current.HomeRows).Where(r => !r.Row.Hidden).ToList();

        // Coming back to Home, or an unrelated add-on change, keeps the rows that are already there.
        var signature = string.Join('\n', rows.Select(r => $"{r.Catalog.Addon.ManifestUrl} {r.Catalog.Catalog.Type} {r.Catalog.Catalog.Id} {r.Row.Name}"));
        if (signature == _shownCatalogs)
        {
            // The setting may have changed. While rows are loading, the slides follow by themselves.
            if (Rows.All(r => !r.IsLoading)) await ShowSlidesAsync(_load);
            return;
        }
        _shownCatalogs = signature;
        var load = ++_load;
        // Holding its place keeps the page still.
        Slides.Visibility = Ui.When(rows.Count > 0 && App.Services.Settings.Current.ShowSlides);
        if (_remembered is not { } early || early.Owner != App.Services.Owner || early.Rows != signature)
        {
            _remembered = null;
            Slides.Show([]);
        }

        Rows.Clear();
        var pending = rows.Select(r => (Source: r.Catalog, Row: new RowModel(r.Row.Name.Length > 0 ? r.Row.Name : r.Catalog.Title, r.Catalog.Addon.DisplayName, r.Catalog))).ToList();
        foreach (var (_, row) in pending) Rows.Add(row);

        using var slots = new SemaphoreSlim(6);
        var filling = pending.Select(async p =>
        {
            await slots.WaitAsync();
            try
            {
                if (load == _load) await FillAsync(p.Source, p.Row);
            }
            finally { slots.Release(); }
        }).ToList();
        await Task.WhenAny(Task.WhenAll(filling.Take(SlideRows)), Task.Delay(SlidesWait));
        if (Rows.All(r => r.Items.Count == 0)) await Task.WhenAll(filling);
        await ShowSlidesAsync(load);
        await Task.WhenAll(filling);
    }

    private static async Task FillAsync(CatalogRef source, RowModel row)
    {
        try
        {
            var page = await App.Services.Client.GetCatalogAsync(source);
            row.Fill([.. page.Items.Take(ItemsPerRow)], page.Items.Count == 0 ? "Nothing here right now." : null);
        }
        catch (AddonException error)
        {
            row.Fill([], error.Message, retry: () =>
            {
                row.ShowLoading();
                _ = FillAsync(source, row);
            });
        }
    }

    /// <summary>The slideshow does not wait for all rows.</summary>
    private const int SlideRows = 4;
    private static readonly TimeSpan SlidesWait = TimeSpan.FromSeconds(3);
    private int _slidesFor;
    private static readonly JsonFile<RememberedSlides> SlideFile = new(Path.Combine(AppServices.DataFolder, "slides.json"));
    private RememberedSlides? _remembered;

    /// <summary>The add-ons can take seconds to answer, so Home begins with slides from the last start.</summary>
    private void ShowRememberedSlides()
    {
        if (!App.Services.Settings.Current.ShowSlides || _remembered is not null) return;
        var stored = SlideFile.Load();
        if (stored.Slides.Count == 0 || stored.Owner != App.Services.Owner) return;
        _remembered = stored;
        Slides.Show(stored.Slides);
    }

    /// <summary>Picks some titles of the rows, and asks the add-ons for their large pictures.</summary>
    private async Task ShowSlidesAsync(int load)
    {
        if (!App.Services.Settings.Current.ShowSlides)
        {
            _slidesFor = 0;
            _remembered = null;
            Slides.Visibility = Visibility.Collapsed;
            Slides.Show([]);
            return;
        }
        if (load != _load || load == _slidesFor) return;
        _slidesFor = load;
        var chosen = SlideChoice.Pick(Rows.Select(r => r.Items.OfType<MediaItem>()), Random.Shared);
        // Those from the last start stay for this one. The new ones are for the next.
        var forLater = _remembered is not null;
        _remembered = null;
        if (!forLater) Slides.Visibility = Ui.When(chosen.Count > 0);
        using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(10));
        var asked = chosen.Select(async item =>
        {
            try { return SlideChoice.Complete(item, await App.Services.Addons.GetDetailsAsync(item, limit.Token)); }
            catch (Exception error) when (error is AddonException or OperationCanceledException) { return SlideChoice.Complete(item, null); }
        }).ToList();
        var slides = new List<MediaDetails>();
        await foreach (var answer in Task.WhenEach(asked))
        {
            var slide = await answer;
            if (load != _load || _slidesFor != load) return;
            if (slide is null || slides.Count == SlideChoice.Count) continue;
            slides.Add(slide);
            if (!forLater) Slides.Show([.. slides]);
        }
        if (slides.Count == 0)
        {
            if (!forLater) Slides.Visibility = Visibility.Collapsed;
            return;
        }
        try { SlideFile.Save(RememberedSlides.Of(App.Services.Owner, _shownCatalogs!, slides)); }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException) { Log.Write(error); }
        await Slideshow.PrepareAsync(slides[0]);
    }

    private void Page_SizeChanged(object sender, SizeChangedEventArgs e) => Slides.Fit(e.NewSize.Width, e.NewSize.Height);

    private void ShowWelcome(IReadOnlyList<InstalledAddon> addons, int catalogCount)
    {
        Welcome.Visibility = Ui.When(catalogCount == 0);
        (WelcomeTitle.Text, WelcomeText.Text) = addons.Count == 0
            ? ("Bring your own sources", "Fernlight has no content of its own. Install an add-on by pasting its address, and its catalogues appear here.")
            : ("No catalogues to show", "Your add-ons are turned off, could not be reached, or do not offer any catalogues.");
    }

    private void Addons_Click(object sender, RoutedEventArgs e) => App.Shell.ShowAddons();
}
