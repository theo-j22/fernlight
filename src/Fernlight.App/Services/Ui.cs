using Fernlight.Core;
using Microsoft.UI.Xaml;

namespace Fernlight.App.Services;

/// <summary>Conversions used from x:Bind.</summary>
public static class Ui
{
    public static Visibility When(bool value) => value ? Visibility.Visible : Visibility.Collapsed;

    public static Visibility WhenText(string? value) => When(!string.IsNullOrEmpty(value));

    public static Style Style(string name) => (Style)Application.Current.Resources[name];

    public static string Join(params IEnumerable<string?> parts) => string.Join("  ·  ", parts.Where(p => !string.IsNullOrEmpty(p)));

    public static string Time(long milliseconds)
    {
        var time = TimeSpan.FromMilliseconds(Math.Max(0, milliseconds));
        return time.TotalHours >= 1 ? $"{(int)time.TotalHours}:{time:mm\\:ss}" : $"{time:m\\:ss}";
    }

    public static string Size(long bytes) =>
        bytes >= 1L << 30 ? $"{bytes / (double)(1L << 30):0.0} GB" : $"{bytes / (double)(1L << 20):0} MB";

    public static string Subtitle(ProgressEntry entry) => entry.Number is null
        ? Left(entry)
        : IsNext(entry) ? $"Next: S{entry.Season ?? 1} E{entry.Number}"
        : Join($"S{entry.Season ?? 1} E{entry.Number}", Left(entry));

    /// <summary>An episode that follows one that was watched, and has not been begun.</summary>
    public static bool IsNext(ProgressEntry entry) => entry is { PositionMs: 0, DurationMs: 0 };

    public static string Left(ProgressEntry entry) =>
        entry.DurationMs <= 0 ? ""
        : Math.Max(1, (entry.DurationMs - entry.PositionMs) / 60_000) is var minutes && minutes < 60 ? $"{minutes} min left" : $"{minutes / 60} h {minutes % 60} min left";
}
