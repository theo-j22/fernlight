using System.ComponentModel;
using Fernlight.Core;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Fernlight.App.Controls;

/// <summary>The contents of one horizontal row, which fill in when its add-on answers.</summary>
public sealed partial class RowModel(string title, string? source = null, CatalogRef? catalog = null, string? type = null) : INotifyPropertyChanged
{
    public event PropertyChangedEventHandler? PropertyChanged;

    public string Title => title;
    public string? Source => source;
    public CatalogRef? Catalog => catalog;
    /// <summary>What kind of titles it has, if they are all of one.</summary>
    public string? Type => type;
    /// <summary>Asks again after a failure.</summary>
    public Action? Retry { get; private set; }
    public bool CanRetry => Retry is not null;
    public bool IsLoading { get; private set; } = true;
    public string? Message { get; private set; }
    public List<object> Items { get; private set; } = [];
    public bool CanOpen => catalog is not null && Items.Count > 0;

    public void Fill(IReadOnlyList<object> items, string? message = null, Action? retry = null)
    {
        (IsLoading, Items, Message, Retry) = (false, Services.Items.From(items), message, retry);
        PropertyChanged?.Invoke(this, new PropertyChangedEventArgs(null));
    }

    public void ShowLoading()
    {
        (IsLoading, Message, Retry) = (true, null, null);
        PropertyChanged?.Invoke(this, new PropertyChangedEventArgs(null));
    }
}

public sealed partial class MediaRow : UserControl
{
    public static readonly DependencyProperty RowProperty =
        DependencyProperty.Register(nameof(Row), typeof(RowModel), typeof(MediaRow), new PropertyMetadata(null, (d, e) => ((MediaRow)d).Row_Changed(e.OldValue as RowModel, e.NewValue as RowModel)));

    private const double LoadAhead = 600;
    private bool _near;

    public MediaRow()
    {
        InitializeComponent();
        EffectiveViewportChanged += Row_EffectiveViewportChanged;
    }

    public RowModel? Row
    {
        get => (RowModel?)GetValue(RowProperty);
        set => SetValue(RowProperty, value);
    }

    private void Row_Changed(RowModel? before, RowModel? now)
    {
        if (before is not null) before.PropertyChanged -= Row_Filled;
        if (now is not null) now.PropertyChanged += Row_Filled;
        ShowItems();
    }

    private void Row_Filled(object? sender, PropertyChangedEventArgs e) => ShowItems();

    /// <summary>Rows far down the page wait, so that the posters on screen are fetched first.</summary>
    private void Row_EffectiveViewportChanged(FrameworkElement sender, EffectiveViewportChangedEventArgs args)
    {
        if (args.BringIntoViewDistanceY > LoadAhead) return;
        EffectiveViewportChanged -= Row_EffectiveViewportChanged;
        _near = true;
        ShowItems();
    }

    private void ShowItems()
    {
        var items = Row?.Items ?? [];
        // Without a row nothing is on its way, and the shapes would move unseen.
        Waiting.Visibility = Services.Ui.When(Row?.IsLoading == true);
        // Holding the height keeps the page still.
        Scroller.MinHeight = !_near && items.Count > 0 ? PosterCard.RowHeight(items.FirstOrDefault() is ProgressEntry) : 0;
        if (_near && !ReferenceEquals(Repeater.ItemsSource, items)) Repeater.ItemsSource = items;
    }

    private void Retry_Click(object sender, RoutedEventArgs e) => Row?.Retry?.Invoke();

    private void SeeAll_Click(object sender, RoutedEventArgs e)
    {
        if (Row?.Catalog is { } catalog) App.Shell.ShowCatalog(catalog);
    }

    private void Left_Click(object sender, RoutedEventArgs e) => Scroller.ScrollBy(-Scroller.ViewportWidth * 0.8, 0);

    private void Right_Click(object sender, RoutedEventArgs e) => Scroller.ScrollBy(Scroller.ViewportWidth * 0.8, 0);
}
