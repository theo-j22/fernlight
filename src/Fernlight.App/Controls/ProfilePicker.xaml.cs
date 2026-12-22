using Fernlight.App.Services;
using Fernlight.Core;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Shapes;
using Windows.UI;

namespace Fernlight.App.Controls;

/// <summary>Shown before anything else while the user is signed in and has not asked to skip it.</summary>
public sealed partial class ProfilePicker : UserControl
{
    private const double PictureSize = 128;

    public ProfilePicker()
    {
        InitializeComponent();
        Loaded += async (_, _) => await LoadAsync();
    }

    /// <summary>A locked profile always asks for its PIN, so it cannot be skipped.</summary>
    public static bool IsNeeded => App.Services.Account.Session is { } session && (App.Services.Settings.Current.AskProfile || session.ProfileHasPin);

    public event Action? Done;

    private async Task LoadAsync()
    {
        SetBusy(true);
        Notice.IsOpen = false;
        Offline.Visibility = Visibility.Collapsed;
        try
        {
            var profiles = await App.Services.Sync.GetProfilesAsync();
            if (profiles is [{ HasPin: false } only])
            {
                await UseAsync(only);
                return;
            }
            Remember.IsChecked = !App.Services.Settings.Current.AskProfile;
            People.ItemsSource = Items.From(profiles.Select(Card));
        }
        catch (AccountException error)
        {
            // The session may have ended, which leaves nothing to choose from.
            if (App.Services.Account.Session is not { } session)
            {
                Done?.Invoke();
                return;
            }
            Tell(error.Message);
            Offline.Visibility = Visibility.Visible;
            Continue.Content = $"Continue as {(session.ProfileName.Length > 0 ? session.ProfileName : "the last profile")}";
            Continue.Visibility = Ui.When(!session.ProfileHasPin);
        }
        SetBusy(false);
    }

    private Button Card(Profile profile)
    {
        var picture = new Image { Stretch = Stretch.UniformToFill };
        Artwork.Show(picture, string.IsNullOrEmpty(profile.Picture) ? null : profile.Picture, (int)PictureSize);
        var name = profile.Name.Length > 0 ? profile.Name : $"Profile {profile.Index}";
        var face = new Border
        {
            Width = PictureSize,
            Height = PictureSize,
            CornerRadius = new CornerRadius(PictureSize / 2),
            Background = new SolidColorBrush(ParseColor(profile.Color)),
            Child = new Grid
            {
                Children =
                {
                    new TextBlock
                    {
                        Text = name[..1].ToUpperInvariant(), FontSize = 48, Foreground = new SolidColorBrush(Color.FromArgb(255, 255, 255, 255)),
                        HorizontalAlignment = HorizontalAlignment.Center, VerticalAlignment = VerticalAlignment.Center,
                    },
                    picture,
                },
            },
        };
        var caption = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 6, HorizontalAlignment = HorizontalAlignment.Center };
        if (profile.HasPin) caption.Children.Add(new FontIcon { Glyph = "\uE72E", FontSize = 12 });
        caption.Children.Add(new TextBlock { Text = name, MaxWidth = 120, TextTrimming = TextTrimming.CharacterEllipsis });

        var card = new Button
        {
            Style = (Style)Application.Current.Resources["BareButton"],
            Padding = new Thickness(16),
            Content = new StackPanel { Spacing = 12, Children = { face, caption } },
        };
        AutomationProperties.SetName(card, profile.HasPin ? $"{name}, locked" : name);
        card.Click += async (_, _) => await ChooseAsync(profile);
        return card;
    }

    private static Color ParseColor(string? hex) =>
        hex?.TrimStart('#') is { Length: 6 } digits && int.TryParse(digits, System.Globalization.NumberStyles.HexNumber, null, out var rgb)
            ? Color.FromArgb(255, (byte)(rgb >> 16), (byte)(rgb >> 8), (byte)rgb)
            : Color.FromArgb(255, 0x3A, 0x6E, 0x8F);

    private async Task ChooseAsync(Profile profile)
    {
        Notice.IsOpen = false;
        SetBusy(true);
        try
        {
            if (await ProfileLock.OpenAsync(profile, this))
            {
                App.Services.Settings.Update(s => s with { AskProfile = Remember.IsChecked != true });
                await UseAsync(profile);
                return;
            }
        }
        catch (AccountException error) { Tell(error.Message); }
        SetBusy(false);
    }

    private async Task UseAsync(Profile profile)
    {
        // The last profile's data is already open, so the app can start and catch up afterwards.
        if (App.Services.Account.Session is { } session && session.Profile == profile.Index && session.AddonProfile == profile.AddonProfile
            && session.ProfileName.Length > 0 && session.ProfileHasPin == profile.HasPin) _ = App.Services.Sync.SyncAsync();
        else await App.Services.Sync.UseProfileAsync(profile);
        Done?.Invoke();
    }

    private void SetBusy(bool busy)
    {
        Busy.IsActive = busy;
        People.Opacity = busy ? 0.4 : 1;
        People.IsHitTestVisible = Remember.IsEnabled = !busy;
    }

    private void Tell(string message) => (Notice.Message, Notice.IsOpen) = (message, true);

    private async void Retry_Click(object sender, RoutedEventArgs e) => await LoadAsync();

    private void Continue_Click(object sender, RoutedEventArgs e) => Done?.Invoke();
}
