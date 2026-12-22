using Fernlight.App.Services;
using Fernlight.Core;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Windows.System;

namespace Fernlight.App.Controls;

/// <summary>The plugins of the present profile, with a switch for each.</summary>
public sealed partial class PluginList : UserControl
{
    private readonly ToggleSwitch _all = new() { Header = "Use plugins", OnContent = "On", OffContent = "Off" };
    private readonly TextBox _address = new() { PlaceholderText = "https://example.com/manifest.json" };
    private readonly Button _add = new() { Content = "Add" };
    private readonly InfoBar _notice = new();
    private readonly InfoBar _problem = new() { IsClosable = false, Severity = InfoBarSeverity.Warning };
    private readonly StackPanel _collections = new() { Spacing = 8 };
    private readonly HashSet<string> _open = [];
    private string? _shown;
    private bool _filling;

    public PluginList()
    {
        AutomationProperties.SetName(_address, "Address of plugins");
        var row = new Grid { ColumnSpacing = 8, ColumnDefinitions = { new ColumnDefinition(), new ColumnDefinition { Width = GridLength.Auto } }, Children = { _address, _add } };
        Grid.SetColumn(_add, 1);
        Content = new StackPanel
        {
            Spacing = 12,
            Children =
            {
                new TextBlock { Style = Ui.Style("SectionTitle"), Text = "Plugins" },
                new TextBlock
                {
                    TextWrapping = TextWrapping.Wrap,
                    Text = "Plugins look for sources on websites. They are programs by other people: Fernlight keeps them away from your files, keys and home network, but they learn what you play. Those of your Nuvio profile are used too.",
                },
                _all, row, _notice, _problem, _collections,
            },
        };
        _all.Toggled += (_, _) => { if (!_filling) App.Services.Plugins.SetOn(_all.IsOn); };
        _add.Click += async (_, _) => await AddAsync();
        _address.KeyDown += async (_, e) => { if (e.Key == VirtualKey.Enter) await AddAsync(); };
        Loaded += async (_, _) =>
        {
            App.Services.Plugins.Changed += Queue;
            Show();
            await App.Services.Plugins.RefreshAsync();
        };
        Unloaded += (_, _) => App.Services.Plugins.Changed -= Queue;
    }

    private void Queue() => DispatcherQueue.TryEnqueue(Show);

    private void Show()
    {
        var state = App.Services.Plugins.Current;
        _filling = true;
        _all.IsOn = state.IsOn;
        _filling = false;
        (_problem.Message, _problem.IsOpen) = (App.Services.Plugins.Problem ?? "", App.Services.Plugins.Problem is not null);
        // A switch that the user has just moved must not be replaced under their hands.
        var now = string.Join('\n', state.Collections.Select(c => $"{c.Address}|{c.Name}|{c.FromAccount}|{c.Problem}|{string.Join(',', c.Plugins.Select(p => $"{p.Id} {p.Version} {p.IsRetired}"))}"));
        if (now == _shown) return;
        _shown = now;
        _collections.Children.Clear();
        foreach (var collection in state.Collections) _collections.Children.Add(Card(collection));
    }

    private Expander Card(PluginCollection collection)
    {
        var plugins = new StackPanel { Spacing = 4 };
        foreach (var plugin in collection.Plugins) plugins.Children.Add(Line(collection, plugin));
        if (!collection.FromAccount)
        {
            var remove = new Button { Content = "Remove these plugins", Margin = new Thickness(0, 8, 0, 0) };
            remove.Click += (_, _) => App.Services.Plugins.Remove(collection.Address);
            plugins.Children.Add(remove);
        }
        var count = collection.Plugins.Count == 1 ? "1 plugin" : $"{collection.Plugins.Count} plugins";
        var header = new StackPanel
        {
            Padding = new Thickness(0, 12, 0, 12),
            Children =
            {
                new TextBlock { Style = Ui.Style("BodyStrongTextBlockStyle"), Text = collection.Name.Length > 0 ? collection.Name : collection.Address, TextWrapping = TextWrapping.Wrap },
                new TextBlock { Style = Ui.Style("Quiet"), Text = Ui.Join(count, collection.FromAccount ? "from your Nuvio profile" : null, collection.Problem), TextWrapping = TextWrapping.Wrap },
            },
        };
        var card = new Expander { Header = header, Content = plugins, IsExpanded = _open.Contains(collection.Address), HorizontalAlignment = HorizontalAlignment.Stretch, HorizontalContentAlignment = HorizontalAlignment.Stretch };
        AutomationProperties.SetName(card, collection.Name);
        card.Expanding += (_, _) => _open.Add(collection.Address);
        card.Collapsed += (_, _) => _open.Remove(collection.Address);
        return card;
    }

    private static Grid Line(PluginCollection collection, Plugin plugin)
    {
        var texts = new StackPanel
        {
            VerticalAlignment = VerticalAlignment.Center,
            Children =
            {
                new TextBlock { Text = plugin.Name, TextWrapping = TextWrapping.Wrap },
                new TextBlock
                {
                    Style = Ui.Style("Quiet"), TextWrapping = TextWrapping.Wrap,
                    Text = Ui.Join(plugin.IsRetired ? "Switched off by its author" : null, plugin.Languages.Count > 0 ? string.Join(", ", plugin.Languages) : null, plugin.Description.Length > 0 ? plugin.Description : null),
                },
            },
        };
        var toggle = new ToggleSwitch { IsOn = plugin is { IsOn: true, IsRetired: false }, IsEnabled = !plugin.IsRetired, MinWidth = 0, OnContent = "", OffContent = "", VerticalAlignment = VerticalAlignment.Center };
        AutomationProperties.SetName(toggle, plugin.Name);
        toggle.Toggled += (_, _) => App.Services.Plugins.SetOn(collection.Address, plugin.Id, toggle.IsOn);
        Grid.SetColumn(toggle, 1);
        return new Grid { ColumnSpacing = 12, ColumnDefinitions = { new ColumnDefinition(), new ColumnDefinition { Width = GridLength.Auto } }, Children = { texts, toggle } };
    }

    private async Task AddAsync()
    {
        if (!_add.IsEnabled) return;
        _add.IsEnabled = false;
        try
        {
            var added = await App.Services.Plugins.AddAsync(_address.Text);
            _address.Text = "";
            Tell(InfoBarSeverity.Success, $"{added.Name} is added, with {(added.Plugins.Count == 1 ? "one plugin" : $"{added.Plugins.Count} plugins")}.");
        }
        catch (SourceException error) { Tell(InfoBarSeverity.Error, error.Message); }
        finally { _add.IsEnabled = true; }
    }

    private void Tell(InfoBarSeverity severity, string message) => (_notice.Severity, _notice.Message, _notice.IsOpen) = (severity, message, true);
}
