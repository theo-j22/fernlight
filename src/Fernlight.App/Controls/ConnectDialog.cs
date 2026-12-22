using Fernlight.App.Services;
using Fernlight.Core;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Windows.System;

namespace Fernlight.App.Controls;

/// <summary>Asks for what one service needs, and closes once the service has accepted it.</summary>
internal sealed partial class ConnectDialog : ContentDialog
{
    private readonly CancellationTokenSource _closed = new();
    private readonly InfoBar _notice = new() { Severity = InfoBarSeverity.Error, IsClosable = false };
    private readonly ProgressBar _busy = new() { IsIndeterminate = true, Visibility = Visibility.Collapsed };
    private readonly Func<CancellationToken, Task> _connect;

    private ConnectDialog(string name, Func<CancellationToken, Task> connect, params UIElement[] fields)
    {
        _connect = connect;
        Style = (Style)Application.Current.Resources["DefaultContentDialogStyle"];
        Title = $"Connect {name}";
        PrimaryButtonText = "Connect";
        CloseButtonText = "Cancel";
        DefaultButton = ContentDialogButton.Primary;
        var content = new StackPanel { Width = 420, Spacing = 12 };
        foreach (var field in fields) content.Children.Add(field);
        content.Children.Add(_busy);
        content.Children.Add(_notice);
        Content = content;
        PrimaryButtonClick += Connect_Click;
        Closed += (_, _) => _closed.Cancel();
    }

    public static string ProductName(string kind) => kind switch { "jellyfin" => "Jellyfin", "emby" => "Emby", "plex" => "Plex", _ => kind };

    public static ConnectDialog ForKey(KeyService service)
    {
        var key = new PasswordBox { Header = "API key" };
        return new ConnectDialog(service.Name, async ct =>
        {
            var text = key.Password.Trim();
            await App.Services.SignIn.CheckKeyAsync(service, text, ct);
            App.Services.Connected.SetKey(service.Id, text);
        }, Text($"Used for {service.Use}. {service.Name} is asked once whether the key is right."), key, new HyperlinkButton { Content = $"Find your key at {new Uri(service.Page).Host}", NavigateUri = new Uri(service.Page) });
    }

    public static ConnectDialog ForServer(string kind)
    {
        if (kind == "plex") return ForPlex();
        var address = new TextBox { Header = "Server address", PlaceholderText = "http://192.168.1.20:8096", IsSpellCheckEnabled = false };
        var user = new TextBox { Header = "User name", IsSpellCheckEnabled = false };
        var password = new PasswordBox { Header = "Password" };
        return new ConnectDialog(ProductName(kind), async ct =>
        {
            var server = await App.Services.SignIn.SignInAsync(kind == "emby", address.Text, user.Text, password.Password, ct);
            password.Password = "";
            App.Services.Connected.AddServers([server]);
        }, Text("Your password is only used to sign in and is not kept. All libraries with films or series are used."), address, user, password);
    }

    private static ConnectDialog ForPlex()
    {
        var hint = Text("Your browser opens Plex's own page, where you sign in and allow Fernlight. Then come back here.");
        return new ConnectDialog("Plex", async ct =>
        {
            var code = await App.Services.SignIn.StartPlexAsync(ct);
            if (!await Launcher.LaunchUriAsync(new Uri(code.Url))) throw new ServiceException("Windows could not open your browser.");
            hint.Text = "Waiting for you to allow Fernlight in the browser. After that, looking for your servers can take some seconds.";
            App.Services.Connected.AddServers(await App.Services.SignIn.FinishPlexAsync(code, ct));
        }, hint);
    }

    private static TextBlock Text(string text) => new() { Text = text, TextWrapping = TextWrapping.Wrap };

    private async void Connect_Click(ContentDialog sender, ContentDialogButtonClickEventArgs args)
    {
        // The dialog stays open while it asks, so that Cancel keeps working.
        args.Cancel = true;
        IsPrimaryButtonEnabled = false;
        _notice.IsOpen = false;
        _busy.Visibility = Visibility.Visible;
        try
        {
            await _connect(_closed.Token);
            Hide();
        }
        catch (OperationCanceledException) { }
        catch (ServiceException error) { (_notice.Message, _notice.IsOpen) = (error.Message, true); }
        finally
        {
            _busy.Visibility = Visibility.Collapsed;
            IsPrimaryButtonEnabled = true;
        }
    }
}
