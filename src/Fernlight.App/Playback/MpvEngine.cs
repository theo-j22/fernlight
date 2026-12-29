using System.Globalization;
using System.Runtime.InteropServices;
using Fernlight.App.Services;
using Fernlight.Core;
using SubtitleTrack = Fernlight.Core.SubtitleTrack;

namespace Fernlight.App.Playback;

/// <summary>The functions of libmpv, which the user or the build puts next to the app.</summary>
internal static unsafe partial class Mpv
{
    private const string Name = "libmpv-2";
    private static readonly string[] Places =
        [Path.Combine(AppContext.BaseDirectory, "mpv", "libmpv-2.dll"), Path.Combine(AppServices.DataFolder, "mpv", "libmpv-2.dll")];

    public const int FormatString = 1, FormatFlag = 3, FormatInt64 = 4, FormatDouble = 5;
    public const int Shutdown = 1, EndFile = 7, FileLoaded = 8, VideoReconfig = 17, PlaybackRestart = 21, PropertyChange = 22;
    public const int EndOfFile = 0, EndedWithError = 4;

    static Mpv() => NativeLibrary.SetDllImportResolver(typeof(Mpv).Assembly, (name, _, _) =>
        name == Name && Find() is { } path ? NativeLibrary.Load(path) : 0);

    public static string? Find() => Places.FirstOrDefault(File.Exists);

    /// <summary>Copies a library the user has chosen to where the app looks for it.</summary>
    public static void Install(string path)
    {
        Directory.CreateDirectory(Path.GetDirectoryName(Places[1])!);
        File.Copy(path, Places[1], overwrite: true);
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct Event
    {
        public int Id, Error;
        public ulong ReplyData;
        public nint Data;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct Property
    {
        public nint Name;
        public int Format;
        public nint Data;
    }

    [LibraryImport(Name)] public static partial nint mpv_create();
    [LibraryImport(Name)] public static partial int mpv_initialize(nint handle);
    [LibraryImport(Name)] public static partial void mpv_terminate_destroy(nint handle);
    [LibraryImport(Name)] public static partial void mpv_wakeup(nint handle);
    [LibraryImport(Name)] public static partial Event* mpv_wait_event(nint handle, double timeout);
    [LibraryImport(Name)] public static partial nint mpv_error_string(int error);
    [LibraryImport(Name, StringMarshalling = StringMarshalling.Utf8)] public static partial int mpv_set_option_string(nint handle, string name, string value);
    [LibraryImport(Name, StringMarshalling = StringMarshalling.Utf8)] public static partial int mpv_set_property_async(nint handle, ulong reply, string name, int format, void* data);
    [LibraryImport(Name, StringMarshalling = StringMarshalling.Utf8)] public static partial int mpv_command_async(nint handle, ulong reply, string?[] arguments);
    [LibraryImport(Name, StringMarshalling = StringMarshalling.Utf8)] public static partial int mpv_observe_property(nint handle, ulong reply, string name, int format);
    [LibraryImport(Name, StringMarshalling = StringMarshalling.Utf8)] public static partial int mpv_get_property(nint handle, string name, int format, void* data);
    [LibraryImport(Name)] public static partial void mpv_free(nint data);
}

/// <summary>Plays with mpv.</summary>
/// <remarks>
/// mpv draws into its own swap chain, which the surface shows. Every request is sent without waiting for the answer, and
/// one thread listens for events, so a stalled connection cannot freeze the window.
/// </remarks>
internal sealed unsafe class MpvEngine : VideoEngine
{
    private readonly VideoSurface _surface;
    private readonly nint _mpv;
    private readonly TaskCompletionSource _stopped = new(TaskCreationOptions.RunContinuationsAsynchronously);
    private volatile bool _closing, _hasPicture, _waiting = true, _paused, _loaded;
    // Seconds, written by the thread that listens.
    private double _time, _duration, _bufferedUntil;
    // Pixels, already corrected for the shape of a pixel.
    private double _width, _height;
    private double _rate;
    private volatile IReadOnlyList<MpvTrack> _tracks = [];
    private volatile IReadOnlyList<Chapter> _chapters = [];
    private double _speed = 1;
    private readonly Upscaling _upscaling;
    private double _sourceHeight;
    private int _scale = 1;
    // The subtitle on a round background. The thread that listens draws it when one of these has changed.
    private volatile bool _captionChanged, _raised;
    private volatile SubtitleStyle _style;
    private volatile string? _subtitleCodec;
    private volatile bool _drawsCaption;
    private double _screenWidth, _screenHeight;
    // HDR. The screen comes from the UI thread, and how the video stores brightness from the one that listens.
    private readonly Lock _hdrLock = new();
    private HdrScreen? _screen;
    private string? _transfer;
    private volatile bool _showsHdr;

    public MpvEngine(VideoSurface surface, AppSettings settings) : base(surface.DispatcherQueue)
    {
        _surface = surface;
        _style = settings.Subtitles;
        _upscaling = EnergySaver.IsOn ? Upscaling.Off : settings.Upscaling;
        _mpv = Mpv.mpv_create();
        if (_mpv == 0) throw new InvalidOperationException("mpv could not be created.");
        try
        {
            foreach (var (name, value) in ((string, string)[])
            [
                ("vo", "gpu-next"), ("gpu-api", "d3d11"), ("gpu-context", "d3d11"),
                ("d3d11-output-mode", "composition"), ("d3d11-composition-size", Size),
                ("hwdec", settings.HardwareDecoding ? "auto-safe" : "no"),
                ("audio-channels", settings.Stereo ? "stereo" : "auto-safe"), ("volume-max", "200"), ("idle", "yes"), ("osd-level", "0"), ("ytdl", "no"),
                // The receiver decodes these itself, which only works if nothing else uses the sound output.
                .. settings is { Passthrough: true, Stereo: false } ? [("audio-spdif", "ac3,eac3,dts-hd,truehd"), ("audio-exclusive", "yes")] : ((string, string)[])[],
                ("sub-auto", "no"), ("audio-client-name", "Fernlight"),
                .. settings.Subtitles.MpvOptions(),
            ])
            {
                var result = Mpv.mpv_set_option_string(_mpv, name, value);
                // A build without scripts has no such option, and nothing to turn off.
                if (name != "ytdl") Report(result, name);
            }
            var started = Mpv.mpv_initialize(_mpv);
            if (started < 0) throw new InvalidOperationException($"mpv could not start: {Describe(started)}");
        }
        catch
        {
            Mpv.mpv_terminate_destroy(_mpv);
            throw;
        }

        foreach (var name in (string[])["time-pos", "duration", "demuxer-cache-time", "dwidth", "dheight", "osd-width", "osd-height", "video-params/h", "container-fps"]) Mpv.mpv_observe_property(_mpv, 0, name, Mpv.FormatDouble);
        foreach (var name in (string[])["pause", "paused-for-cache"]) Mpv.mpv_observe_property(_mpv, 0, name, Mpv.FormatFlag);
        foreach (var name in (string[])["track-list", "chapter-list", "sub-text", "current-tracks/sub/codec", "video-out-params/gamma", "video-target-params/gamma"]) Mpv.mpv_observe_property(_mpv, 0, name, Mpv.FormatString);
        surface.Resized += Surface_Resized;
        new Thread(Listen) { IsBackground = true, Name = "mpv events" }.Start();
    }

    private string Size => $"{_surface.PixelWidth}x{_surface.PixelHeight}";

    public override bool HasPicture => _hasPicture;
    public override bool IsWaiting => _waiting;
    public override long Time => Milliseconds(ref _time);
    public override long Duration => Milliseconds(ref _duration);
    public override long? BufferedUntil => Milliseconds(ref _bufferedUntil) is > 0 and var until ? until : null;

    public override double? Shape => (Volatile.Read(ref _width), Volatile.Read(ref _height)) is (> 0 and var width, > 0 and var height) ? width / height : null;

    public override double FramesPerSecond => Volatile.Read(ref _rate);

    public override bool ShowsHdr => _showsHdr;

    public override void SetScreen(HdrScreen? screen) => UseHdr(() => _screen = screen);

    public override double Speed
    {
        get => _speed;
        set => Set("speed", _speed = value);
    }

    public override IReadOnlyList<VideoTrack> AudioTracks => [.. _tracks.Where(t => t.IsAudio).Select(t => new VideoTrack(t.Id, t.Name, t.Selected))];
    public override IReadOnlyList<VideoTrack> SubtitleTracks =>
        [.. _tracks.Where(t => !t.IsAudio && !t.IsExternal).Select(t => new VideoTrack(t.Id, t.Name, t.Selected))];

    public override IReadOnlyList<Chapter> Chapters => _chapters;

    public override void Play(VideoRequest request)
    {
        (_hasPicture, _waiting, _loaded) = (false, true, false);
        Set("start", request.StartMs / 1000.0);
        Set("alang", request.AudioLanguages.Replace(" ", ""));
        Set("slang", request.SubtitleLanguages.Replace(" ", ""));
        Set("aid", Track(request.AudioTrack));
        Set("sid", Track(request.SubtitleTrack));
        Command("change-list", "sub-files", "clr", "");
        if (request.AddonSubtitle is { } file) Command("change-list", "sub-files", "append", file.Url);
        Command("change-list", "audio-files", "clr", "");
        if (request.SoundUrl is { } sound) Command("change-list", "audio-files", "append", sound);
        Command("change-list", "http-header-fields", "clr", "");
        foreach (var (name, value) in request.Headers)
        {
            if (name.Equals("User-Agent", StringComparison.OrdinalIgnoreCase)) Set("user-agent", value);
            else if (name.Equals("Referer", StringComparison.OrdinalIgnoreCase)) Set("referrer", value);
            else Command("change-list", "http-header-fields", "append", $"{name}: {value}");
        }
        // A torrent is handed over by this PC, and may need long to find a part.
        Set("network-timeout", new Uri(request.Url).IsLoopback ? 600 : 60);
        Command("loadfile", request.Url);

        static string Track(int? id) => id switch { null => "auto", Off => "no", _ => id.Value.ToString(CultureInfo.InvariantCulture) };
    }

    public override void TogglePause() => Command("cycle", "pause");
    public override void Seek(long milliseconds) => Command("seek", Text(milliseconds / 1000.0), "absolute");
    public override void SetVolume(int percent) => Set("volume", percent);
    public override void SelectAudio(int id) => Set("aid", id == Off ? "no" : Text(id));
    public override void SelectSubtitle(int id) => Set("sid", id == Off ? "no" : Text(id));
    public override void AddSubtitle(SubtitleTrack subtitle) => Command("sub-add", subtitle.Url, "cached");
    public override void SetAudioDelay(int milliseconds) => Set("audio-delay", milliseconds / 1000.0);
    public override void SetSubtitleDelay(int milliseconds) => Set("sub-delay", milliseconds / 1000.0);

    public override void SetFit(PictureFit fit, double width, double height)
    {
        Set("keepaspect", fit == PictureFit.Stretch ? "no" : "yes");
        Set("panscan", fit == PictureFit.Fill ? 1 : 0);
    }

    public override bool TrySetStyle(SubtitleStyle style)
    {
        foreach (var (name, value) in style.MpvOptions()) Set(name, value);
        _style = style;
        RedrawCaption();
        return true;
    }

    public override void MakeRoomForControls(bool room)
    {
        Set("sub-pos", room ? 80 : 100);
        _raised = room;
        RedrawCaption();
    }

    private void RedrawCaption()
    {
        _captionChanged = true;
        if (!IsClosed) Mpv.mpv_wakeup(_mpv);
    }

    /// <summary>Runs on the thread that listens, because measuring text waits for mpv.</summary>
    private void DrawCaption()
    {
        _captionChanged = false;
        var style = _style;
        var draws = Caption.Suits(style, _subtitleCodec);
        if (draws != _drawsCaption)
        {
            _drawsCaption = draws;
            Set("sub-visibility", draws ? "no" : "yes");
            if (!draws) MpvOverlay.Hide(_mpv);
        }
        if (!draws || _screenWidth <= 0 || _screenHeight <= 0) return;
        nint address = 0;
        var text = Mpv.mpv_get_property(_mpv, "sub-text/ass", Mpv.FormatString, &address) >= 0 ? Marshal.PtrToStringUTF8(address) : null;
        if (address != 0) Mpv.mpv_free(address);
        var width = (int)Math.Round(Caption.Height * _screenWidth / _screenHeight);
        if (string.IsNullOrWhiteSpace(text) || !MpvOverlay.Show(_mpv, new Caption(style, text, width, _raised), width)) MpvOverlay.Hide(_mpv);
    }

    protected override Task StopAsync()
    {
        _surface.Resized -= Surface_Resized;
        _surface.Show(0);
        _closing = true;
        Mpv.mpv_wakeup(_mpv);
        return _stopped.Task;
    }

    private void Surface_Resized() => Set("d3d11-composition-size", Size);

    /// <summary>Runs on its own thread, which is also the one that ends mpv.</summary>
    private void Listen()
    {
        try
        {
            while (!_closing)
            {
                var e = Mpv.mpv_wait_event(_mpv, -1);
                if (e->Id == Mpv.Shutdown) break;
                Handle(e);
                if (_captionChanged && !_closing) DrawCaption();
            }
        }
        catch (Exception error)
        {
            Log.Write(error);
            RaiseFailed();
            while (!_closing) Thread.Sleep(100); // The UI thread may still send requests.
        }
        while (!_closing) Thread.Sleep(100);
        Mpv.mpv_terminate_destroy(_mpv);
        _stopped.SetResult();
    }

    private void Handle(Mpv.Event* e)
    {
        switch (e->Id)
        {
            case Mpv.FileLoaded:
                _loaded = true;
                RaisePlaying(!_paused);
                break;
            case Mpv.VideoReconfig or Mpv.PlaybackRestart:
                ShowSwapChain();
                if (e->Id == Mpv.PlaybackRestart) (_hasPicture, _waiting) = (true, false);
                break;
            case Mpv.EndFile:
                var (reason, error) = (((int*)e->Data)[0], ((int*)e->Data)[1]);
                if (reason == Mpv.EndOfFile) RaiseEnded();
                else if (reason == Mpv.EndedWithError)
                {
                    Log.Write(new InvalidOperationException($"mpv could not play this: {Describe(error)}"));
                    RaiseFailed();
                }
                break;
            case Mpv.PropertyChange:
                Changed((Mpv.Property*)e->Data);
                break;
            default:
                if (e->Error < 0) Log.Write(new InvalidOperationException($"mpv refused a request: {Describe(e->Error)}"));
                break;
        }
    }

    private void Changed(Mpv.Property* property)
    {
        var name = Marshal.PtrToStringUTF8(property->Name);
        var known = property->Data != 0 && property->Format != 0;
        switch (name)
        {
            case "time-pos" when known: Volatile.Write(ref _time, *(double*)property->Data); break;
            case "duration" when known: Volatile.Write(ref _duration, *(double*)property->Data); break;
            case "dwidth": Volatile.Write(ref _width, known ? *(double*)property->Data : 0); break;
            case "dheight": Volatile.Write(ref _height, known ? *(double*)property->Data : 0); break;
            case "osd-width" when known: (_screenWidth, _captionChanged) = (*(double*)property->Data, true); break;
            case "osd-height" when known:
                (_screenHeight, _captionChanged) = (*(double*)property->Data, true);
                Upscale();
                break;
            case "video-params/h" when known:
                _sourceHeight = *(double*)property->Data;
                Upscale();
                break;
            case "container-fps": Volatile.Write(ref _rate, known ? *(double*)property->Data : 0); break;
            case "chapter-list" when known: _chapters = Chapter.Parse(Marshal.PtrToStringUTF8(*(nint*)property->Data) ?? "[]"); break;
            case "sub-text": _captionChanged = true; break;
            case "current-tracks/sub/codec": (_subtitleCodec, _captionChanged) = (known ? Marshal.PtrToStringUTF8(*(nint*)property->Data) : null, true); break;
            case "video-out-params/gamma":
                var transfer = known ? Marshal.PtrToStringUTF8(*(nint*)property->Data) : null;
                UseHdr(() => _transfer = transfer);
                break;
            case "video-target-params/gamma": _showsHdr = known && Marshal.PtrToStringUTF8(*(nint*)property->Data) == "pq"; break;
            case "demuxer-cache-time": Volatile.Write(ref _bufferedUntil, known ? *(double*)property->Data : 0); break;
            case "paused-for-cache" when known: _waiting = !_hasPicture || *(int*)property->Data != 0; break;
            case "pause" when known:
                _paused = *(int*)property->Data != 0;
                if (_loaded) RaisePlaying(!_paused);
                break;
            case "track-list" when known: _tracks = MpvTrack.Parse(Marshal.PtrToStringUTF8(*(nint*)property->Data) ?? "[]"); break;
        }
    }

    /// <summary>Lets the graphics driver enlarge a video that is smaller than the window. Whole steps, so that resizing the window rarely restarts it.</summary>
    private void Upscale()
    {
        if (_upscaling == Upscaling.Off || _sourceHeight <= 0 || _screenHeight <= 0) return;
        var scale = (int)Math.Clamp(Math.Ceiling(_screenHeight / _sourceHeight - 0.05), 1, 4);
        if (scale == _scale) return;
        _scale = scale;
        Set("vf", scale == 1 ? "" : $"d3d11vpp=scaling-mode={(_upscaling == Upscaling.Nvidia ? "nvidia" : "intel")}:scale={scale}");
    }

    private void UseHdr(Action change)
    {
        lock (_hdrLock)
        {
            var before = HdrScreen.MpvOptions(_screen, _transfer);
            change();
            var options = HdrScreen.MpvOptions(_screen, _transfer);
            if (options.SequenceEqual(before)) return;
            foreach (var (name, value) in options) Set(name, value);
        }
    }

    private void ShowSwapChain()
    {
        long address;
        if (Mpv.mpv_get_property(_mpv, "display-swapchain", Mpv.FormatInt64, &address) < 0 || address == 0) return;
        var swapChain = (nint)address;
        Raise(() => _surface.Show(swapChain));
    }

    private void Set(string name, double value) => Set(name, Text(value));

    private void Set(string name, string value)
    {
        if (IsClosed) return;
        var text = Marshal.StringToCoTaskMemUTF8(value);
        try { Report(Mpv.mpv_set_property_async(_mpv, 0, name, Mpv.FormatString, &text), name); }
        finally { Marshal.FreeCoTaskMem(text); }
    }

    private void Command(params string[] arguments)
    {
        if (!IsClosed) Report(Mpv.mpv_command_async(_mpv, 0, [.. arguments, null]), arguments[0]);
    }

    private static void Report(int result, string what)
    {
        if (result < 0) Log.Write(new InvalidOperationException($"mpv did not accept {what}: {Describe(result)}"));
    }

    private static string? Describe(int error) => Marshal.PtrToStringUTF8(Mpv.mpv_error_string(error));
    private static string Text(double value) => value.ToString("0.###", CultureInfo.InvariantCulture);
    private static long Milliseconds(ref double seconds) => (long)(Volatile.Read(ref seconds) * 1000);
}
