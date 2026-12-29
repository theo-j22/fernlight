using System.Runtime.InteropServices;
using Fernlight.Core;
using LibVLCSharp.Shared;

namespace Fernlight.App.Playback;

/// <summary>Plays a small video without sound into memory.</summary>
/// <remarks>As for <see cref="PreviewMaker"/>, this is LibVLC whichever engine is chosen, because that can draw into memory.</remarks>
internal sealed class SilentPlayer : IDisposable
{
    private static readonly Lock Gate = new();
    private static LibVLC? _vlc;

    private readonly YouTubePreview _video;
    private readonly MediaPlayer _player;
    private readonly nint _frame;
    private readonly byte[] _pixels;
    // LibVLC calls these from its own threads, so they have to stay alive.
    private readonly MediaPlayer.LibVLCVideoLockCb _lock;
    private readonly MediaPlayer.LibVLCVideoDisplayCb _display;

    /// <summary>Starts at once. This can take a moment, so it does not belong on the UI thread.</summary>
    /// <param name="shown">Called on another thread for each new picture.</param>
    public SilentPlayer(YouTubePreview video, int width, int height, long startMs, Action shown)
    {
        _video = video;
        lock (Gate)
        {
            if (_vlc is null)
            {
                VlcEngine.Load();
                _vlc = new LibVLC("--no-audio", "--no-spu", "--no-osd", "--no-stats", "--avcodec-hw=none");
            }
        }
        _pixels = new byte[width * height * 4];
        _frame = Marshal.AllocHGlobal(_pixels.Length);
        _player = new MediaPlayer(_vlc);
        _lock = (_, planes) =>
        {
            Marshal.WriteIntPtr(planes, _frame);
            return 0;
        };
        _display = (_, _) =>
        {
            lock (_pixels)
            {
                Marshal.Copy(_frame, _pixels, 0, _pixels.Length);
                // The fourth byte is unused by LibVLC, but means transparent to WinUI.
                for (var i = 3; i < _pixels.Length; i += 4) _pixels[i] = 255;
            }
            shown();
        };
        _player.SetVideoFormat("RV32", (uint)width, (uint)height, (uint)width * 4);
        _player.SetVideoCallbacks(_lock, null, _display);
        using var media = new Media(_vlc, new Uri(video.Url), ":network-caching=500", $":start-time={startMs / 1000}");
        _player.Play(media);
    }

    /// <summary>Hands over the latest picture.</summary>
    public void Read(Stream to)
    {
        lock (_pixels) to.Write(_pixels);
    }

    /// <summary>Stopping can wait for a stalled connection, so this does not belong on the UI thread either.</summary>
    public void Dispose()
    {
        _player.Stop();
        _player.Dispose();
        _video.Dispose();
        Marshal.FreeHGlobal(_frame);
    }
}
