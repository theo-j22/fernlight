using System.Globalization;
using System.IO.Compression;
using System.Text;
using System.Text.RegularExpressions;

namespace Fernlight.Core;

/// <summary>When one subtitle is on the screen.</summary>
public readonly partial record struct Cue(long FromMs, long ToMs)
{
    private const int MaxBytes = 8 * 1024 * 1024;

    /// <summary>Reads the times of an SRT, WebVTT or ASS file. The words do not matter here, nor does their encoding.</summary>
    public static IReadOnlyList<Cue> Read(byte[] file)
    {
        if (file is [0x1F, 0x8B, ..])
        {
            using var packed = new GZipStream(new MemoryStream(file), CompressionMode.Decompress);
            using var plain = new MemoryStream();
            var part = new byte[81920];
            for (int read; (read = packed.Read(part)) > 0 && plain.Length < MaxBytes;) plain.Write(part, 0, read);
            file = plain.ToArray();
        }
        var text = file is [0xFF, 0xFE, ..] ? Encoding.Unicode.GetString(file) : file is [0xFE, 0xFF, ..] ? Encoding.BigEndianUnicode.GetString(file) : Encoding.Latin1.GetString(file);
        List<Cue> cues = [];
        foreach (Match match in Times().Matches(text))
        {
            var (from, to) = (Milliseconds(match.Groups[1].Value), Milliseconds(match.Groups[2].Value));
            if (to > from && to - from < 30_000) cues.Add(new Cue(from, to));
        }
        return [.. cues.OrderBy(c => c.FromMs)];
    }

    private static long Milliseconds(string time)
    {
        var parts = time.Replace(',', '.').Split(':');
        var seconds = double.Parse(parts[^1], CultureInfo.InvariantCulture);
        for (int i = parts.Length - 2, unit = 60; i >= 0; i--, unit *= 60) seconds += int.Parse(parts[i], CultureInfo.InvariantCulture) * unit;
        return (long)Math.Round(seconds * 1000);
    }

    [GeneratedRegex(@"((?:\d{1,3}:)?\d{1,2}:\d{2}[.,]\d{1,3})\s*(?:-->|,)\s*((?:\d{1,3}:)?\d{1,2}:\d{2}[.,]\d{1,3})", RegexOptions.CultureInvariant)]
    private static partial Regex Times();
}

/// <summary>Finds out by how much subtitles are early or late, by comparing them with where people speak.</summary>
public static class SubtitleSync
{
    public const int SampleRate = 8000;
    private const int FrameMs = 50, FrameSamples = SampleRate * FrameMs / 1000;
    private const int MaxShiftMs = 60_000;
    private const double LeastMatch = 0.12, LeastLead = 1.25;

    /// <summary>The delay that suits best, in milliseconds. Null if there is no clear answer.</summary>
    /// <param name="samples">Sound with one channel at <see cref="SampleRate"/>.</param>
    /// <param name="startMs">Where in the video the sound begins.</param>
    public static int? FindDelay(ReadOnlySpan<short> samples, long startMs, IReadOnlyList<Cue> cues)
    {
        var loud = Loudness(samples);
        // Less than a minute says too little.
        if (loud.Length < 60_000 / FrameMs) return null;

        const int most = MaxShiftMs / FrameMs;
        var shown = new bool[loud.Length + 2 * most];
        foreach (var cue in cues)
        {
            var from = (int)Math.Max(0, (cue.FromMs - startMs) / FrameMs + most);
            var to = (int)Math.Min(shown.Length, (cue.ToMs - startMs) / FrameMs + most);
            for (var i = from; i < to; i++) shown[i] = true;
        }

        var scores = new double[2 * most + 1];
        for (var shift = -most; shift <= most; shift++) scores[shift + most] = Match(loud, shown.AsSpan(most - shift, loud.Length));
        var best = Array.IndexOf(scores, scores.Max());
        // A second place just as good, somewhere else, means that both are chance.
        var second = scores.Where((_, i) => Math.Abs(i - best) > 2_000 / FrameMs).Max();
        return scores[best] < LeastMatch || scores[best] < second * LeastLead ? null : (best - most) * FrameMs;
    }

    /// <summary>How loud voices are over time, compared with the seconds around, so that a quiet scene counts as much as a loud one.</summary>
    private static double[] Loudness(ReadOnlySpan<short> samples)
    {
        var frames = new double[samples.Length / FrameSamples];
        double low = 0, voice = 0;
        for (var frame = 0; frame < frames.Length; frame++)
        {
            double sum = 0;
            foreach (var sample in samples.Slice(frame * FrameSamples, FrameSamples))
            {
                // Takes away what is below 250 Hz and softens what is above 2.5 kHz.
                low += 0.18 * (sample - low);
                voice += 0.85 * (sample - low - voice);
                sum += voice * voice;
            }
            frames[frame] = Math.Log10(sum / FrameSamples + 10);
        }

        var totals = new double[frames.Length + 1];
        for (var i = 0; i < frames.Length; i++) totals[i + 1] = totals[i] + frames[i];
        const int around = 10_000 / FrameMs;
        var result = new double[frames.Length];
        for (var i = 0; i < frames.Length; i++)
        {
            var (from, to) = (Math.Max(0, i - around), Math.Min(frames.Length, i + around + 1));
            result[i] = Math.Clamp(frames[i] - (totals[to] - totals[from]) / (to - from), -1, 1);
        }
        return result;
    }

    /// <summary>The correlation of the two.</summary>
    private static double Match(double[] loud, ReadOnlySpan<bool> shown)
    {
        double sum = 0, squares = 0, both = 0;
        var count = 0;
        for (var i = 0; i < loud.Length; i++)
        {
            sum += loud[i];
            squares += loud[i] * loud[i];
            if (!shown[i]) continue;
            both += loud[i];
            count++;
        }
        var part = (double)count / loud.Length;
        // Almost always or almost never a subtitle: nothing to compare.
        if (part is < 0.05 or > 0.95) return 0;
        var (mean, spread) = (sum / loud.Length, Math.Sqrt(squares / loud.Length - Math.Pow(sum / loud.Length, 2)));
        return spread < 1e-6 ? 0 : (both / loud.Length - mean * part) / (spread * Math.Sqrt(part * (1 - part)));
    }
}
