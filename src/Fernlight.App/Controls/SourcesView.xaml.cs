using System.Collections.ObjectModel;
using Fernlight.App.Services;
using Fernlight.Core;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Windows.System;

namespace Fernlight.App.Controls;

/// <param name="Episodes">All episodes of the series, so the player can offer the next one.</param>
/// <param name="Ask">Lets the user choose, whatever the settings say.</param>
/// <param name="Save">Saves the video on this PC instead of playing it.</param>
public sealed record SourcesRequest(PlaybackTarget Target, IReadOnlyList<Episode> Episodes, bool Ask = false, bool Save = false);

public sealed class SourceRow(StreamSource source, bool saving)
{
    public StreamSource Source => source;
    public IReadOnlyList<SourceTag> Tags { get; } = SourceTag.Of(source);
    public string Title => source.Name?.ReplaceLineEndings(" ") ?? source.AddonName;
    public string Facts => Ui.Join(source.AddonName, source.FileName);
    public string Quality => Tags.FirstOrDefault(t => t.Group == TagGroup.Quality)?.Name ?? "";
    public string Picture => string.Join(", ", Tags.Where(t => t.Group == TagGroup.Picture).Select(t => t.Name));
    public string Size => source.SizeBytes is > 0 and var size ? Ui.Size(size) : "";
    public bool HasBadges => Quality.Length + Picture.Length + Size.Length > 0;
    public (int, long) Weight => (SourceTag.Rank(Tags), source.SizeBytes ?? 0);
    public string Name => Ui.Join(Title, Quality, Picture, Size, Facts);
    public bool CanSave => !saving && DownloadManager.WhyNot(source) is null;
    public bool CanOpen => saving ? DownloadManager.WhyNot(source) is null : source.Kind is SourceKind.Direct or SourceKind.External || source.Torrent is not null;
    public Symbol Icon => !CanOpen ? Symbol.Cancel : saving ? Symbol.Download : source.Kind == SourceKind.External ? Symbol.Globe : Symbol.Play;

    public string Note => source.Kind switch
    {
        _ when saving && source.Kind == SourceKind.Direct => DownloadManager.WhyNot(source) ?? "",
        SourceKind.Direct when source.NeedsUnsupportedHeaders => "Asks for request headers the player cannot send yet, so it may not start.",
        SourceKind.External => $"Opens {new Uri(source.Url!).Host} in your browser.",
        SourceKind.Torrent when source.Torrent is null => "The add-on gives no usable address for this torrent.",
        SourceKind.Torrent when source.ReadyAt is { } service => $"Ready at {service}, so this PC does not join the torrent.",
        SourceKind.Torrent => "Torrent. Shows your IP address to others and uploads parts to them.",
        SourceKind.Usenet => "Usenet sources are not supported yet.",
        SourceKind.YouTube => "YouTube sources are not supported yet.",
        SourceKind.Unsupported => "This kind of source is not supported yet.",
        _ => "",
    };
}

/// <summary>The sources for one video, shown in a dialog.</summary>
public sealed partial class SourcesView : UserControl
{
    private readonly CancellationTokenSource _leaving = new();
    private static readonly TimeSpan AutoLimit = TimeSpan.FromSeconds(10);
    private readonly SourcesRequest _request;
    private SourcePicker? _picker;
    private int _answers, _lists;

    public SourcesView(SourcesRequest request)
    {
        InitializeComponent();
        HandPointer.Attach(this);
        _request = request;
        _order = App.Services.Settings.Current.SourceOrder;
        Sort.SelectedIndex = (int)_order;
        Loaded += View_Loaded;
    }

    /// <summary>The user picked a source, to be saved if true or played if false.</summary>
    public event Action<StreamSource, bool>? Chosen;

    public void Cancel() => _leaving.Cancel();

    internal ObservableCollection<SourceRow> Sources { get; } = [];

    private SourceOrder _order;
    // In the order in which they came.
    private readonly List<SourceRow> _all = [];
    private readonly HashSet<SourceTag> _chosen = [];
    private readonly Dictionary<SourceTag, ToggleButton> _filters = [];

    private async void View_Loaded(object sender, RoutedEventArgs e)
    {
        Loaded -= View_Loaded;
        var target = _request.Target;
        Subheading.Text = target.Subtitle;
        Subheading.Visibility = Ui.WhenText(target.Subtitle);

        await App.Services.Addons.EnsureLoadedAsync();
        var providers = App.Services.Addons.SourcesFor(target);
        var settings = App.Services.Settings.Current;
        if (_request is { Ask: false, Save: false } && settings.SourceMode != SourceMode.Ask)
        {
            _picker = new SourcePicker(settings.Wish(), providers.Count + 1);
            Auto.Text = "Starts a source by itself. You can also pick one.";
            _lists = providers.Count + 1;
            _ = StopWaitingAsync();
        }
        Add(target.Episode?.Streams ?? [], 0);

        List<string> problems = [];
        var failedPlugins = 0;
        await Task.WhenAll(providers.Select(async (provider, index) =>
        {
            try { Add(await provider.LoadAsync(_leaving.Token), index + 1); }
            catch (Exception error) when (error is AddonException or SourceException)
            {
                if (provider.IsPlugin) failedPlugins++;
                else problems.Add($"{provider.Name}: {error.Message}");
                Add([], index + 1);
            }
            catch (OperationCanceledException) { }
        }));

        Busy.Visibility = Waiting.Visibility = Visibility.Collapsed;
        // Plugins fail all the time, which only matters if nothing else was found.
        if (failedPlugins > 0 && _all.Count == 0) problems.Add(failedPlugins == 1 ? "One plugin failed." : $"{failedPlugins} plugins failed.");
        if (_all.Count == 0 && problems.Count == 0)
        {
            problems.Add(providers.Count == 0
                ? "None of your add-ons or plugins offers sources for this title."
                : "Your add-ons and plugins have no sources for this title.");
        }
        Status.Text = string.Join(Environment.NewLine, problems);
        Status.Visibility = Ui.When(problems.Count > 0);
    }

    /// <summary>Lists what can be opened before what cannot.</summary>
    private void Add(IReadOnlyList<StreamSource> streams, int list)
    {
        if (_leaving.IsCancellationRequested) return;
        foreach (var row in streams.Select(s => new SourceRow(s, _request.Save)))
        {
            _all.Add(row);
            if (SourceTag.Fits(row.Tags, _chosen)) Place(Sources, row);
        }
        if (_all.Count > 0 && Waiting.Visibility == Visibility.Visible)
        {
            // Others may still follow.
            Waiting.Visibility = Visibility.Collapsed;
            Busy.Visibility = Visibility.Visible;
        }
        ShowFilters();
        if (_picker?.Add(list, streams) is { } found) Start(found);
        else if (_picker is not null && ++_answers == _lists) GiveUp();
    }

    private void Place(IList<SourceRow> rows, SourceRow row)
    {
        var (from, to) = row.CanOpen ? (0, rows.Count(r => r.CanOpen)) : (rows.Count(r => r.CanOpen), rows.Count);
        var at = from;
        while (at < to && !SourceTag.GoesBefore(_order, row.Weight, rows[at].Weight)) at++;
        rows.Insert(at, row);
    }

    private void Sort_SelectionChanged(object sender, SelectionChangedEventArgs e)
    {
        if (Sort.SelectedIndex < 0 || (SourceOrder)Sort.SelectedIndex == _order) return;
        _order = (SourceOrder)Sort.SelectedIndex;
        App.Services.Settings.Update(s => s with { SourceOrder = _order });
        List();
    }

    private void List()
    {
        List<SourceRow> rows = [];
        foreach (var row in _all.Where(r => SourceTag.Fits(r.Tags, _chosen))) Place(rows, row);
        Sources.Clear();
        foreach (var row in rows) Sources.Add(row);
        NoneLeft.Visibility = Ui.When(Sources.Count == 0 && _all.Count > 0);
    }

    /// <summary>A slow add-on does not hold up the others for ever.</summary>
    private async Task StopWaitingAsync()
    {
        try { await Task.Delay(AutoLimit, _leaving.Token); }
        catch (OperationCanceledException) { return; }
        if (_picker is null) return;
        if (_picker.Choose() is { } found) Start(found);
        else GiveUp();
    }

    private void GiveUp()
    {
        _picker = null;
        Auto.Text = "No source matches your settings, so please pick one.";
    }

    private void Start(StreamSource source)
    {
        _picker = null;
        Chosen?.Invoke(source, _request.Save);
    }

    private void Save_Click(object sender, RoutedEventArgs e)
    {
        _picker = null;
        Chosen?.Invoke(((SourceRow)((Button)sender).Tag).Source, true);
    }

    /// <summary>Adds buttons for tags that have turned up. Those already there stay, so none loses its place or focus for nothing.</summary>
    private void ShowFilters()
    {
        List<ToggleButton> buttons = [];
        var remembered = App.Services.Settings.Current.SourceFilters;
        var before = _chosen.Count;
        foreach (var (tag, count) in SourceTag.Useful([.. _all.Select(r => r.Tags)]))
        {
            if (!_filters.TryGetValue(tag, out var button))
            {
                button = _filters[tag] = new ToggleButton { MinWidth = 0, Padding = new Thickness(12, 4, 12, 5), CornerRadius = new CornerRadius(16) };
                button.Click += (_, _) => Filter(tag, button.IsChecked == true);
                // What was chosen last time is chosen again, if there is something to choose.
                if (remembered.Contains(tag.Key))
                {
                    button.IsChecked = true;
                    _chosen.Add(tag);
                }
            }
            button.Content = $"{tag.Name} ({count})";
            buttons.Add(button);
        }
        if (!Filters.Children.SequenceEqual(buttons))
        {
            Filters.Children.Clear();
            foreach (var button in buttons) Filters.Children.Add(button);
        }
        Filters.Visibility = Ui.When(buttons.Count > 0);
        if (_chosen.Count > before) List();
        else NoneLeft.Visibility = Ui.When(Sources.Count == 0 && _all.Count > 0);
    }

    private void Filter(SourceTag tag, bool on)
    {
        // Whoever filters wants to choose.
        (_picker, Auto.Text) = (null, "");
        // Fewer results must not move the tags away from the pointer.
        Results.MinHeight = Math.Max(Results.MinHeight, Results.ActualHeight);
        if (on) _chosen.Add(tag);
        else _chosen.Remove(tag);
        App.Services.Settings.Update(s => s with { SourceFilters = [.. s.SourceFilters.Where(k => k != tag.Key), .. on ? [tag.Key] : (string[])[]] });
        List();
    }

    private async void Source_Click(object sender, RoutedEventArgs e)
    {
        var source = ((SourceRow)((Button)sender).Tag).Source;
        if (source.Kind == SourceKind.External && !_request.Save) await Launcher.LaunchUriAsync(new Uri(source.Url!));
        else Start(source);
    }
}
