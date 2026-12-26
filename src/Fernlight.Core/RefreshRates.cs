namespace Fernlight.Core;

/// <summary>Finds the refresh rate at which every picture of a video stays on the screen equally long.</summary>
public static class RefreshRates
{
    private const double Exact = 0.0004, Close = 0.002;

    /// <summary>Null if the present rate suits the video, or no other does.</summary>
    /// <param name="rates">In Hz, as Windows names them.</param>
    public static int? Choose(double framesPerSecond, int current, IEnumerable<int> rates)
    {
        if (framesPerSecond is < 10 or > 130 || Error(current, framesPerSecond) < Close) return null;
        return rates.Distinct().Where(r => Error(r, framesPerSecond) < Close)
            .OrderBy(r => Error(r, framesPerSecond) < Exact ? 0 : 1).ThenByDescending(r => r).Cast<int?>().FirstOrDefault();
    }

    /// <summary>How far a rate is from a multiple of the video's.</summary>
    private static double Error(int rate, double framesPerSecond)
    {
        // Windows rounds 59.94 down to 59, and likewise for its relatives.
        var hertz = rate is 23 or 29 or 47 or 59 or 71 or 119 or 143 or 239 ? (rate + 1) * 1000 / 1001.0 : rate;
        var times = Math.Round(hertz / framesPerSecond);
        return times < 1 ? 1 : Math.Abs(hertz / (times * framesPerSecond) - 1);
    }
}
