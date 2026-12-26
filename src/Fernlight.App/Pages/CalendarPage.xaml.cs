using System.Globalization;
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
        var month = Range.SelectedItem == ByMonth;
        MonthArea.Visibility = Ui.When(month);
        Cards.Visibility = Ui.When(!month);
        if (month) ShowMonth(today);
        var coming = Range.SelectedItem == Coming;
        var shown = _episodes.Select(a => (Airing: a, Day: a.Day(TimeZoneInfo.Local)))
            .Where(a => coming ? a.Day >= today : a.Day < today && a.Day >= today.AddDays(-EpisodeCalendar.DaysBack));
        var cards = (coming ? shown.OrderBy(a => a.Day) : shown.OrderByDescending(a => a.Day)).Select(a => Card(a.Airing, DayName(a.Day, today))).ToList();
        Cards.ItemsSource = Items.From(cards);

        Note.Text = Ui.Join(
            _followed == 0 ? "Series in your library, and those you have watched in the last three months, appear here." : null,
            _followed > 0 && cards.Count == 0 && !month ? coming ? "None of your series has a date for its next episode." : "Nothing new in the last 7 days." : null,
            _failed > 0 ? $"{_failed} of {_followed} series could not be looked up." : null);
        Note.Visibility = Ui.WhenText(Note.Text);
    }

    private const int MaxInDay = 3;
    private DateOnly _month = new(DateTime.Now.Year, DateTime.Now.Month, 1);

    private void Earlier_Click(object sender, RoutedEventArgs e) => TurnTo(_month.AddMonths(-1));
    private void Later_Click(object sender, RoutedEventArgs e) => TurnTo(_month.AddMonths(1));
    private void Today_Click(object sender, RoutedEventArgs e) => TurnTo(new DateOnly(DateTime.Now.Year, DateTime.Now.Month, 1));

    private void TurnTo(DateOnly month)
    {
        _month = month;
        Show();
    }

    private void ShowMonth(DateOnly today)
    {
        var culture = CultureInfo.CurrentCulture.DateTimeFormat;
        MonthName.Text = _month.ToString("MMMM yyyy");
        var present = new DateOnly(today.Year, today.Month, 1);
        Earlier.IsEnabled = _month > present.AddMonths(-EpisodeCalendar.MonthsBack);
        Later.IsEnabled = _month < today.AddDays(EpisodeCalendar.DaysAhead).AddDays(-27);

        Days.Children.Clear();
        Days.RowDefinitions.Clear();
        if (Days.ColumnDefinitions.Count == 0) for (var i = 0; i < 7; i++) Days.ColumnDefinitions.Add(new ColumnDefinition());
        Days.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        var byDay = _episodes!.ToLookup(a => a.Day(TimeZoneInfo.Local));
        var page = EpisodeCalendar.MonthPage(_month, culture.FirstDayOfWeek);
        for (var i = 0; i < page.Count; i++)
        {
            if (i < 7) Put(new TextBlock { Text = culture.GetAbbreviatedDayName(page[i].DayOfWeek), Style = Ui.Style("Quiet"), Margin = new Thickness(8, 0, 0, 0) }, 0, i);
            if (i % 7 == 0) Days.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto, MinHeight = 104 });
            Put(DayBox(page[i], today, [.. byDay[page[i]]]), i / 7 + 1, i % 7);
        }

        void Put(FrameworkElement element, int row, int column)
        {
            Grid.SetRow(element, row);
            Grid.SetColumn(element, column);
            Days.Children.Add(element);
        }
    }

    private Border DayBox(DateOnly day, DateOnly today, List<Airing> episodes)
    {
        var isToday = day == today;
        var number = new TextBlock { Text = day.Day.ToString(), Margin = new Thickness(6, 2, 0, 2), Style = Ui.Style(isToday ? "BodyStrongTextBlockStyle" : "BodyTextBlockStyle") };
        var list = new StackPanel { Children = { number } };
        foreach (var airing in episodes.Take(episodes.Count > MaxInDay + 1 ? MaxInDay : MaxInDay + 1)) list.Children.Add(Line(airing, null));
        if (episodes.Count > MaxInDay + 1)
        {
            var rest = new Flyout { ShouldConstrainToRootBounds = false, SystemBackdrop = new DesktopAcrylicBackdrop(), FlyoutPresenterStyle = Ui.Style("AcrylicPanel") };
            var all = new StackPanel { Width = 320 };
            foreach (var airing in episodes) all.Children.Add(Line(airing, rest));
            rest.Content = all;
            list.Children.Add(new Button { Content = $"{episodes.Count - MaxInDay} more", Style = Ui.Style("BareButton"), Padding = new Thickness(6, 2, 6, 2), FontSize = 12, Flyout = rest });
        }
        return new Border
        {
            Child = list,
            Style = Ui.Style(isToday ? "TodayBox" : "DayBox"),
            Opacity = day.Month == _month.Month ? 1 : 0.5,
        };
    }

    /// <param name="closes">The panel that this line is in.</param>
    private static Button Line(Airing airing, Flyout? closes)
    {
        var text = $"{(airing.IsPremiere ? "★ " : "")}{airing.Series.Name}";
        var line = new Button
        {
            Style = Ui.Style("BareButton"),
            HorizontalAlignment = HorizontalAlignment.Stretch,
            HorizontalContentAlignment = HorizontalAlignment.Left,
            Padding = new Thickness(6, 2, 6, 2),
            CornerRadius = new CornerRadius(4),
            Content = new TextBlock
            {
                Text = Ui.Join(text, airing.Episode.Label), FontSize = 12, TextTrimming = TextTrimming.CharacterEllipsis, TextWrapping = TextWrapping.NoWrap,
                FontWeight = airing.IsPremiere ? Microsoft.UI.Text.FontWeights.SemiBold : Microsoft.UI.Text.FontWeights.Normal,
            },
        };
        var about = Ui.Join(airing.Series.Name, airing.Episode.Label, airing.Episode.Title, airing.HasTime ? airing.At.ToLocalTime().ToString("t") : null);
        ToolTipService.SetToolTip(line, about);
        AutomationProperties.SetName(line, about);
        line.Click += (_, _) =>
        {
            closes?.Hide();
            App.Shell.ShowDetails(airing.Series);
        };
        return line;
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
        var detail = Ui.Join(airing.IsPremiere ? "★ Premiere" : null, airing.Episode.Label, airing.Episode.Title, airing.HasTime ? airing.At.ToLocalTime().ToString("t") : null);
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
