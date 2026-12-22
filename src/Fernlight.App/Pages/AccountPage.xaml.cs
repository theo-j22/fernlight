using Fernlight.App.Controls;
using Fernlight.App.Services;
using Fernlight.Core;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Navigation;
using Windows.System;

namespace Fernlight.App.Pages;

public sealed partial class AccountPage : Page
{
    private CancellationTokenSource _work = new();

    public AccountPage()
    {
        InitializeComponent();
        Key.Text = App.Services.Settings.Current.NuvioKey;
        Address.Text = App.Services.Settings.Current.OwnServer;
        if (Address.Text.Length > 0 && Key.Text.Length == 0) ServerKind.SelectedIndex = 1;
        AskProfile.IsOn = App.Services.Settings.Current.AskProfile;
        FillConnectMenu();
    }

    private static AccountClient Account => App.Services.Account;
    private static SyncService Sync => App.Services.Sync;

    protected override async void OnNavigatedTo(NavigationEventArgs e)
    {
        Sync.StatusChanged += Queue;
        App.Services.Connected.Changed += Queue;
        App.Services.Trakt.Changed += Queue;
        Show();
        if (Account.Session is not null) await RunAsync(LoadProfilesAsync);
    }

    protected override void OnNavigatedFrom(NavigationEventArgs e)
    {
        Sync.StatusChanged -= Queue;
        App.Services.Connected.Changed -= Queue;
        App.Services.Trakt.Changed -= Queue;
        _work.Cancel();
    }

    private void Queue() => DispatcherQueue.TryEnqueue(Show);

    private void Show()
    {
        ShowTrakt();
        ShowServices();
        var session = Account.Session;
        SignedOut.Visibility = Ui.When(session is null);
        SignedIn.Visibility = Ui.When(session is not null);
        if (session is null) return;

        Who.Text = Ui.Join(session.Email ?? "Signed in", session.ProfileName, session.Server.Host);
        Status.Text = Sync.Problem is { } problem ? $"Not synced. {problem}"
            : Sync.LastSync is { } last ? $"Synced at {last.LocalDateTime:t}" + (Sync.HasPending ? ". New changes are waiting to be sent." : ".")
            : "Not synced yet.";
    }

    private void ShowTrakt()
    {
        var link = App.Services.Trakt.Link;
        var connected = App.Services.Trakt.IsConnected;
        TraktOn.Visibility = Ui.When(connected);
        TraktOff.Visibility = Ui.When(!connected);
        TraktWho.Text = $"Connected{(link?.User is { } user ? $" as {user}" : "")}. What you watch with this profile goes to your Trakt history.";
        if (connected || link is null || TraktId.Text.Length > 0) return;
        (TraktId.Text, TraktSecret.Password) = (link.ClientId, link.ClientSecret);
    }

    private async void TraktConnect_Click(object sender, RoutedEventArgs e) => await RunAsync(async ct =>
    {
        var (id, secret) = (TraktId.Text.Trim(), TraktSecret.Password.Trim());
        if (id.Length == 0 || secret.Length == 0) throw new AccountException("Paste both codes from Trakt's app settings first.");
        var code = await App.Services.Trakt.StartAsync(id, ct);
        TraktCodeText.Text = code.Shown;
        TraktLinkButton.NavigateUri = new Uri(code.Url);
        TraktCodeArea.Visibility = Visibility.Visible;
        await Launcher.LaunchUriAsync(TraktLinkButton.NavigateUri);
        await App.Services.Trakt.FinishAsync(id, secret, code, ct);
        (TraktId.Text, TraktSecret.Password) = ("", "");
    });

    private async void TraktDisconnect_Click(object sender, RoutedEventArgs e) => await RunAsync(_ => App.Services.Trakt.DisconnectAsync());

    private void ShowServices()
    {
        var (own, account) = (App.Services.Connected.Own, App.Services.Connected.FromAccount);
        Services.Children.Clear();
        foreach (var service in KeyService.All)
        {
            if (own.Key(service.Id) is not null) Add(service.Name, service.Use, () => App.Services.Connected.SetKey(service.Id, null));
            else if (account.Key(service.Id) is not null) Add(service.Name, service.Use, null);
        }
        foreach (var server in own.Servers) Add(server.Name, Describe(server), () => App.Services.Connected.RemoveServer(server.Id));
        foreach (var server in account.Servers.Where(a => own.Servers.All(o => (o.Kind, o.Address) != (a.Kind, a.Address)))) Add(server.Name, Describe(server), null);
        if (Services.Children.Count == 0)
            Services.Children.Add(new TextBlock { Text = App.Services.Connected.Problem is { } problem && Account.Session is not null ? $"None yet. {problem}" : "None yet.", TextWrapping = TextWrapping.Wrap });

        void Add(string name, string use, Action? remove)
        {
            var row = new Grid { ColumnSpacing = 12, MaxWidth = 560, HorizontalAlignment = HorizontalAlignment.Left, ColumnDefinitions = { new ColumnDefinition { Width = new GridLength(440) }, new ColumnDefinition { Width = GridLength.Auto } } };
            row.Children.Add(new StackPanel
            {
                Children =
                {
                    new TextBlock { Text = name, Style = (Style)Application.Current.Resources["BodyStrongTextBlockStyle"], TextWrapping = TextWrapping.Wrap },
                    new TextBlock { Text = Ui.Join(use, remove is null ? "from your Nuvio account" : "on this PC"), Style = (Style)Application.Current.Resources["Quiet"], TextWrapping = TextWrapping.Wrap },
                },
            });
            if (remove is not null)
            {
                var button = new Button { Content = "Remove", VerticalAlignment = VerticalAlignment.Center };
                AutomationProperties.SetName(button, $"Remove {name}");
                button.Click += async (_, _) => await RunAsync(_ =>
                {
                    remove();
                    return Task.CompletedTask;
                });
                Grid.SetColumn(button, 1);
                row.Children.Add(button);
            }
            Services.Children.Add(row);
        }

        static string Describe(MediaServer server) => ServerClient.For(server, App.Services.ServiceHttp) is null ? $"{server.Kind}, not supported yet"
            : $"{ConnectDialog.ProductName(server.Kind)}, {server.Libraries.Count} {(server.Libraries.Count == 1 ? "library" : "libraries")}";
    }

    private void FillConnectMenu()
    {
        foreach (var kind in (string[])["jellyfin", "emby", "plex"]) Add(ConnectDialog.ProductName(kind), () => ConnectDialog.ForServer(kind));
        ConnectMenu.Items.Add(new MenuFlyoutSeparator());
        foreach (var service in KeyService.All) Add(service.Name, () => ConnectDialog.ForKey(service));

        void Add(string name, Func<ConnectDialog> create)
        {
            var item = new MenuFlyoutItem { Text = name };
            item.Click += async (_, _) =>
            {
                var dialog = create();
                (dialog.XamlRoot, dialog.RequestedTheme) = (XamlRoot, ActualTheme);
                try { await dialog.ShowAsync(); }
                catch (System.Runtime.InteropServices.COMException) { } // Another dialog is open, and only one can be.
            };
            ConnectMenu.Items.Add(item);
        }
    }

    /// <summary>Runs one action at a time and shows what went wrong. Starting another cancels the first.</summary>
    private async Task RunAsync(Func<CancellationToken, Task> action)
    {
        _work.Cancel();
        var work = _work = new CancellationTokenSource();
        Notice.IsOpen = false;
        SetBusy(true);
        try { await action(work.Token); }
        catch (OperationCanceledException) { }
        catch (Exception error) when (error is AccountException or ServiceException)
        {
            (Notice.Severity, Notice.Message, Notice.IsOpen) = (InfoBarSeverity.Error, error.Message, true);
        }
        finally
        {
            if (work == _work)
            {
                SetBusy(false);
                CodeArea.Visibility = TraktCodeArea.Visibility = Visibility.Collapsed;
                Show();
            }
        }
    }

    private void SetBusy(bool busy)
    {
        Busy.Visibility = Ui.When(busy);
        GetCode.IsEnabled = SignIn.IsEnabled = SyncNow.IsEnabled = SignOut.IsEnabled = Profiles.IsEnabled = TraktConnect.IsEnabled = !busy;
    }

    private async Task<AccountServer> ServerAsync(CancellationToken ct)
    {
        App.Services.Settings.Update(s => s with { NuvioKey = Key.Text.Trim(), OwnServer = Address.Text.Trim() });
        if (ServerKind.SelectedIndex == 1) return await AccountServer.DiscoverAsync(App.Services.AccountHttp, Address.Text, ct);
        if (Key.Text.Trim().Length == 0) throw new AccountException("Paste the app key first. Nuvio's server does not answer without one.");
        return AccountServer.Official(Key.Text);
    }

    private async void GetCode_Click(object sender, RoutedEventArgs e) => await RunAsync(async ct =>
    {
        var server = await ServerAsync(ct);
        if (!server.OffersCode) throw new AccountException("This server does not offer sign-in by code. Use your password.");
        var code = await Account.StartCodeAsync(server, ct);
        Code.Text = code.DisplayCode;
        CodeLink.NavigateUri = new Uri(code.Url);
        CodeArea.Visibility = Visibility.Visible;
        await Launcher.LaunchUriAsync(CodeLink.NavigateUri);
        await Account.FinishCodeAsync(server, code, ct);
        await BeginAsync(ct);
    });

    private async void SignIn_Click(object sender, RoutedEventArgs e) => await SignInAsync();

    private async void Password_KeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (e.Key == VirtualKey.Enter && SignIn.IsEnabled) await SignInAsync();
    }

    private Task SignInAsync() => RunAsync(async ct =>
    {
        if (Email.Text.Trim().Length == 0 || Password.Password.Length == 0) throw new AccountException("Enter your email and password.");
        var server = await ServerAsync(ct);
        if (!server.OffersPassword) throw new AccountException("This server does not offer sign-in by password. Get a code instead.");
        await Account.SignInAsync(server, Email.Text, Password.Password, ct);
        Password.Password = "";
        await BeginAsync(ct);
    });

    /// <summary>After signing in: go straight to the only profile, or let the user choose.</summary>
    private async Task BeginAsync(CancellationToken ct)
    {
        CodeArea.Visibility = Visibility.Collapsed;
        var profiles = await LoadProfilesAsync(ct);
        // The app has to leave this PC's own library even before a choice is made, so start with the first unlocked profile.
        if (profiles.FirstOrDefault(p => !p.HasPin) is { } first) await Sync.UseProfileAsync(first);
        else await ChooseAsync(profiles[0], ct);
        // Without the PIN there is no profile to show.
        if (Account.Session is { ProfileName: "" } && profiles.All(p => p.HasPin)) await Sync.SignOutAsync();
    }

    private async Task<IReadOnlyList<Profile>> LoadProfilesAsync(CancellationToken ct)
    {
        var profiles = await Sync.GetProfilesAsync(ct);
        Profiles.ItemsSource = Items.From(profiles);
        return profiles;
    }

    private async Task ChooseAsync(Profile profile, CancellationToken ct)
    {
        if (!await ProfileLock.OpenAsync(profile, this, ct)) return;
        App.Shell.ClosePlayer(); // It would save its position to the new profile.
        await Sync.UseProfileAsync(profile);
    }

    private async void Profiles_ItemClick(object sender, ItemClickEventArgs e) => await RunAsync(ct => ChooseAsync((Profile)e.ClickedItem, ct));

    private async void SyncNow_Click(object sender, RoutedEventArgs e) => await RunAsync(async ct =>
    {
        await Sync.SyncAsync();
        await App.Services.Connected.PullAsync(now: true, ct);
        if (Account.Session is not null) await LoadProfilesAsync(ct);
    });

    private async void SignOut_Click(object sender, RoutedEventArgs e) => await RunAsync(_ =>
    {
        App.Shell.ClosePlayer();
        App.Services.Settings.Update(s => s with { AskProfile = true });
        return Sync.SignOutAsync();
    });

    private void AskProfile_Toggled(object sender, RoutedEventArgs e) => App.Services.Settings.Update(s => s with { AskProfile = AskProfile.IsOn });

    private void Cancel_Click(object sender, RoutedEventArgs e) => _work.Cancel();

    private void ServerKind_Changed(object sender, SelectionChangedEventArgs e)
    {
        // Fires while the page is still being built.
        if (Address is null) return;
        OfficialArea.Visibility = Ui.When(ServerKind.SelectedIndex == 0);
        Address.Visibility = Ui.When(ServerKind.SelectedIndex == 1);
    }
}
