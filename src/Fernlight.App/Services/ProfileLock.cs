using Fernlight.Core;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Fernlight.App.Services;

internal static class ProfileLock
{
    /// <summary>Asks for the PIN if the profile has one. Returns false if the user backs out, and throws if it is wrong.</summary>
    public static async Task<bool> OpenAsync(Profile profile, FrameworkElement owner, CancellationToken ct = default)
    {
        if (!profile.HasPin) return true;
        var pin = new PasswordBox { Header = $"PIN for {profile.Name}" };
        var dialog = new ContentDialog
        {
            XamlRoot = owner.XamlRoot,
            RequestedTheme = owner.ActualTheme,
            Title = "This profile is locked",
            Content = pin,
            PrimaryButtonText = "Unlock",
            CloseButtonText = "Cancel",
            DefaultButton = ContentDialogButton.Primary,
        };
        if (await dialog.ShowAsync() != ContentDialogResult.Primary) return false;
        if (await App.Services.Sync.CheckPinAsync(profile, pin.Password, ct) is { } refused) throw new AccountException(refused);
        return true;
    }
}
