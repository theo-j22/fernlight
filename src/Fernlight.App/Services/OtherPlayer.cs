using System.ComponentModel;
using System.Diagnostics;
using Fernlight.Core;

namespace Fernlight.App.Services;

/// <summary>A video player outside this app that the user has chosen in the settings.</summary>
internal static class OtherPlayer
{
    private static string Program => App.Services.Settings.Current.OtherPlayer;

    public static string? Name => Program.Length > 0 ? Path.GetFileNameWithoutExtension(Program) : null;

    /// <summary>Links that need extra headers, and torrents, only play inside the app.</summary>
    public static bool CanPlay(string url, StreamSource? source) =>
        Name is not null && Uri.TryCreate(url, UriKind.Absolute, out var uri) && uri.Scheme is "http" or "https" && source is null or { Torrent: null, ServerId: null, RequestHeaders.Count: 0 };

    public static bool Play(string url)
    {
        try
        {
            using var process = Process.Start(new ProcessStartInfo(Program)
            {
                ArgumentList = { new Uri(url).AbsoluteUri },
                // In the app's own folder it would keep that folder in use after the app has closed.
                WorkingDirectory = Path.GetDirectoryName(Program),
            });
            return true;
        }
        catch (Exception error) when (error is Win32Exception or FileNotFoundException)
        {
            Log.Write(error);
            return false;
        }
    }
}
