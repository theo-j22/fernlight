using System.Runtime.CompilerServices;
using System.Runtime.InteropServices.WindowsRuntime;
using Fernlight.Core;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media.Imaging;
using Windows.Graphics.Imaging;

namespace Fernlight.App.Services;

/// <summary>
/// Puts pictures from the web into Image elements. Recent ones stay decoded, so they appear at once. They are kept as
/// plain pixels because a BitmapImage drops its pixels while its page is away and blinks when the page comes back.
/// </summary>
public static class Artwork
{
    /// <summary>Cards and the details page decode posters at one size, so that they can share the picture.</summary>
    public const int PosterWidth = 220;
    public const int LandscapeWidth = 300;
    private const int ThumbnailWidth = 288;
    private const int HiddenWidth = 8;
    private const int MaxDecoded = 250;

    private static readonly Dictionary<(string, int), LinkedListNode<((string, int) Key, WriteableBitmap Picture)>> Decoded = [];
    private static readonly LinkedList<((string, int) Key, WriteableBitmap Picture)> Recent = [];
    private static readonly ConditionalWeakTable<Image, CancellationTokenSource> Loading = [];

    /// <param name="Hidden">Blurred beyond recognition, because it may give something away.</param>
    public sealed record Still(string Url, bool Hidden);

    /// <summary>A <see cref="Still"/> of an episode, for use in templates.</summary>
    public static readonly DependencyProperty ThumbnailProperty = DependencyProperty.RegisterAttached(
        "Thumbnail", typeof(object), typeof(Artwork), new PropertyMetadata(null, (d, e) =>
        {
            // Stretching a few pixels over the whole card blurs them.
            var still = e.NewValue as Still;
            Show((Image)d, still?.Url, still?.Hidden == true ? HiddenWidth : ThumbnailWidth);
        }));

    public static object? GetThumbnail(Image image) => image.GetValue(ThumbnailProperty);

    public static void SetThumbnail(Image image, object? value) => image.SetValue(ThumbnailProperty, value);

    public static int WidthFor(ArtworkShape shape) => shape == ArtworkShape.Landscape ? LandscapeWidth : PosterWidth;

    /// <param name="keepCurrent">Leaves the present picture up until the new one is ready.</param>
    /// <param name="fade">Lets the picture run out towards the left and the bottom, so that text can sit there.</param>
    /// <param name="clear">With fade, keeps as much of the picture as the text allows.</param>
    public static async void Show(Image image, string? url, int width, bool keepCurrent = false, bool fade = false, bool clear = false)
    {
        if (Loading.TryGetValue(image, out var previous))
        {
            previous.Cancel();
            Loading.Remove(image);
        }

        if (url is null)
        {
            if (!keepCurrent) image.Source = null;
            return;
        }
        if (!fade && Find((url, width)) is { } ready)
        {
            image.Source = ready;
            return;
        }
        if (!keepCurrent) image.Source = null;

        var loading = new CancellationTokenSource();
        Loading.Add(image, loading);
        try
        {
            if (await App.Services.Images.GetAsync(url, loading.Token) is not { } bytes || loading.IsCancellationRequested) return;
            var pixelWidth = width * App.Shell.PixelScale;
            var (pixels, across, down) = await Task.Run(() => DecodeAsync(bytes, pixelWidth, fade, clear), loading.Token);
            var picture = new WriteableBitmap(across, down);
            using (var target = picture.PixelBuffer.AsStream()) target.Write(pixels);
            picture.Invalidate();
            // Cards can be set half as large again.
            if (!fade && width <= LandscapeWidth * 3 / 2) Keep((url, width), picture);
            if (!loading.IsCancellationRequested) image.Source = picture;
        }
        catch (OperationCanceledException) { }
        catch (Exception error)
        {
            // Not a picture Windows can decode. The placeholder stays.
            Log.Write(error);
        }
    }

    private static async Task<(byte[] Pixels, int Width, int Height)> DecodeAsync(byte[] bytes, double width, bool fade, bool clear)
    {
        using var stream = new MemoryStream(bytes).AsRandomAccessStream();
        var decoder = await BitmapDecoder.CreateAsync(stream);
        var scale = Math.Min(1, width / decoder.OrientedPixelWidth);
        var size = new BitmapTransform
        {
            ScaledWidth = (uint)Math.Max(1, Math.Round(decoder.PixelWidth * scale)),
            ScaledHeight = (uint)Math.Max(1, Math.Round(decoder.PixelHeight * scale)),
            InterpolationMode = BitmapInterpolationMode.Fant,
        };
        var data = await decoder.GetPixelDataAsync(BitmapPixelFormat.Bgra8, BitmapAlphaMode.Premultiplied, size,
            ExifOrientationMode.RespectExifOrientation, ColorManagementMode.ColorManageToSRgb);
        var turned = decoder.OrientedPixelWidth != decoder.PixelWidth;
        var (across, down) = turned ? ((int)size.ScaledHeight, (int)size.ScaledWidth) : ((int)size.ScaledWidth, (int)size.ScaledHeight);
        var pixels = data.DetachPixelData();
        if (clear) FadeEdges(pixels, across, down);
        else if (fade) Fade(pixels, across, down);
        return (pixels, across, down);
    }

    private static void Fade(byte[] pixels, int across, int down)
    {
        var columns = new double[across];
        for (var x = 0; x < across; x++) columns[x] = Smooth(((double)x / across - 0.4) / 0.6);
        for (var y = 0; y < down; y++)
        {
            var row = 1 - Smooth(((double)y / down - 0.45) / 0.53);
            for (var x = 0; x < across; x++)
            {
                var (at, strength) = ((y * across + x) * 4, row * columns[x]);
                for (var channel = 0; channel < 4; channel++) pixels[at + channel] = (byte)(pixels[at + channel] * strength);
            }
        }
    }

    /// <summary>Only the left and bottom edges run out. The lower left, where the text is, is dimmed.</summary>
    private static void FadeEdges(byte[] pixels, int across, int down)
    {
        var (edge, side) = (new double[across], new double[across]);
        for (var x = 0; x < across; x++) (edge[x], side[x]) = (Smooth(x / (across * 0.25)), 1 - Smooth(((double)x / across - 0.35) / 0.35));
        for (var y = 0; y < down; y++)
        {
            var at = (double)y / down;
            var (row, low) = (1 - Smooth((at - 0.72) / 0.27), 0.88 * Smooth((at - 0.04) / 0.28));
            for (var x = 0; x < across; x++)
            {
                var (start, strength) = ((y * across + x) * 4, row * edge[x] * (1 - low * side[x]));
                for (var channel = 0; channel < 4; channel++) pixels[start + channel] = (byte)(pixels[start + channel] * strength);
            }
        }
    }

    private static double Smooth(double value)
    {
        value = Math.Clamp(value, 0, 1);
        return value * value * (3 - 2 * value);
    }

    private static WriteableBitmap? Find((string, int) key)
    {
        if (!Decoded.TryGetValue(key, out var node)) return null;
        Recent.Remove(node);
        Recent.AddFirst(node);
        return node.Value.Picture;
    }

    private static void Keep((string, int) key, WriteableBitmap picture)
    {
        if (Decoded.ContainsKey(key)) return;
        Decoded[key] = Recent.AddFirst((key, picture));
        if (Recent.Count <= MaxDecoded) return;
        Decoded.Remove(Recent.Last!.Value.Key);
        Recent.RemoveLast();
    }
}
