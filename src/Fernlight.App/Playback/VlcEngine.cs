using System.Runtime.InteropServices;
using Fernlight.App.Services;
using Fernlight.Core;
using LibVLCSharp.Shared;
using SubtitleTrack = Fernlight.Core.SubtitleTrack;

namespace Fernlight.App.Playback;

/// <summary>Plays with LibVLC, on this PC or on a Chromecast.</summary>
/// <remarks>LibVLC deadlocks if it is called back from one of its events, so those only queue work for the UI thread.</remarks>
internal sealed class VlcEngine : VideoEngine
{
    private readonly VideoSurface _surface;
    private readonly LibVLC _vlc;
    private readonly MediaPlayer _player;
    private readonly nint _device, _context, _swapChain;
    private long _start;
    private float _buffered;
    private bool _hasPicture;

    public VlcEngine(VideoSurface surface, SubtitleStyle style, bool hardwareDecoding, RendererItem? chromecast) : base(surface.DispatcherQueue)
    {
        _surface = surface;
        Load();
        (_device, _context, _swapChain) = Direct3D.Create(surface.PixelWidth, surface.PixelHeight);
        try
        {
            _vlc = new LibVLC([$"--winrt-d3dcontext=0x{_context:x}", $"--winrt-swapchain=0x{_swapChain:x}", .. style.VlcOptions()]);
            _player = new MediaPlayer(_vlc) { EnableHardwareDecoding = hardwareDecoding };
        }
        catch
        {
            _vlc?.Dispose();
            ReleaseDirect3D();
            throw;
        }
        if (chromecast is not null) _player.SetRenderer(chromecast);

        Surface_Resized();
        surface.Resized += Surface_Resized;
        surface.Show(_swapChain);

        _player.Playing += (_, _) => RaisePlaying(true);
        _player.Paused += (_, _) => RaisePlaying(false);
        _player.Buffering += (_, b) => Raise(() => _buffered = b.Cache);
        _player.EncounteredError += (_, _) => RaiseFailed();
        _player.EndReached += (_, _) => RaiseEnded();
    }

    /// <summary>Finds the copy of LibVLC that comes with the app.</summary>
    public static void Load()
    {
        var kind = RuntimeInformation.ProcessArchitecture == Architecture.Arm64 ? "win-arm64" : "win-x64";
        LibVLCSharp.Shared.Core.Initialize(Path.Combine(AppContext.BaseDirectory, "libvlc", kind));
    }

    /// <summary>LibVLC has no event for the first picture, so this goes by the time and the buffer.</summary>
    public override bool HasPicture
    {
        get
        {
            var time = _player.Time;
            return _hasPicture = _hasPicture || _player.IsPlaying && time > 0 && (time > _start && _buffered >= 100 || time > _start + 1500);
        }
    }

    public override bool IsWaiting => _buffered < 100;
    public override long Time => _player.Time;
    public override long Duration => _player.Length;

    public override double? Shape
    {
        get
        {
            using var media = _player.Media;
            var video = media?.Tracks.FirstOrDefault(t => t.TrackType == TrackType.Video).Data.Video;
            if (video is not { Width: > 0, Height: > 0 } v) return null;
            var shape = (double)v.Width / v.Height * (v is { SarNum: > 0, SarDen: > 0 } ? (double)v.SarNum / v.SarDen : 1);
            // Turned by a quarter, as phones record.
            return v.Orientation is VideoOrientation.LeftTop or VideoOrientation.LeftBottom or VideoOrientation.RightTop or VideoOrientation.RightBottom ? 1 / shape : shape;
        }
    }

    public override double FramesPerSecond
    {
        get
        {
            using var media = _player.Media;
            return media?.Tracks.FirstOrDefault(t => t.TrackType == TrackType.Video).Data.Video is { FrameRateNum: > 0, FrameRateDen: > 0 } v ? (double)v.FrameRateNum / v.FrameRateDen : 0;
        }
    }

    public override double Speed
    {
        get => _player.Rate;
        set => _player.SetRate((float)value);
    }

    public override IReadOnlyList<VideoTrack> AudioTracks
    {
        get
        {
            var current = _player.AudioTrack;
            return [.. _player.AudioTrackDescription.Where(t => t.Id >= 0).Select(t => new VideoTrack(t.Id, t.Name ?? $"Track {t.Id}", t.Id == current))];
        }
    }

    public override IReadOnlyList<VideoTrack> SubtitleTracks
    {
        get
        {
            var current = _player.Spu;
            return [.. _player.SpuDescription.Where(t => t.Id >= 0).Select(t => new VideoTrack(t.Id, t.Name ?? $"Track {t.Id}", t.Id == current))];
        }
    }

    public override IReadOnlyList<Chapter> Chapters =>
        [.. _player.FullChapterDescriptions().Select((c, index) => new Chapter(c.TimeOffset, string.IsNullOrEmpty(c.Name) ? $"Chapter {index + 1}" : c.Name))];

    public override void Play(VideoRequest request)
    {
        (_start, _buffered, _hasPicture) = (request.StartMs, 0, false);
        List<string> options = [":network-caching=3000"];
        if (_start > 0) options.Add($":start-time={_start / 1000}");
        if (request.AudioLanguages.Length > 0) options.Add($":audio-language={request.AudioLanguages}");
        if (request.SubtitleLanguages.Length > 0) options.Add($":sub-language={request.SubtitleLanguages}");
        if (request.AudioTrack is >= 0 and var audio) options.Add($":audio-track-id={audio}");
        if (request.SubtitleTrack is >= 0 and var subtitle) options.Add($":sub-track-id={subtitle}");

        using var media = new Media(_vlc, new Uri(request.Url), VlcOptions.Of(request.Headers, options));
        if (request.SoundUrl is { } sound) media.AddSlave(MediaSlaveType.Audio, 4, sound);
        if (request.AddonSubtitle is { } file) media.AddSlave(MediaSlaveType.Subtitle, 4, file.Url);
        _player.Play(media);
    }

    public override void TogglePause() => _player.Pause();
    public override void Seek(long milliseconds)
    {
        _player.Time = milliseconds;
        // While paused, LibVLC would keep showing the old picture.
        if (_player.State == VLCState.Paused) _player.NextFrame();
    }

    public override void SetVolume(int percent) => _player.Volume = percent;
    public override void SelectAudio(int id) => _player.SetAudioTrack(id);
    public override void SelectSubtitle(int id) => _player.SetSpu(id);
    public override void AddSubtitle(SubtitleTrack subtitle) => _player.AddSlave(MediaSlaveType.Subtitle, subtitle.Url, true);
    public override void SetAudioDelay(int milliseconds) => _player.SetAudioDelay(milliseconds * 1000L);
    public override void SetSubtitleDelay(int milliseconds) => _player.SetSpuDelay(milliseconds * 1000L);

    public override void SetFit(PictureFit fit, double width, double height)
    {
        var window = $"{(int)width}:{(int)height}";
        _player.CropGeometry = fit == PictureFit.Fill ? window : null;
        _player.AspectRatio = fit == PictureFit.Stretch ? window : null;
    }

    private void Surface_Resized() => Direct3D.SetVlcSize(_swapChain, _surface.PixelWidth, _surface.PixelHeight);

    protected override Task StopAsync()
    {
        _surface.Resized -= Surface_Resized;
        _surface.Show(0);
        // Stopping waits for LibVLC's threads, which could freeze the window on a stalled connection.
        return Task.Run(() =>
        {
            try
            {
                _player.Stop();
                _player.Dispose();
                _vlc.Dispose();
                ReleaseDirect3D();
            }
            catch (Exception error) { Log.Write(error); }
        });
    }

    private void ReleaseDirect3D()
    {
        Direct3D.Release(_swapChain);
        Direct3D.Release(_context);
        Direct3D.Release(_device);
    }
}

/// <summary>Looks for Chromecasts until it is closed.</summary>
internal sealed class ChromecastSearch
{
    private readonly LibVLC _vlc;
    private readonly List<RendererDiscoverer> _searches = [];

    /// <param name="found">Called from a thread of LibVLC.</param>
    public ChromecastSearch(Action<RendererItem> found)
    {
        VlcEngine.Load();
        _vlc = new LibVLC();
        foreach (var kind in _vlc.RendererList)
        {
            var search = new RendererDiscoverer(_vlc, kind.Name);
            search.ItemAdded += (_, a) =>
            {
                if (a.RendererItem.CanRenderVideo) found(a.RendererItem);
            };
            if (search.Start()) _searches.Add(search);
            else search.Dispose();
        }
    }

    /// <summary>Waits for LibVLC, so not for the UI thread.</summary>
    public void Close()
    {
        foreach (var search in _searches)
        {
            search.Stop();
            search.Dispose();
        }
        _vlc.Dispose();
    }
}
