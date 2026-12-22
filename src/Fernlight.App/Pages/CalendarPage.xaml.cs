using Fernlight.App.Services;
using Fernlight.Core;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Navigation;

namespace Fernlight.App.Pages;

/// <summary>When the followed series have new episodes.</summary>
public sealed partial class CalendarPage : Page
{
    private readonly CancellationTokenSource _leaving = new();
    private IReadOnlyList<Airing>? _episodes;
    private int _failed, _followed;

    public CalendarPage() => InitializeComponent();

    protected override async void OnNavigatedTo(NavigationEventArgs e)
    {
        try
        {
            await App.Services.Addons.EnsureLoadedAsync();
            var series = EpisodeCalendar.Followed(App.Services.Library.Entries, App.Services.Progress.All, DateTimeOffset.Now);
            _followed = series.Count;
            (_episodes, _failed) = await App.Services.Calendar.GetAsync(series, _leaving.Token);
        }
        catch (OperationCanceledException) { return; }
        Waiting.Visibility = Visibility.Collapsed;
        Show();
    }

    protected override void OnNavigatedFrom(NavigationEventArgs e) => _leaving.Cancel();

    private void Range_SelectionChanged(SelectorBar sender, SelectorBarSelectionChangedEventArgs args) => Show();

    private void Show()
    {
        if (_episodes is null) return;
        var today = DateOnly.FromDateTime(DateTime.Now);
        var coming = Range.SelectedItem == Coming;
        var shown = _episodes.Select(a => (Airing: a, Day: a.Day(TimeZoneInfo.Local)))
            .Where(a => coming ? a.Day >= today : a.Day < today && a.Day >= today.AddDays(-EpisodeCalendar.DaysBack));
        var cards = (coming ? shown.OrderBy(a => a.Day) : shown.OrderByDescending(a => a.Day)).Select(a => Card(a.Airing, DayName(a.Day, today))).ToList();
        Cards.ItemsSource = Items.From(cards);

        Note.Text = Ui.Join(
            _followed == 0 ? "Series in your library, and those you have watched in the last three months, appear here." : null,
            _followed > 0 && cards.Count == 0 ? coming ? "None of your series has a date for its next episode." : "Nothing new in the last 7 days." : null,
            _failed > 0 ? $"{_failed} of {_followed} series could not be looked up." : null);
        Note.Visibility = Ui.WhenText(Note.Text);
    }

    private static string DayName(DateOnly day, DateOnly today) => (day.DayNumber - today.DayNumber) switch
    {
        0 => "Today",
        1 => "Tomorrow",
        -1 => "Yesterday",
        _ => day.ToString(day.Year == today.Year ? "dddd, d MMMM" : "dddd, d MMMM yyyy"),
    };

    private static Button Card(Airing airing, string day)
    {
        var picture = new Image { Stretch = Stretch.UniformToFill, HorizontalAlignment = HorizontalAlignment.Center, VerticalAlignment = VerticalAlignment.Center };
        Artwork.Show(picture, airing.Series.Poster, Artwork.PosterWidth);
        var detail = Ui.Join(airing.Episode.Label, airing.Episode.Title, airing.HasTime ? airing.At.ToLocalTime().ToString("t") : null);
        var labels = new StackPanel
        {
            VerticalAlignment = VerticalAlignment.Center,
            Spacing = 2,
            Children =
            {
                new TextBlock { Text = day, Style = (Style)Application.Current.Resources["BodyTextBlockStyle"], TextTrimming = TextTrimming.CharacterEllipsis, TextWrapping = TextWrapping.NoWrap },
                new TextBlock { Text = airing.Series.Name, Style = (Style)Application.Current.Resources["BodyStrongTextBlockStyle"], TextTrimming = TextTrimming.CharacterEllipsis, TextWrapping = TextWrapping.NoWrap },
                new TextBlock { Text = detail, Style = (Style)Application.Current.Resources["Quiet"], TextTrimming = TextTrimming.CharacterEllipsis, TextWrapping = TextWrapping.NoWrap },
            },
        };
        Grid.SetColumn(labels, 1);
        var card = new Button
        {
            Padding = new Thickness(12),
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalAlignment = VerticalAlignment.Stretch,
            HorizontalContentAlignment = HorizontalAlignment.Stretch,
            Content = new Grid
            {
                ColumnSpacing = 16,
                ColumnDefinitions = { new ColumnDefinition { Width = GridLength.Auto }, new ColumnDefinition() },
                Children = { new Border { Width = 48, Height = 72, CornerRadius = new CornerRadius(4), Child = picture }, labels },
            },
        };
        AutomationProperties.SetName(card, Ui.Join(day, airing.Series.Name, detail));
        card.Click += (_, _) => App.Shell.ShowDetails(airing.Series);
        return card;
    }
}
