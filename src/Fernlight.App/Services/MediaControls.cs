using Fernlight.Core;
using Microsoft.UI.Dispatching;
using Windows.Media;
using Windows.Storage.Streams;

namespace Fernlight.App.Services;

/// <summary>The media keys, and the video in Windows' own controls on the volume panel and the lock screen.</summary>
internal sealed class MediaControls
{
    private static readonly TimeSpan TimeStep = TimeSpan.FromSeconds(5);
    private readonly SystemMediaTransportControls? _controls;
    private DateTimeOffset _timeShownAt;
    private long _timeShown;

    /// <param name="pressed">Called on the UI thread.</param>
    /// <param name="seek">Called on the UI thread with a position in milliseconds.</param>
    public MediaControls(nint window, DispatcherQueue ui, PlaybackTarget target, bool hasNext, Action<SystemMediaTransportControlsButton> pressed, Action<long> seek)
    {
        try
        {
            _controls = SystemMediaTransportControlsInterop.GetForWindow(window);
            _controls.IsPlayEnabled = _controls.IsPauseEnabled = _controls.IsStopEnabled = true;
            _controls.IsRewindEnabled = _controls.IsFastForwardEnabled = true;
            _controls.IsNextEnabled = hasNext;
            // Both arrive on a thread of Windows.
            _controls.ButtonPressed += (_, e) =>
            {
                var button = e.Button;
                ui.TryEnqueue(() => pressed(button));
            };
            _controls.PlaybackPositionChangeRequested += (_, e) =>
            {
                var to = (long)e.RequestedPlaybackPosition.TotalMilliseconds;
                ui.TryEnqueue(() => seek(to));
            };
            var display = _controls.DisplayUpdater;
            display.Type = MediaPlaybackType.Video;
            display.VideoProperties.Title = target.Title;
            display.VideoProperties.Subtitle = target.Subtitle;
            if (Uri.TryCreate(target.Item.Type == YouTube.ItemType ? YouTube.Certain(target.VideoId) : target.Item.Poster ?? target.Item.Background, UriKind.Absolute, out var picture) && picture.Scheme is "https" or "http")
                display.Thumbnail = RandomAccessStreamReference.CreateFromUri(picture);
            display.Update();
        }
        catch (Exception error) { Log.Write(error); } // The player works without them.
    }

    public void ShowPlaying(bool playing)
    {
        if (_controls is null) return;
        _controls.PlaybackStatus = playing ? MediaPlaybackStatus.Playing : MediaPlaybackStatus.Paused;
        _timeShownAt = default;
    }

    /// <summary>Windows counts on by itself, so it only needs to hear now and then.</summary>
    public void ShowTime(long position, long duration)
    {
        var now = DateTimeOffset.Now;
        if (_controls is null || duration <= 0 || (now - _timeShownAt < TimeStep && Math.Abs(position - _timeShown) < 2 * TimeStep.TotalMilliseconds)) return;
        (_timeShownAt, _timeShown) = (now, position);
        _controls.UpdateTimelineProperties(new SystemMediaTransportControlsTimelineProperties
        {
            StartTime = TimeSpan.Zero, MinSeekTime = TimeSpan.Zero, MaxSeekTime = TimeSpan.FromMilliseconds(duration), EndTime = TimeSpan.FromMilliseconds(duration),
            Position = TimeSpan.FromMilliseconds(Math.Min(position, duration)),
        });
    }

    public void Close()
    {
        if (_controls is null) return;
        _controls.PlaybackStatus = MediaPlaybackStatus.Closed;
        _controls.IsEnabled = false;
    }
}
