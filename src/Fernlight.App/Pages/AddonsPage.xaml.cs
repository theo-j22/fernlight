using Fernlight.App.Services;
using Fernlight.Core;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Navigation;
using Windows.System;

namespace Fernlight.App.Pages;

public sealed partial class AddonsPage : Page
{
    public AddonsPage() => InitializeComponent();

    protected override async void OnNavigatedTo(NavigationEventArgs e)
    {
        App.Services.Addons.Changed += Queue;
        Show();
        await App.Services.Addons.EnsureLoadedAsync();
        Show();
    }

    protected override void OnNavigatedFrom(NavigationEventArgs e) => App.Services.Addons.Changed -= Queue;

    private void Queue() => DispatcherQueue.TryEnqueue(Show);

    private void Show()
    {
        var addons = App.Services.Addons;
        List.ItemsSource = Items.From(addons.All);
        Install.IsEnabled = List.IsEnabled = addons.LockedReason is null;
        (Locked.Message, Locked.IsOpen) = (addons.LockedReason ?? "", addons.LockedReason is not null);
    }

    private async Task InstallAsync()
    {
        if (!Install.IsEnabled) return;
        Install.IsEnabled = false;
        try
        {
            var addon = await App.Services.Addons.InstallAsync(Address.Text);
            Address.Text = "";
            Tell(InfoBarSeverity.Success, $"{addon.DisplayName} is installed.");
        }
        catch (AddonException error) { Tell(InfoBarSeverity.Error, error.Message); }
        finally { Install.IsEnabled = App.Services.Addons.LockedReason is null; }
    }

    private void Tell(InfoBarSeverity severity, string message) =>
        (Notice.Severity, Notice.Message, Notice.IsOpen) = (severity, message, true);

    private async void Install_Click(object sender, RoutedEventArgs e) => await InstallAsync();

    private async void Address_KeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (e.Key == VirtualKey.Enter) await InstallAsync();
    }

    private async void Refresh_Click(object sender, RoutedEventArgs e) => await Task.WhenAll(App.Services.Addons.ReloadAsync(), App.Services.Plugins.RefreshAsync(now: true));

    private void Enabled_Toggled(object sender, RoutedEventArgs e)
    {
        var toggle = (ToggleSwitch)sender;
        if (toggle.Tag is string url) App.Services.Addons.SetEnabled(url, toggle.IsOn);
    }

    private async void Remove_Click(object sender, RoutedEventArgs e)
    {
        var url = (string)((Button)sender).Tag;
        if (App.Services.Addons.All.FirstOrDefault(a => a.ManifestUrl == url) is not { } addon) return;
        var dialog = new ContentDialog
        {
            XamlRoot = XamlRoot,
            RequestedTheme = ActualTheme,
            Title = $"Remove {addon.DisplayName}?",
            Content = "Its catalogues and sources disappear. Your library and progress stay.",
            PrimaryButtonText = "Remove",
            CloseButtonText = "Cancel",
            DefaultButton = ContentDialogButton.Close,
        };
        if (await dialog.ShowAsync() == ContentDialogResult.Primary) App.Services.Addons.Remove(url);
    }
}
