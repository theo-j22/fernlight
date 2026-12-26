using System.Runtime.InteropServices;
using LibVLCSharp.Shared;

namespace Fernlight.App.Playback;

/// <summary>A small picture of a video as BGRA pixels.</summary>
public sealed record Preview(byte[] Pixels, int Width, int Height);

/// <summary>Gets small pictures from any moment of a video, over a connection of its own.</summary>
/// <remarks>This always uses LibVLC, whichever engine plays, because that can draw into memory.</remarks>
internal sealed class PreviewMaker : IDisposable
{
    public const int Width = 240, Height = 136;
    private const int StepMs = 10_000, MaxKept = 400;
    private static readonly TimeSpan Limit = TimeSpan.FromSeconds(8);

    private readonly LibVLC _vlc;
    private readonly MediaPlayer _player;
    private readonly Uri _url;
    private readonly IReadOnlyDictionary<string, string> _headers;
    private readonly nint _frame = Marshal.AllocHGlobal(Width * Height * 4);
    private readonly SemaphoreSlim _one = new(1, 1);
    private readonly Dictionary<long, Preview> _kept = [];
    private readonly AutoResetEvent _shown = new(false);
    // LibVLC calls these from its own threads, so they have to stay alive.
    private readonly MediaPlayer.LibVLCVideoLockCb _lock;
    private readonly MediaPlayer.LibVLCVideoDisplayCb _display;
    private volatile bool _failed;
    private volatile bool _closed;

    public PreviewMaker(string url, IReadOnlyDictionary<string, string> headers)
    {
        _vlc = new LibVLC("--no-audio", "--no-spu", "--no-osd", "--input-fast-seek", "--avcodec-skiploopfilter=4", "--avcodec-hw=none", "--no-stats");
        _player = new MediaPlayer(_vlc);
        _url = new Uri(url);
        _headers = headers;
        _lock = (_, planes) =>
        {
            Marshal.WriteIntPtr(planes, _frame);
            return 0;
        };
        _display = (_, _) => _shown.Set();
        _player.SetVideoFormat("RV32", Width, Height, Width * 4);
        _player.SetVideoCallbacks(_lock, null, _display);
        _player.EncounteredError += (_, _) => _failed = true;
    }

    /// <summary>Moments close to each other share a picture.</summary>
    public static long Step(long milliseconds) => milliseconds / StepMs * StepMs;

    public Preview? Find(long milliseconds)
    {
        lock (_kept) return _kept.GetValueOrDefault(Step(milliseconds));
    }

    /// <summary>Null if there is none, or if another moment has been asked for since.</summary>
    public async Task<Preview?> GetAsync(long milliseconds, CancellationToken ct)
    {
        var step = Step(milliseconds);
        await _one.WaitAsync(ct).ConfigureAwait(false);
        try
        {
            if (Find(step) is { } known) return known;
            if (_closed || _failed) return null;
            return await Task.Run(() => Make(step, ct), ct).ConfigureAwait(false);
        }
        finally { _one.Release(); }
    }

    private Preview? Make(long step, CancellationToken ct)
    {
        // Opening it again at the moment is exact. Jumping in a paused player shows older pictures first.
        using (var media = new Media(_vlc, _url, VlcOptions.Of(_headers, ":start-paused", ":network-caching=300",
            $":start-time={Math.Max(1, step / 1000)}")))
        {
            _shown.Reset();
            _player.Play(media);
        }
        if (!Wait(Limit, ct)) return null;

        var pixels = new byte[Width * Height * 4];
        Marshal.Copy(_frame, pixels, 0, pixels.Length);
        // The fourth byte is unused by LibVLC, but means transparent to WinUI.
        for (var i = 3; i < pixels.Length; i += 4) pixels[i] = 255;
        var preview = new Preview(pixels, Width, Height);
        lock (_kept)
        {
            if (_kept.Count >= MaxKept) _kept.Clear();
            _kept[step] = preview;
        }
        return preview;
    }

    private bool Wait(TimeSpan limit, CancellationToken ct)
    {
        var until = DateTime.UtcNow + limit;
        while (!_shown.WaitOne(100))
            if (_failed || _closed || ct.IsCancellationRequested || DateTime.UtcNow > until) return false;
        return true;
    }

    /// <summary>Stopping can wait for a stalled connection, so this does not belong on the UI thread.</summary>
    public void Dispose()
    {
        _closed = true;
        _one.Wait();
        _player.Stop();
        _player.Dispose();
        _vlc.Dispose();
        Marshal.FreeHGlobal(_frame);
        _shown.Dispose();
    }
}
