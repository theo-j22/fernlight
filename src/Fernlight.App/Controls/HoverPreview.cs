using System.Runtime.InteropServices.WindowsRuntime;
using Fernlight.App.Playback;
using Fernlight.App.Services;
using Fernlight.Core;
using LibVLCSharp.Shared;
using Microsoft.UI;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Imaging;

namespace Fernlight.App.Controls;

/// <summary>Plays a video of YouTube without sound on its card while the mouse rests there. Only one plays at a time.</summary>
internal sealed class HoverPreview
{
    private const int MaxWidth = 480, MaxHeight = 270;
    /// <summary>Whoever only passes over a card wants no video, and YouTube should not be asked for one.</summary>
    private static readonly TimeSpan Rest = TimeSpan.FromMilliseconds(800);
    private static HoverPreview? _now;

    private readonly CancellationTokenSource _leaving = new();
    private readonly Grid _art;
    private readonly Image _below;
    private SilentPlayer? _player;
    private WriteableBitmap? _picture;
    private Grid? _layer;
    private int _waiting;

    private HoverPreview(Grid art, Image below) => (_art, _below) = (art, below);

    /// <param name="art">What the card shows.</param>
    /// <param name="below">The picture in it, which the video covers.</param>
    public static void Start(Grid art, Image below, YouTubeVideo video)
    {
        Stop();
        if (video.IsLive || !App.Services.Settings.Current.YouTubeHoverPlay || EnergySaver.IsOn) return;
        _now = new HoverPreview(art, below);
        _ = _now.RunAsync(video);
    }

    public static void Stop(Grid art)
    {
        if (ReferenceEquals(_now?._art, art)) Stop();
    }

    private static void Stop()
    {
        var last = _now;
        _now = null;
        last?.Close();
    }

    private async Task RunAsync(YouTubeVideo video)
    {
        try
        {
            await Task.Delay(Rest, _leaving.Token);
            var opened = await Task.Run(() => App.Services.YouTube.OpenPreviewAsync(video.Id, _leaving.Token));
            if (opened is null) return;
            if (_leaving.IsCancellationRequested)
            {
                opened.Dispose();
                return;
            }
            var height = Math.Min(MaxHeight, MaxWidth / opened.Shape);
            var (across, down) = (Even(height * opened.Shape), Even(height));
            _picture = new WriteableBitmap(across, down);
            var start = App.Services.Progress.ResumePosition(video.Target);
            var player = await Task.Run(() => new SilentPlayer(opened, across, down, start, Shown));
            if (_leaving.IsCancellationRequested) _ = Task.Run(player.Dispose);
            else _player = player;
        }
        catch (Exception error) when (error is ServiceException or OperationCanceledException) { } // The card keeps its picture.
        catch (Exception error) when (error is VLCException or DllNotFoundException) { Log.Write(error); }

        static int Even(double size) => Math.Max(2, (int)Math.Round(size / 2) * 2);
    }

    /// <summary>LibVLC has a new picture. One that comes before the last was drawn takes its place.</summary>
    private void Shown()
    {
        if (Interlocked.Exchange(ref _waiting, 1) == 0) _art.DispatcherQueue.TryEnqueue(Draw);
    }

    private void Draw()
    {
        Interlocked.Exchange(ref _waiting, 0);
        // The first picture can be faster than the player's constructor.
        if (_leaving.IsCancellationRequested || _player is null || _picture is null) return;
        using (var pixels = _picture.PixelBuffer.AsStream()) _player.Read(pixels);
        _picture.Invalidate();
        if (_layer is not null) return;
        _layer = new Grid { Background = new SolidColorBrush(Colors.Black), IsHitTestVisible = false, Children = { new Image { Source = _picture, Stretch = Stretch.Uniform } } };
        _art.Children.Insert(_art.Children.IndexOf(_below) + 1, _layer);
    }

    private void Close()
    {
        _leaving.Cancel();
        if (_layer is not null) _art.Children.Remove(_layer);
        if (_player is { } player) _ = Task.Run(player.Dispose);
        _player = null;
    }
}
