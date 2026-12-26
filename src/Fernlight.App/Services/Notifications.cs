using System.Security.Cryptography;
using System.Text;
using Fernlight.Core;
using Microsoft.UI.Dispatching;
using Microsoft.Windows.AppNotifications;
using Microsoft.Windows.AppNotifications.Builder;

namespace Fernlight.App.Services;

/// <summary>Windows notifications with a picture and buttons.</summary>
internal static class Notifications
{
    private static readonly string Pictures = Path.Combine(AppServices.DataFolder, "notifications");
    private static bool _ready;

    /// <param name="chosen">Called on the UI thread with what the user clicked.</param>
    public static void Start(DispatcherQueue ui, Action<IDictionary<string, string>> chosen)
    {
        // Windows would remember a test copy as the app to open.
        if (Environment.GetEnvironmentVariable("FERNLIGHT_DATA") is { Length: > 0 }) return;
        try
        {
            if (!AppNotificationManager.IsSupported()) return;
            var manager = AppNotificationManager.Default;
            // Windows wants to know who listens before it registers.
            manager.NotificationInvoked += (_, args) =>
            {
                var arguments = args.Arguments.ToDictionary();
                ui.TryEnqueue(() => chosen(arguments));
            };
            manager.Register();
            _ready = true;
        }
        catch (Exception error) { Log.Write(error); } // Without them the app works as before.
    }

    public static void Stop()
    {
        if (!_ready) return;
        _ready = false;
        try { AppNotificationManager.Default.Unregister(); }
        catch (Exception error) { Log.Write(error); }
    }

    /// <summary>What a click on the notification, or on one of its buttons, does.</summary>
    public sealed record Choice(string Text, params (string Name, string Value)[] Arguments);

    /// <summary>Returns false if Windows does not show it.</summary>
    /// <param name="click">For a click beside the buttons.</param>
    public static async Task<bool> ShowAsync(string title, string text, string? picture, Choice click, params Choice[] buttons)
    {
        if (!_ready) return false;
        try
        {
            var builder = new AppNotificationBuilder().AddText(title).AddText(text);
            foreach (var (name, value) in click.Arguments) builder.AddArgument(name, value);
            foreach (var choice in buttons)
            {
                var button = new AppNotificationButton(choice.Text);
                foreach (var (name, value) in choice.Arguments) button.AddArgument(name, value);
                builder.AddButton(button);
            }
            if (await FileAsync(picture) is { } file) builder.SetHeroImage(new Uri(file));
            AppNotificationManager.Default.Show(builder.BuildNotification());
            return true;
        }
        catch (Exception error)
        {
            Log.Write(error);
            return false;
        }
    }

    /// <summary>Windows only takes pictures from this PC.</summary>
    private static async Task<string?> FileAsync(string? url)
    {
        using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(10));
        try
        {
            if (url is null || await App.Services.Images.GetAsync(url, limit.Token) is not { } bytes) return null;
            var kind = bytes is [0xFF, 0xD8, ..] ? "jpg" : bytes is [0x89, 0x50, ..] ? "png" : null;
            if (kind is null) return null;
            Directory.CreateDirectory(Pictures);
            foreach (var old in new DirectoryInfo(Pictures).EnumerateFiles().Where(f => f.LastWriteTimeUtc < DateTime.UtcNow.AddDays(-7))) old.Delete();
            var file = Path.Combine(Pictures, $"{Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(url)))[..24]}.{kind}");
            await File.WriteAllBytesAsync(file, bytes, limit.Token);
            return file;
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException or OperationCanceledException) { return null; }
    }
}
