using System.Globalization;
using System.Runtime.InteropServices;
using Fernlight.Core;
using LibVLCSharp.Shared;

namespace Fernlight.App.Playback;

/// <summary>One channel of sound at <see cref="SubtitleSync.SampleRate"/>.</summary>
internal sealed record SoundSample(short[] Samples, long StartMs)
{
    /// <summary>Reads some minutes of a video's sound, faster than it plays.</summary>
    /// <returns>Null if it has no sound, or if the connection is too slow for the time limit.</returns>
    public static async Task<SoundSample?> ReadAsync(string url, IReadOnlyDictionary<string, string> headers, long startMs, TimeSpan length, string folder, TimeSpan limit, CancellationToken ct)
    {
        Directory.CreateDirectory(folder);
        var file = Path.Combine(folder, $"sound-{Guid.NewGuid():N}.raw");
        var done = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        using var vlc = new LibVLC("--no-stats");
        using var player = new MediaPlayer(vlc);
        player.EndReached += (_, _) => done.TrySetResult();
        player.EncounteredError += (_, _) => done.TrySetResult();
        // LibVLC reads the path inside quotes, where a backslash and a quote need another backslash.
        var target = file.Replace("\\", "\\\\").Replace("'", "\\'");
        var stop = startMs + (long)length.TotalMilliseconds;
        // The picture has to be read as well and thrown away, because LibVLC only jumps well with it.
        var sound = $"transcode{{acodec=s16l,channels=1,samplerate={SubtitleSync.SampleRate}}}:std{{access=file,mux=dummy,dst=\"{target}\"}}";
        using (var media = new Media(vlc, new Uri(url), VlcOptions.Of(headers, ":sout-video", ":network-caching=1000",
            $":start-time={Text(startMs)}", $":stop-time={Text(stop)}", $":sout=#duplicate{{dst='{sound}',select=audio}}")))
        {
            player.Play(media);
        }
        try
        {
            try { await done.Task.WaitAsync(limit, ct).ConfigureAwait(false); }
            catch (TimeoutException) { return null; }
            // Closes the file.
            await Task.Run(player.Stop, CancellationToken.None).ConfigureAwait(false);
            if (!File.Exists(file)) return null;
            var bytes = await File.ReadAllBytesAsync(file, ct).ConfigureAwait(false);
            var samples = MemoryMarshal.Cast<byte, short>(bytes.AsSpan(0, bytes.Length & ~1)).ToArray();
            // It begins at a full picture before the start, but ends exactly, so the start follows from the length.
            return samples.Length == 0 ? null : new SoundSample(samples, stop - samples.Length * 1000L / SubtitleSync.SampleRate);
        }
        finally
        {
            await Task.Run(player.Stop, CancellationToken.None).ConfigureAwait(false);
            File.Delete(file);
        }

        static string Text(long milliseconds) => (milliseconds / 1000.0).ToString("0.###", CultureInfo.InvariantCulture);
    }
}
