using System.Runtime.InteropServices;
using Fernlight.App.Playback;
using Fernlight.App.Services;
using Fernlight.Core;
using LibVLCSharp.Shared;
using Microsoft.UI.Input;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Microsoft.UI.Xaml.Data;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Windows.Foundation;
using Windows.System;
using SubtitleTrack = Fernlight.Core.SubtitleTrack;

namespace Fernlight.App.Controls;

public sealed record PlayerRequest(PlaybackTarget Target, string Url, StreamSource? Source = null, IReadOnlyList<Episode>? Episodes = null)
{
    /// <summary>The source is the one from last time, whose link may have expired.</summary>
    public bool IsReused { get; init; }
    /// <summary>The video is a file on this PC.</summary>
    public bool IsLocal => Url.StartsWith("file:", StringComparison.OrdinalIgnoreCase);
    /// <summary>How many episodes have followed by themselves since the user last did something.</summary>
    public int Unattended { get; init; }
}

public enum PlayerMode { Full, Mini, PictureInPicture }

/// <summary>One line in the audio or subtitle list.</summary>
public sealed class TrackRow(string name, string detail, bool selected, Action choose)
{
    public string Name => name;
    public string Detail => detail;
    public bool Selected => selected;
    public void Choose() => choose();
}

public sealed partial class TimeConverter : IValueConverter
{
    public object Convert(object value, Type targetType, object parameter, string language) => Ui.Time((long)(double)value);
    public object ConvertBack(object value, Type targetType, object parameter, string language) => throw new NotSupportedException();
}

/// <summary>Plays one video in the whole window, in a corner of it, or in a small window on top of others.</summary>
public sealed partial class PlayerView : UserControl
{
    private const long JumpMs = 10_000;
    private static readonly TimeSpan SaveInterval = TimeSpan.FromSeconds(10);
    private const int MaxUnattended = 3;
    private static readonly TimeSpan NextDelay = TimeSpan.FromSeconds(10);
    private static readonly TimeSpan NextSearch = TimeSpan.FromSeconds(20);
    private static readonly TimeSpan HideDelay = TimeSpan.FromSeconds(3);
    private static readonly TimeSpan PauseInfoDelay = TimeSpan.FromSeconds(5);

    private readonly DispatcherTimer _clock = new() { Interval = TimeSpan.FromMilliseconds(250) };
    private readonly DispatcherTimer _click = new() { Interval = TimeSpan.FromMilliseconds(250) };
    private readonly DispatcherTimer _hold = new() { Interval = TimeSpan.FromMilliseconds(400) };
    private readonly CancellationTokenSource _leaving = new();
    private readonly PlayerWindow _window;
    private readonly HdrWatch? _hdr;
    private bool _showsHdr;
    private readonly PlayerRequest _request;
    private readonly Episode? _next;

    private VideoEngine? _engine;
    private TorrentVideo? _torrent;
    private readonly DateTimeOffset _opened = DateTimeOffset.Now;
    private Type? _tracksOf; // Track ids mean something only to the engine that gave them.
    private Task _closing = Task.CompletedTask; // Everything that is being stopped.
    private SubtitleStyle _shownStyle = App.Services.Settings.Current.Subtitles;

    private StreamSource? _source; // With its link, once that is known.
    private bool _resolving;
    private IReadOnlyList<SkipPart> _skips = [];
    private IReadOnlyList<SubtitleTrack> _addonSubtitles = [];
    private SubtitleTrack? _chosenSubtitle;
    private int? _chosenSpu, _chosenAudio;
    private PictureFit _fit;
    private double _speed = 1;
    private double _volumeBeforeMute;

    private DateTimeOffset _lastSave = DateTimeOffset.Now, _lastActivity = DateTimeOffset.Now, _seekedAt;
    private long _position, _duration;
    private long? _pendingSeek;
    private long _skipTo;
    private Point _pointer;
    private bool _syncing, _dragging, _overBar, _over, _left, _started, _playing, _madeRoom, _held, _attended, _choseNext;
    private PlayerMode _mode;

    private ChromecastSearch? _chromecastSearch;
    private readonly List<RendererItem> _chromecasts = [];
    private readonly List<DlnaDevice> _tvs = [];
    private CancellationTokenSource? _tvSearch;
    private RendererItem? _chromecast;
    private CastSession? _tv;
    private bool _askingTv, _tvStarted, _searchingTvs;

    public PlayerView(PlayerWindow window, PlayerRequest request)
    {
        InitializeComponent();
        _window = window;
        _request = request;
        _next = ProgressRules.EpisodeAfter(request.Episodes ?? [], request.Target.VideoId, DateTimeOffset.Now);
        _position = App.Services.Progress.ResumePosition(request.Target);

        if (App.Services.Settings.Current is { Hdr: true, UseMpv: true })
        {
            _hdr = new HdrWatch(window.AppWindow.Id);
            _hdr.Changed += () => _engine?.SetScreen(_hdr.Screen);
        }

        Heading.Text = request.Target.Title;
        Subheading.Text = Ui.Join(request.Target.Title, request.Target.Subtitle);
        SmallHeading.Text = Ui.Join(request.Target.Title, request.Target.Episode?.Label);
        Artwork.Show(CoverArt, request.Target.Item.Background ?? request.Target.Item.Poster, 1280);
        _syncing = true;
        Volume.Value = App.Services.Settings.Current.Volume;
        _syncing = false;
        ShowMuted();

        SubtitleDelay.Changed += () => _engine?.SetSubtitleDelay(SubtitleDelay.Milliseconds);
        AudioDelay.Changed += () => _engine?.SetAudioDelay(AudioDelay.Milliseconds);
        Position.AddHandler(PointerPressedEvent, new PointerEventHandler((_, _) => _dragging = true), true);
        Position.AddHandler(PointerReleasedEvent, new PointerEventHandler((_, _) => DropSlider()), true);
        Position.AddHandler(PointerCaptureLostEvent, new PointerEventHandler((_, _) => DropSlider()), true);
        _click.Tick += (_, _) =>
        {
            _click.Stop();
            TogglePlay();
        };
        _hold.Tick += (_, _) => SpeedUp();
        PauseTitle.Text = request.Target.Title;
        PauseEpisode.Text = request.Target.Subtitle;
        PauseText.Text = request.Target.Episode?.Overview ?? request.Target.Item.Description ?? "";
        PauseEpisode.Visibility = Ui.WhenText(PauseEpisode.Text);
        _clock.Tick += (_, _) => Tick();
        // The engines need to know how large the picture is.
        Video.Resized += () =>
        {
            if (_engine is null && _closing.IsCompleted) Open();
        };
        foreach (var handle in (Grid[])[DragHandle, SmallDragHandle]) handle.SizeChanged += (_, _) => DragAreaMoved?.Invoke();
        _clock.Start();
        _ = LoadSubtitlesAsync();
        if (App.Services.Settings.Current.SkipTimes) _ = LoadSkipsAsync();
    }

    public event Action? DragAreaMoved;
    public event Action<bool>? ControlsShown;

    /// <summary>The part of the header that moves the window.</summary>
    public FrameworkElement DragArea => _mode == PlayerMode.PictureInPicture ? SmallDragHandle : DragHandle;

    /// <summary>Nothing is left to play.</summary>
    public bool IsOver => _over;

    public PlayerMode Mode
    {
        get => _mode;
        set
        {
            _mode = value;
            var full = value == PlayerMode.Full;
            Controls.Visibility = Ui.When(full);
            SmallControls.Visibility = SmallProgress.Visibility = Ui.When(!full);
            Ring.Width = Ring.Height = full ? 72 : 36;
            ShowCasting();
            Wake();
        }
    }

    public void Pause()
    {
        if (_playing) TogglePlay();
    }

    /// <summary>Stops for good. The view cannot be used again.</summary>
    public void Leave()
    {
        if (_left) return;
        _left = true;
        _leaving.Cancel();
        _tvSearch?.Cancel();
        _clock.Stop();
        _click.Stop();
        _hold.Stop();
        if (!_over)
        {
            Save(false);
            if (_started) Report("stop");
        }
        App.Services.Sync.SendSoon();
        DisplayAwake.Set(false);
        App.Services.Settings.Update(s => s with { Volume = (int)(Volume.Value > 0 ? Volume.Value : _volumeBeforeMute) });

        if (_tv is { } tv)
        {
            _tv = null;
            _ = StopTvAsync(tv);
        }
        CloseEngine();
        _hdr?.Dispose();
        if (_torrent is { } torrent) _ = _closing.ContinueWith(_ => torrent.DisposeAsync().AsTask(), TaskScheduler.Default);
        CastMenu.Items.Clear();
        _chromecasts.Clear();
        if (_chromecastSearch is { } search) _ = _closing.ContinueWith(_ => search.Close(), TaskScheduler.Default);
    }

    // Starting

    private async Task LoadSubtitlesAsync()
    {
        try
        {
            var target = _request.Target;
            var found = await App.Services.Addons.GetSubtitlesAsync(target.Item.Type, target.VideoId, _leaving.Token);
            _addonSubtitles = found;
        }
        catch (OperationCanceledException) { }
    }

    private async Task LoadSkipsAsync()
    {
        try { _skips = await App.Services.Skips.GetAsync(_request.Target, _leaving.Token); }
        catch (OperationCanceledException) { }
    }

    /// <summary>Starts a player at the current position, on this PC or on the chosen Chromecast.</summary>
    private void Open()
    {
        if (_left || _over || _tv is not null || _engine is not null || Video.PixelWidth == 0) return;
        if (_request.Source is not null && _source is null)
        {
            if (!_resolving) _ = ResolveAsync(_request.Source);
            return;
        }
        if (_source?.Torrent is { } link && _torrent?.Url is null)
        {
            if (_torrent is null) _ = OpenTorrentAsync(link);
            return;
        }
        _shownStyle = App.Services.Settings.Current.Subtitles;
        if (CreateEngine() is not { } engine)
        {
            Finish("The video player could not start. The log in the app's data folder has the details.", "");
            return;
        }
        if (_tracksOf is not null && _tracksOf != engine.GetType())
        {
            if (_chosenAudio != VideoEngine.Off) _chosenAudio = null;
            if (_chosenSpu != VideoEngine.Off) _chosenSpu = null;
        }
        (_engine, _tracksOf, _started, _madeRoom) = (engine, engine.GetType(), false, false);
        engine.PlayingChanged += ShowPlaying;
        engine.Failed += Failed;
        engine.Ended += Ended;

        engine.SetScreen(_hdr?.Screen);
        var settings = App.Services.Settings.Current;
        engine.Play(new VideoRequest(Url, _position)
        {
            Headers = _source?.RequestHeaders ?? new Dictionary<string, string>(),
            AudioLanguages = settings.AudioLanguage,
            SubtitleLanguages = settings.SubtitleLanguage,
            AudioTrack = _chosenAudio,
            SubtitleTrack = _chosenSpu,
            AddonSubtitle = _chosenSubtitle,
        });
    }

    private string Url => _torrent?.Url ?? _source?.Url ?? _request.Url;

    /// <summary>Asks a debrid service for a link, or adds what a media server wants to see.</summary>
    private async Task ResolveAsync(StreamSource source)
    {
        _resolving = true;
        try
        {
            _source = await App.Services.Resolver.ResolveAsync(source, _request.Target.Episode, _leaving.Token);
            Open();
        }
        catch (OperationCanceledException) { }
        catch (SourceException error)
        {
            if (!_left) Finish(error.Message, "Choose another source");
        }
        finally { _resolving = false; }
    }

    private async Task OpenTorrentAsync(TorrentLink link)
    {
        try
        {
            var torrent = _torrent = new TorrentVideo(AppServices.TorrentFolder);
            // Checking and starting takes a moment that the window should not wait for.
            await Task.Run(() => torrent.OpenAsync(link, _source?.FileName, _request.Target.Episode, _leaving.Token));
            Open();
        }
        catch (OperationCanceledException) { }
        catch (Exception error) when (error is TorrentException or IOException or UnauthorizedAccessException)
        {
            Log.Write(error);
            if (!_left) Finish(error.Message, "Choose another source");
        }
    }

    private VideoEngine? CreateEngine()
    {
        var settings = App.Services.Settings.Current;
        // Only LibVLC can send video to a Chromecast.
        if (settings.UseMpv && _chromecast is null)
        {
            try { return new MpvEngine(Video, settings); }
            catch (Exception error) when (error is DllNotFoundException or EntryPointNotFoundException or BadImageFormatException or InvalidOperationException)
            {
                Log.Write(error);
                Tell("mpv could not start, so this plays with VLC. See Settings, Playback.");
            }
        }
        try { return new VlcEngine(Video, settings.Subtitles, settings.HardwareDecoding, _chromecast); }
        catch (Exception error) when (error is VLCException or DllNotFoundException or COMException)
        {
            Log.Write(error);
            return null;
        }
    }

    private void CloseEngine()
    {
        if (_engine is not { } engine) return;
        _engine = null;
        _closing = Task.WhenAll(_closing, engine.CloseAsync());
    }

    /// <summary>Carries on from the same place with a new player.</summary>
    private async Task ReopenAsync()
    {
        CloseEngine();
        _started = false;
        Cover.Visibility = Visibility.Visible;
        await _closing;
        Open();
    }

    // While playing

    private void Tick()
    {
        var now = DateTimeOffset.Now;
        if (_tv is not null) _ = AskTvAsync();
        else if (_engine is { } engine && !_over)
        {
            if (_pendingSeek is { } seek)
            {
                engine.Seek(_position = seek);
                (_pendingSeek, _seekedAt) = (null, now);
            }
            // The engines report the old position for a moment after a seek.
            else if (now - _seekedAt > TimeSpan.FromSeconds(1))
            {
                if (!_started && engine.HasPicture) Begin();
                if (_started && engine.Time > 0) _position = engine.Time;
            }
            if (engine.Duration > 0) _duration = engine.Duration;
            if (engine.HasPicture && engine.Shape is { } shape) _window.SetShape(shape);
            if (engine.ShowsHdr != _showsHdr)
            {
                _showsHdr = engine.ShowsHdr;
                Subheading.Text = Ui.Join(_request.Target.Title, _request.Target.Subtitle, _showsHdr ? "HDR" : null);
            }
            var style = App.Services.Settings.Current.Subtitles;
            if (_shownStyle != style && engine.TrySetStyle(style)) _shownStyle = style;
        }

        if (!_dragging)
        {
            _syncing = true;
            Position.IsEnabled = _duration > 0;
            Position.Maximum = Math.Max(1, _duration);
            Position.Value = _position;
            _syncing = false;
            Elapsed.Text = Clock(_position);
        }
        var shown = _dragging ? (long)Position.Value : _position;
        Remaining.Text = _duration > 0 ? $"-{Clock(Math.Max(0, _duration - shown))}" : "";
        // The slider's thumb stops 10 pixels before each end.
        var buffered = _duration > 0 && _tv is null && _engine?.BufferedUntil is { } until ? Math.Clamp((double)until / _duration, 0, 1) : 0;
        Buffered.Width = buffered > 0 ? 10 + buffered * Math.Max(0, Position.ActualWidth - 20) : 0;
        var skip = _started && !_over && _mode == PlayerMode.Full && _tv is null && _engine is { } player
            ? SkipPart.At(_skips, _position, _duration) ?? Chapter.Skip(player.Chapters, _position) : null;
        SkipButton.Visibility = Ui.When(skip is not null);
        if (skip is { } part) (SkipButton.Content, _skipTo) = (part.Label, part.To);
        SmallProgress.Value = _duration > 0 ? (double)_position / _duration : 0;
        ShowWaiting();

        if (_playing && _started && now - _lastSave > SaveInterval) Save(false);
        // Time spent in a menu does not count.
        if (_overBar || _dragging || HasOpenFlyout()) _lastActivity = now;
        else if (_playing && _started && now - _lastActivity > HideDelay) Rest();
        else if (!_playing && _started && !_over && _tv is null && _chromecast is null && _mode == PlayerMode.Full && now - _lastActivity > PauseInfoDelay
            && App.Services.Settings.Current.PauseInfo && PauseInfo.Opacity == 0)
        {
            Rest();
            PauseInfo.Opacity = 1;
        }
    }

    /// <summary>The first picture is there.</summary>
    private void Begin()
    {
        _started = true;
        Cover.Visibility = Ui.When(_chromecast is not null);
        _lastActivity = DateTimeOffset.Now;
        if (_engine is not { } engine) return;
        ApplyVolume();
        if (_chosenSpu == VideoEngine.Off) engine.SelectSubtitle(VideoEngine.Off);
        if (SubtitleDelay.Milliseconds != 0) engine.SetSubtitleDelay(SubtitleDelay.Milliseconds);
        if (AudioDelay.Milliseconds != 0) engine.SetAudioDelay(AudioDelay.Milliseconds);
        if (_speed != 1) engine.Speed = _speed;
        FitPicture();
    }

    private static string Clock(long milliseconds) => milliseconds < 600_000 ? $"0{Ui.Time(milliseconds)}" : Ui.Time(milliseconds);

    private void ShowWaiting()
    {
        Ring.IsActive = !_over && (_tv is null ? !_started || (_playing && _engine is { IsWaiting: true }) : !_tvStarted);
        // Finding others can take a while, so say what is happening if it does.
        TorrentStatus.Visibility = Ui.When(Ring.IsActive && _torrent is not null && _mode == PlayerMode.Full && DateTimeOffset.Now - _opened > TimeSpan.FromSeconds(5));
        if (_torrent is { } torrent && TorrentStatus.Visibility == Visibility.Visible)
            TorrentStatus.Text = torrent.Peers == 0 ? "Looking for people who share this torrent" : $"{torrent.Peers} connected, {torrent.BytesPerSecond / 1e6:0.0} MB/s";
        // The ring takes the place of the large play button.
        CenterControls.Visibility = Ui.When(!Ring.IsActive && !_over);
    }

    private void ShowPlaying(bool playing)
    {
        _playing = playing;
        PlayIcon.Glyph = SmallPlayIcon.Glyph = playing ? "\uF8AE" : "\uF5B0";
        // LibVLC forgets the volume until audio has started.
        if (playing && _tv is null) ApplyVolume();
        else if (!playing && _started) Save(false);
        DisplayAwake.Set(playing && _tv is null);
        if (playing) Report("start");
        else if (_started) Report("pause");
        Wake();
    }

    /// <summary>Tells Trakt, if the user has connected it. Short clips such as notices from an add-on do not count.</summary>
    private void Report(string action, bool ended = false)
    {
        if (_duration > 0 && !ProgressRules.ShouldStore(_position, _duration, true)) return;
        App.Services.Trakt.Report(action, _request.Target, ended ? 100 : _duration > 0 ? 100.0 * _position / _duration : 0);
    }

    private void Save(bool ended)
    {
        _lastSave = DateTimeOffset.Now;
        try { App.Services.Progress.Record(_request.Target, _position, _duration, ended, _lastSave); }
        catch (IOException error) { Log.Write(error); }
    }

    private void Failed()
    {
        if (_chromecast is not null)
        {
            Tell("The TV could not play this video, so it is back on this PC.");
            _ = CastToAsync(null);
            return;
        }
        App.Services.Resolver.Forget();
        if (_request.IsReused) App.Services.Sources.Forget(_request.Target);
        Finish(_request.IsReused ? "The source from last time does not work any more." : "This source could not be played.", "Choose another source");
    }

    private void Ended()
    {
        Save(true);
        Report("stop", ended: true);
        if (_next is not null && App.Services.Settings.Current.AutoNext && _tv is null && _chromecast is null)
        {
            var unattended = _attended ? 0 : _request.Unattended;
            if (unattended < MaxUnattended)
            {
                _ = GoOnAsync(_next, unattended + 1);
                return;
            }
            Finish($"Are you still watching? Up next: {Ui.Join(_next.Label, _next.Title)}", "Go on");
            FinishedAction.Tag = _next;
            return;
        }
        if (_mode == PlayerMode.Mini)
        {
            // The user is busy elsewhere in the app. Continue watching has the next step.
            _over = true;
            _window.Close();
            return;
        }
        Finish(_next is null ? "Finished" : $"Up next: {Ui.Join(_next.Label, _next.Title)}", _next is null ? "" : "Choose a source");
        FinishedAction.Tag = _next;
    }

    /// <summary>Counts down to the next episode while looking for a source like this one.</summary>
    private async Task GoOnAsync(Episode next, int unattended)
    {
        var name = Ui.Join(next.Label, next.Title);
        var target = new PlaybackTarget(_request.Target.Item, next.Id, next);
        var small = _mode != PlayerMode.Full;
        (_over, _choseNext) = (true, false);
        ShowPlaying(false);
        ShowWaiting();
        (FinishedAction.Content, FinishedAction.Tag) = ("Choose a source", next);
        FinishedAction.Visibility = Visibility.Visible;
        Finished.Visibility = Ui.When(!small);
        try
        {
            var saved = App.Services.Downloads.Find(target, App.Services.Owner)?.Local();
            var search = saved is not null ? Task.FromResult<StreamSource?>(saved)
                : App.Services.Addons.FindSourceAsync(target, App.Services.Settings.Current.Wish(_request.Source), NextSearch, _leaving.Token);
            for (var left = small ? 0 : (int)NextDelay.TotalSeconds; left > 0; left--)
            {
                FinishedText.Text = $"Up next in {left} s: {name}";
                await Task.Delay(1000, _leaving.Token);
                if (_choseNext)
                {
                    FinishedText.Text = $"Up next: {name}";
                    return;
                }
            }
            FinishedText.Text = $"Looking for a source: {name}";
            var source = await search;
            if (_left || _choseNext) return;
            if (source is null)
            {
                Finish($"No source was found by itself for {name}", "Choose a source");
                FinishedAction.Tag = next;
                return;
            }
            App.Shell.Play(new PlayerRequest(target, source.Url ?? "", source, _request.Episodes) { Unattended = unattended }, stay: true);
        }
        catch (OperationCanceledException) { }
    }

    private void Finish(string message, string action)
    {
        _over = true;
        ShowPlaying(false);
        ShowWaiting();
        (FinishedText.Text, FinishedAction.Content, FinishedAction.Tag) = (message, action, null);
        FinishedAction.Visibility = Ui.WhenText(action);
        Finished.Visibility = Visibility.Visible;
        _window.SetMode(PlayerMode.Full);
    }

    private void Tell(string message) => (Notice.Message, Notice.IsOpen) = (message, true);

    // Commands

    private async void TogglePlay()
    {
        if (_over) return;
        if (_tv is not { } tv)
        {
            _engine?.TogglePause();
            return;
        }
        try { await (_playing ? tv.Device.PauseAsync() : tv.Device.PlayAsync()); }
        catch (CastException error) { Tell(error.Message); }
    }

    private void Skip(long milliseconds) => SeekTo((_pendingSeek ?? _position) + milliseconds);

    private async void SeekTo(long position)
    {
        if (_duration <= 0 || _over) return;
        position = Math.Clamp(position, 0, Math.Max(0, _duration - 1000));
        if (_tv is not { } tv)
        {
            _pendingSeek = position;
            return;
        }
        (_position, _seekedAt) = (position, DateTimeOffset.Now);
        try { await tv.Device.SeekAsync(TimeSpan.FromMilliseconds(position)); }
        catch (CastException error) { Tell(error.Message); }
    }

    private void DropSlider()
    {
        if (!_dragging) return;
        _dragging = false;
        SeekTo((long)Position.Value);
    }

    private void ToggleFullScreen()
    {
        if (_mode == PlayerMode.Full) _window.SetFullScreen(!_window.IsFullScreen);
    }

    private void ToggleMute()
    {
        if (Volume.Value > 0) (_volumeBeforeMute, Volume.Value) = (Volume.Value, 0);
        else Volume.Value = _volumeBeforeMute > 0 ? _volumeBeforeMute : 50;
    }

    private void ShowMuted() => MuteIcon.Glyph = Volume.Value > 0 ? "\uE767" : "\uE74F";

    private void ApplyVolume()
    {
        if (_tv is { } tv) _ = SetTvVolumeAsync(tv);
        else _engine?.SetVolume((int)(Volume.Value * Boost.Value / 100));
    }

    private void FitPicture()
    {
        if (ActualHeight > 0) _engine?.SetFit(_fit, ActualWidth, ActualHeight);
    }

    /// <summary>Without an episode, the user wants another source for this one.</summary>
    private void ChooseSource(Episode? episode)
    {
        _choseNext = true;
        Pause();
        var target = episode is null ? _request.Target : new PlaybackTarget(_request.Target.Item, episode.Id, episode);
        App.Shell.ShowSources(new SourcesRequest(target, _request.Episodes ?? [], Ask: episode is null));
    }

    // Audio, subtitles and picture

    private void Track_ItemClick(object sender, ItemClickEventArgs e) => ((TrackRow)e.ClickedItem).Choose();

    private static void Fill(ListView list, List<TrackRow> rows)
    {
        list.ItemsSource = Items.From(rows);
        list.SelectedItem = rows.Find(r => r.Selected);
    }

    private void Audio_Opening(object? sender, object e)
    {
        List<TrackRow> rows = [];
        foreach (var track in _engine?.AudioTracks ?? []) rows.Add(new(track.Name, "", track.Selected, () => Choose(track.Id)));
        rows.Insert(0, new("Off", "", !rows.Exists(r => r.Selected), () => Choose(VideoEngine.Off)));
        Fill(AudioTracks, rows);

        void Choose(int id)
        {
            _chosenAudio = id;
            _engine?.SelectAudio(id);
        }
    }

    private void Subtitles_Opening(object? sender, object e)
    {
        // An add-on's file becomes one more track once it is loaded. It is listed under its own name below.
        List<TrackRow> rows = [];
        foreach (var track in _engine?.SubtitleTracks ?? [])
            rows.Add(new(track.Name, "In the video", track.Selected && _chosenSubtitle is null, () => ChooseTrack(track.Id)));
        foreach (var group in (_source?.Subtitles ?? []).Concat(_addonSubtitles).DistinctBy(s => s.Url).GroupBy(s => s.Language).OrderBy(g => g.Key))
        {
            rows.AddRange(group.Select((track, index) => new TrackRow(
                track.Name ?? $"{group.Key} {index + 1}", $"{group.Key}, a separate file", ReferenceEquals(track, _chosenSubtitle), () =>
                {
                    (_chosenSubtitle, _chosenSpu) = (track, null);
                    _engine?.AddSubtitle(track);
                })));
        }
        rows.Insert(0, new("Off", "", !rows.Exists(r => r.Selected), () => ChooseTrack(VideoEngine.Off)));
        Fill(SubtitleTracks, rows);
    }

    private void ChooseTrack(int id)
    {
        (_chosenSubtitle, _chosenSpu) = (null, id);
        _engine?.SelectSubtitle(id);
    }

    private void SubtitleTabs_Changed(SelectorBar sender, SelectorBarSelectionChangedEventArgs args)
    {
        // Fires while the view is still being built.
        if (StyleArea is null) return;
        var style = ReferenceEquals(sender.SelectedItem, StyleTab);
        SubtitleTracksArea.Visibility = Ui.When(!style);
        StyleArea.Visibility = Ui.When(style);
    }

    /// <summary>LibVLC needs to start again to show a new style. mpv has already changed it.</summary>
    private async void Subtitles_Closed(object? sender, object e)
    {
        if (_left || _over || _tv is not null || _chromecast is not null || !_started || _shownStyle == App.Services.Settings.Current.Subtitles) return;
        await ReopenAsync();
    }

    /// <summary>Everything that has no button of its own.</summary>
    private void More_Opening(object? sender, object e)
    {
        MoreMenu.Items.Clear();
        if (_next is not null) Add(MoreMenu.Items, $"Next episode: {_next.Label}", "\uE893", () => ChooseSource(_next));
        if (_request.Source is not null) Add(MoreMenu.Items, "Choose another source", "\uE8AB", () => ChooseSource(null));
        var here = _tv is null;
        if (_engine?.Chapters is { Count: > 1 } chapters)
        {
            var list = Group("Chapters", "\uE8FD");
            for (var i = 0; i < chapters.Count; i++)
            {
                var chapter = chapters[i];
                var current = _position >= chapter.StartMs && (i + 1 == chapters.Count || _position < chapters[i + 1].StartMs);
                Choice(list, $"{Clock(chapter.StartMs)}  {chapter.Name}", current, () => SeekTo(chapter.StartMs));
            }
        }
        if (OtherPlayer.CanPlay(Url, _source) && _torrent is null)
            Add(MoreMenu.Items, $"Open in {OtherPlayer.Name}", "\uE8A7", () =>
            {
                Pause();
                if (!OtherPlayer.Play(Url)) Tell($"{OtherPlayer.Name} could not be opened.");
            });

        var speeds = Group("Speed", "\uEC4A");
        foreach (var speed in (double[])[0.5, 0.75, 1, 1.25, 1.5, 2])
        {
            Choice(speeds, $"{speed}×", _speed == speed, () =>
            {
                _speed = speed;
                if (_engine is { } engine) engine.Speed = speed;
            });
        }
        var fits = Group("Picture", "\uE799");
        foreach (var (fit, about) in ((PictureFit, string)[])
            [(PictureFit.Fit, "Show all of it"), (PictureFit.Fill, "Fill the window and crop"), (PictureFit.Stretch, "Stretch to the window")])
        {
            Choice(fits, about, _fit == fit, () =>
            {
                _fit = fit;
                FitPicture();
            });
        }

        MoreMenu.Items.Add(new MenuFlyoutSeparator());
        Add(MoreMenu.Items, "Cast to a TV…", "\uEC15", () => CastMenu.ShowAt(MoreButton));
        if (here && _chromecast is null) Add(MoreMenu.Items, "Mini player in the app", "\uE8A7", () => _window.SetMode(PlayerMode.Mini));
        Add(MoreMenu.Items, _window.IsFullScreen ? "Leave full screen" : "Full screen", _window.IsFullScreen ? "\uE73F" : "\uE740", ToggleFullScreen);

        MenuFlyoutSubItem Group(string text, string glyph)
        {
            var group = new MenuFlyoutSubItem { Text = text, Icon = new FontIcon { Glyph = glyph }, IsEnabled = here };
            MoreMenu.Items.Add(group);
            return group;
        }

        static void Add(IList<MenuFlyoutItemBase> to, string text, string glyph, Action choose)
        {
            var item = new MenuFlyoutItem { Text = text, Icon = new FontIcon { Glyph = glyph } };
            item.Click += (_, _) => choose();
            to.Add(item);
        }

        static void Choice(MenuFlyoutSubItem to, string text, bool chosen, Action choose)
        {
            var item = new RadioMenuFlyoutItem { Text = text, GroupName = to.Text, IsChecked = chosen };
            item.Click += (_, _) => choose();
            to.Items.Add(item);
        }
    }

    // Casting

    /// <summary>Looks for devices only when asked, because Windows may then ask to allow the app on the network.</summary>
    private void Cast_Opening(object? sender, object e)
    {
        if (_chromecastSearch is null)
        {
            try
            {
                _chromecastSearch = new ChromecastSearch(device => DispatcherQueue.TryEnqueue(() =>
                {
                    if (_left) return;
                    _chromecasts.Add(device);
                    FillCastMenu();
                }));
            }
            catch (Exception error) when (error is VLCException or DllNotFoundException) { Log.Write(error); }
        }
        if (!_searchingTvs) _ = SearchTvsAsync();
        FillCastMenu();
    }

    private async Task SearchTvsAsync()
    {
        _searchingTvs = true;
        _tvSearch = new CancellationTokenSource(TimeSpan.FromSeconds(30));
        try
        {
            await DlnaDevice.DiscoverAsync(App.Services.CastHttp, tv => DispatcherQueue.TryEnqueue(() =>
            {
                if (_left || _tvs.Any(t => t.Id == tv.Id)) return;
                _tvs.Add(tv);
                FillCastMenu();
            }), _tvSearch.Token);
        }
        catch (OperationCanceledException) { }
        _searchingTvs = false;
        if (!_left) FillCastMenu();
    }

    private void FillCastMenu()
    {
        CastMenu.Items.Clear();
        Add("This PC", _tv is null && _chromecast is null, () => CastToAsync(null));
        CastMenu.Items.Add(new MenuFlyoutSeparator());
        foreach (var device in _chromecasts) Add($"{device.Name} (Chromecast)", ReferenceEquals(device, _chromecast), () => CastToAsync(device));
        foreach (var tv in _tvs) Add($"{tv.Name} (UPnP)", _tv?.Device.Id == tv.Id, () => CastToTvAsync(tv));
        CastMenu.Items.Add(new MenuFlyoutItem
        {
            Text = (_searchingTvs, _chromecasts.Count + _tvs.Count) switch
            {
                (true, 0) => "Looking for TVs on your network…",
                (true, _) => "Still looking for more…",
                (false, 0) => "No TVs found. Open this menu again to look again",
                _ => "Open this menu again to look for more",
            },
            IsEnabled = false,
        });

        void Add(string text, bool chosen, Func<Task> choose)
        {
            var item = new RadioMenuFlyoutItem { Text = text, GroupName = "cast", IsChecked = chosen };
            item.Click += async (_, _) =>
            {
                if (!chosen && !_over) await choose();
            };
            CastMenu.Items.Add(item);
        }
    }

    /// <summary>Moves playback to a Chromecast, or back to this PC.</summary>
    private async Task CastToAsync(RendererItem? device)
    {
        if (_tv is { } tv)
        {
            _tv = null;
            await StopTvAsync(tv);
        }
        _chromecast = device;
        ShowCasting();
        await ReopenAsync();
    }

    private async Task CastToTvAsync(DlnaDevice device)
    {
        if (_tv is { } old)
        {
            _tv = null;
            await StopTvAsync(old);
        }
        _chromecast = null;
        _started = false;
        Cover.Visibility = Visibility.Visible;
        CloseEngine();
        await _closing;
        if (_left) return;
        try
        {
            var headers = _source?.RequestHeaders ?? new Dictionary<string, string>();
            var session = await CastSession.StartAsync(device, App.Services.StreamHttp, new Uri(Url), headers, _source?.FileName ?? _torrent?.FileName,
                _request.Target.Title, TimeSpan.FromMilliseconds(_position), _leaving.Token);
            if (_left)
            {
                _ = StopTvAsync(session);
                return;
            }
            (_tv, _tvStarted, _seekedAt) = (session, false, DateTimeOffset.Now);
            ShowCasting();
        }
        catch (OperationCanceledException) { }
        catch (CastException error)
        {
            Tell($"{error.Message} The video is back on this PC.");
            await CastToAsync(null);
        }
    }

    private async Task AskTvAsync()
    {
        if (_askingTv || _tv is not { } tv) return;
        _askingTv = true;
        try
        {
            var status = await tv.Device.GetStatusAsync(_leaving.Token);
            if (!ReferenceEquals(tv, _tv)) return;
            if (status.Duration > TimeSpan.Zero) _duration = (long)status.Duration.TotalMilliseconds;
            if (status.IsPlaying) _tvStarted = _started = true;
            if (_tvStarted && !status.IsStopped && status.Position > TimeSpan.Zero && DateTimeOffset.Now - _seekedAt > TimeSpan.FromSeconds(3))
                _position = (long)status.Position.TotalMilliseconds;
            if (status.IsPlaying != _playing) ShowPlaying(status.IsPlaying);
            if (_tvStarted && status.IsStopped)
            {
                // Stopped near the end means finished. Earlier, someone stopped it with the TV's own remote.
                if (ProgressRules.IsComplete(_position, _duration, ended: false))
                {
                    _tv = null;
                    tv.Dispose();
                    ShowCasting();
                    Ended();
                }
                else await CastToAsync(null);
            }
            await Task.Delay(750, _leaving.Token);
        }
        catch (OperationCanceledException) { }
        catch (CastException)
        {
            // One lost answer is normal. The next tick asks again.
        }
        finally { _askingTv = false; }
    }

    private async Task SetTvVolumeAsync(CastSession tv)
    {
        try { await tv.Device.SetVolumeAsync((int)Volume.Value); }
        catch (CastException error) { Tell(error.Message); }
    }

    private static async Task StopTvAsync(CastSession tv)
    {
        try { await tv.Device.StopAsync(); }
        catch (CastException) { /* It is already off. */ }
        tv.Dispose();
    }

    private void ShowCasting()
    {
        var name = _tv?.Device.Name ?? _chromecast?.Name;
        CastingArea.Visibility = Ui.When(name is not null && _mode == PlayerMode.Full);
        CastingText.Text = $"Playing on {name}";
        SubtitleButton.IsEnabled = AudioButton.IsEnabled = _tv is null;
        // Nothing to watch in a small window while the picture is elsewhere.
        SmallWindowButton.IsEnabled = name is null;
    }

    // Showing and hiding the controls

    private bool HasOpenFlyout() => XamlRoot is not null && VisualTreeHelper.GetOpenPopupsForXamlRoot(XamlRoot).Any(p => p.Child is not ToolTip);

    private void Wake()
    {
        _lastActivity = DateTimeOffset.Now;
        if (Controls.Opacity == 0) ControlsShown?.Invoke(true);
        Controls.Opacity = 1;
        PauseInfo.Opacity = 0;
        Controls.IsHitTestVisible = true;
        ProtectedCursor = null;
        MakeRoom(_mode == PlayerMode.Full);
    }

    private void Rest()
    {
        if (_mode != PlayerMode.Full || Controls.Opacity == 0) return;
        Controls.Opacity = 0;
        ControlsShown?.Invoke(false);
        Controls.IsHitTestVisible = false;
        // WinUI has no empty pointer, but shows nothing for one that has been disposed.
        var hidden = InputSystemCursor.Create(InputSystemCursorShape.Arrow);
        hidden.Dispose();
        ProtectedCursor = hidden;
        MakeRoom(false);
    }

    private void MakeRoom(bool room)
    {
        if (room == _madeRoom || _engine is not { } engine) return;
        _madeRoom = room;
        engine.MakeRoomForControls(room);
    }

    private void Surface_PointerMoved(object sender, PointerRoutedEventArgs e)
    {
        // WinUI also reports a move when something changes under a pointer that is standing still.
        var at = e.GetCurrentPoint(this).Position;
        if (Math.Abs(at.X - _pointer.X) + Math.Abs(at.Y - _pointer.Y) < 2) return;
        // The first one only says where the pointer was when the window opened.
        _attended |= _pointer != default;
        _pointer = at;
        Wake();
    }

    private void Surface_PointerEntered(object sender, PointerRoutedEventArgs e) => SmallControls.Opacity = 1;
    private void Surface_PointerExited(object sender, PointerRoutedEventArgs e) => SmallControls.Opacity = 0;
    private void Bar_PointerEntered(object sender, PointerRoutedEventArgs e) => _overBar = true;
    private void Bar_PointerExited(object sender, PointerRoutedEventArgs e) => _overBar = false;

    private void View_SizeChanged(object sender, SizeChangedEventArgs e)
    {
        if (_started) FitPicture();
    }

    private void View_KeyDown(object sender, KeyRoutedEventArgs e)
    {
        _attended = true;
        Wake();
        // Leave the keys alone while a menu or panel is open, or a control that uses them has focus.
        if (HasOpenFlyout()) return;
        var focused = FocusManager.GetFocusedElement(XamlRoot);
        switch (e.Key)
        {
            // A button that was clicked keeps the focus. Only the Tab key says that Space is meant for it.
            case VirtualKey.Space when focused is not ButtonBase { FocusState: FocusState.Keyboard }: TogglePlay(); break;
            case VirtualKey.Left when !ReferenceEquals(focused, Volume): Skip(-JumpMs); break;
            case VirtualKey.Right when !ReferenceEquals(focused, Volume): Skip(JumpMs); break;
            case VirtualKey.Up: Volume.Value += 5; break;
            case VirtualKey.Down: Volume.Value -= 5; break;
            case VirtualKey.M: ToggleMute(); break;
            case VirtualKey.P when _mode == PlayerMode.Full && SmallWindowButton.IsEnabled: _window.SetMode(PlayerMode.PictureInPicture); break;
            case VirtualKey.F or VirtualKey.F11: ToggleFullScreen(); break;
            case VirtualKey.Escape when _window.IsFullScreen: ToggleFullScreen(); break;
            case VirtualKey.Escape when _mode == PlayerMode.PictureInPicture: _window.SetMode(PlayerMode.Full); break;
            default: return;
        }
        e.Handled = true;
    }

    private void Position_ValueChanged(object sender, RangeBaseValueChangedEventArgs e)
    {
        if (_syncing) return;
        if (_dragging) Elapsed.Text = Clock((long)e.NewValue);
        else SeekTo((long)e.NewValue);
    }

    private void Volume_ValueChanged(object sender, RangeBaseValueChangedEventArgs e)
    {
        // Fires while the view is still being built.
        if (_syncing || Boost is null || Volume is null || MuteIcon is null) return;
        ShowMuted();
        ApplyVolume();
    }

    private void Picture_PointerPressed(object sender, PointerRoutedEventArgs e)
    {
        _held = false;
        if (_mode != PlayerMode.Full || !_playing || !_started || _tv is not null || _chromecast is not null || App.Services.Settings.Current.HoldSpeed <= 0
            || !e.GetCurrentPoint(this).Properties.IsLeftButtonPressed) return;
        Picture.CapturePointer(e.Pointer);
        _hold.Start();
    }

    private void SpeedUp()
    {
        _hold.Stop();
        if (_engine is not { } engine || !_playing) return;
        _held = true;
        engine.Speed = App.Services.Settings.Current.HoldSpeed;
        HoldText.Text = $"{engine.Speed}×";
        HoldBadge.Visibility = Visibility.Visible;
    }

    private void Picture_PointerLost(object sender, PointerRoutedEventArgs e)
    {
        _hold.Stop();
        if (HoldBadge.Visibility == Visibility.Collapsed) return;
        HoldBadge.Visibility = Visibility.Collapsed;
        if (_engine is { } engine) engine.Speed = _speed;
    }

    /// <summary>Waits to see whether a second click follows, which means full screen instead.</summary>
    private void Picture_Tapped(object sender, TappedRoutedEventArgs e)
    {
        // Letting go after speeding up is not a click.
        if (_mode == PlayerMode.Full && !_over && !_held) _click.Start();
    }

    private void Picture_DoubleTapped(object sender, DoubleTappedRoutedEventArgs e)
    {
        _click.Stop();
        ToggleFullScreen();
    }

    private void Skip_Click(object sender, RoutedEventArgs e) => SeekTo(_skipTo);
    private void FinishedAction_Click(object sender, RoutedEventArgs e) => ChooseSource(FinishedAction.Tag as Episode);
    private void Small_Tapped(object sender, TappedRoutedEventArgs e) => _window.SetMode(PlayerMode.Full);
    private void Expand_Click(object sender, RoutedEventArgs e) => _window.SetMode(PlayerMode.Full);
    private void Close_Click(object sender, RoutedEventArgs e) => _window.Close();
    private void SmallWindow_Click(object sender, RoutedEventArgs e) => _window.SetMode(PlayerMode.PictureInPicture);
    private async void StopCasting_Click(object sender, RoutedEventArgs e) => await CastToAsync(null);
    private void PlayPause_Click(object sender, RoutedEventArgs e) => TogglePlay();
    private void Rewind_Click(object sender, RoutedEventArgs e) => Skip(-JumpMs);
    private void Forward_Click(object sender, RoutedEventArgs e) => Skip(JumpMs);
    private void Mute_Click(object sender, RoutedEventArgs e) => ToggleMute();
}
