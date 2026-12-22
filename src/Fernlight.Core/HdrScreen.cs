using System.Globalization;

namespace Fernlight.Core;

/// <summary>A screen that has HDR turned on in Windows.</summary>
/// <param name="Peak">The brightest it gets, in nits. Zero if unknown.</param>
/// <param name="White">How bright it shows ordinary white, in nits. Zero if unknown.</param>
public sealed record HdrScreen(double Peak, double White)
{
    /// <summary>What mpv needs to know to show a video on this screen, or on one without HDR for null.</summary>
    /// <param name="transfer">mpv's name for how the video stores brightness.</param>
    /// <remarks>
    /// Videos without HDR keep mpv's defaults, because a peak would make them too dark. Windows already shows them at
    /// the right brightness.
    /// </remarks>
    public static IReadOnlyList<(string Name, string Value)> MpvOptions(HdrScreen? screen, string? transfer)
    {
        if (screen is null || transfer is not ("pq" or "hlg"))
            return [("target-colorspace-hint", "auto"), ("target-peak", "auto"), ("hdr-reference-white", "auto")];
        // A peak that is not above white cannot be right.
        return [("target-peak", screen.Peak > screen.White ? Nits(screen.Peak) : "auto"), ("hdr-reference-white", Nits(screen.White)), ("target-colorspace-hint", "yes")];
    }

    private static string Nits(double value) =>
        value > 0 ? Math.Round(Math.Clamp(value, 10, 10_000)).ToString(CultureInfo.InvariantCulture) : "auto";
}
