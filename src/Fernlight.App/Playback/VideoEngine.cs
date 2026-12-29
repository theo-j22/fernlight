using Fernlight.Core;
using Microsoft.UI.Dispatching;
using SubtitleTrack = Fernlight.Core.SubtitleTrack;

namespace Fernlight.App.Playback;

/// <summary>What to open and where to start. Tracks are named by the engine's own ids.</summary>
public sealed record VideoRequest(string Url, long StartMs)
{
    /// <summary>The sound, if it is not in the same file.</summary>
    public string? SoundUrl { get; init; }
    public IReadOnlyDictionary<string, string> Headers { get; init; } = new Dictionary<string, string>();
    public string AudioLanguages { get; init; } = "";
    public string SubtitleLanguages { get; init; } = "";
    public int? AudioTrack { get; init; }
    public int? SubtitleTrack { get; init; }
    public SubtitleTrack? AddonSubtitle { get; init; }
}

public sealed record VideoTrack(int Id, string Name, bool Selected);

public enum PictureFit { Fit, Fill, Stretch }

/// <summary>A video player drawing on a <see cref="VideoSurface"/>. Used, and heard from, on the UI thread only.</summary>
public abstract class VideoEngine(DispatcherQueue ui)
{
    /// <summary>The id that means no track.</summary>
    public const int Off = -1;

    private bool _closed;

    public event Action<bool>? PlayingChanged;
    public event Action? Failed;
    public event Action? Ended;

    /// <summary>The first picture has been shown.</summary>
    public abstract bool HasPicture { get; }
    /// <summary>Playback is held up by the connection.</summary>
    public abstract bool IsWaiting { get; }
    public abstract long Time { get; }
    public abstract long Duration { get; }
    /// <summary>The time up to which the video is downloaded, for engines that know.</summary>
    public virtual long? BufferedUntil => null;

    /// <summary>Width by height of the picture as it should look, once known.</summary>
    public abstract double? Shape { get; }

    /// <summary>Zero while it is not known.</summary>
    public virtual double FramesPerSecond => 0;

    /// <summary>The picture goes to the screen in HDR.</summary>
    public virtual bool ShowsHdr => false;

    /// <summary>Tells the engine which HDR screen it is on, or that there is none, for engines that can use it.</summary>
    public virtual void SetScreen(HdrScreen? screen) { }

    public abstract double Speed { get; set; }
    public abstract IReadOnlyList<VideoTrack> AudioTracks { get; }
    public abstract IReadOnlyList<VideoTrack> SubtitleTracks { get; }

    public abstract IReadOnlyList<Chapter> Chapters { get; }

    public abstract void Play(VideoRequest request);
    public abstract void TogglePause();
    public abstract void Seek(long milliseconds);
    /// <summary>In percent. More than 100 makes quiet sound louder.</summary>
    public abstract void SetVolume(int percent);
    public abstract void SelectAudio(int id);
    public abstract void SelectSubtitle(int id);
    public abstract void AddSubtitle(SubtitleTrack subtitle);
    public abstract void SetAudioDelay(int milliseconds);
    public abstract void SetSubtitleDelay(int milliseconds);
    public abstract void SetFit(PictureFit fit, double width, double height);

    /// <summary>Returns false if a new style needs a new engine.</summary>
    public virtual bool TrySetStyle(SubtitleStyle style) => false;

    /// <summary>Moves subtitles above the player's controls, if the engine can do that while playing.</summary>
    public virtual void MakeRoomForControls(bool room) { }

    /// <summary>Stops for good. The task ends once nothing plays any more.</summary>
    public Task CloseAsync()
    {
        if (_closed) return Task.CompletedTask;
        _closed = true;
        return StopAsync();
    }

    protected bool IsClosed => _closed;
    protected abstract Task StopAsync();

    protected void RaisePlaying(bool playing) => Raise(() => PlayingChanged?.Invoke(playing));
    protected void RaiseFailed() => Raise(() => Failed?.Invoke());
    protected void RaiseEnded() => Raise(() => Ended?.Invoke());

    /// <summary>The engines report from their own threads.</summary>
    protected void Raise(Action action) => ui.TryEnqueue(() =>
    {
        if (!_closed) action();
    });
}
