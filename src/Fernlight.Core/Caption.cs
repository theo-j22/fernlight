using System.Globalization;
using System.Text.RegularExpressions;

namespace Fernlight.Core;

/// <summary>
/// Draws a text subtitle on a background with round corners, as ASS events on a screen that is 720 high. mpv's own
/// background is always square.
/// </summary>
public sealed partial class Caption
{
    public const int Height = 720;

    private const double Padding = 0.35;

    private readonly string _text, _look;
    private readonly int _lines, _column, _row; // 0 is left or bottom, 1 the middle, 2 right or top.
    private readonly double _x, _y, _size, _middle;
    private readonly SubtitleStyle _style;

    /// <summary>Text is a subtitle in ASS form. Raised makes room for the player's controls, like mpv's sub-pos at 80.</summary>
    public Caption(SubtitleStyle style, string text, int width, bool raised)
    {
        _style = style;
        _size = 38 * style.SizePercent / 100.0;
        var place = Placement().Match(text) is { Success: true } match ? match.Groups[1].Value[0] - '1' : 1;
        (_column, _row) = (place % 3, place / 3);
        text = Position().Replace(text, "").Replace("\r", "").Trim('\n').Replace("\n", "\\N");
        _lines = text.Split("\\N").Length;

        var margin = 34 + style.Raise;
        _x = _column switch { 0 => 40, 1 => width / 2.0, _ => width - 40 };
        _middle = width / 2.0;
        _y = _row switch { 0 => Height - margin - (raised ? Height / 5 : 0), 1 => Height / 2.0, _ => margin };
        _look = $$"""\q0\fn{{(style.Font.Length > 0 ? style.Font : "sans-serif")}}\fs{{N(_size)}}\b{{(style.Bold ? 1 : 0)}}\bord{{N(style.OutlinePercent * 0.38)}}\shad0\1c{{Color(style.Color)}}\3c{{Color(style.OutlineColor)}}\1a&H{{Opacity(style.OpacityPercent)}}&\3a&H{{Opacity(style.OpacityPercent)}}&}{{text}}""";
        _text = Placed(_column, _x);
    }

    /// <summary>Whether subtitles of this kind can be drawn here. Styled and picture subtitles keep their own look.</summary>
    public static bool Suits(SubtitleStyle style, string? codec) =>
        style is { BackgroundPercent: > 0, CornerPercent: > 0 } && codec is "subrip" or "srt" or "webvtt" or "mov_text" or "text";

    /// <summary>The text alone in the middle of the screen, to be measured.</summary>
    /// <remarks>
    /// Text is drawn in tiles, so what mpv measures starts at the text but ends up to a tile after it. Text in the middle
    /// is as wide on the right as on the left, wherever it is shown later.
    /// </remarks>
    public string ToMeasure => Placed(1, _middle);

    private string Placed(int column, double x) => $$"""{\an{{_row * 3 + column + 1}}\pos({{N(x)}},{{N(_y)}}){{_look}}""";

    /// <summary>The text on its background. Left, top and bottom are where the measured text is.</summary>
    public string WithBackground(double left, double top, double bottom)
    {
        var width = 2 * (_middle - left);
        left = _column switch { 0 => _x, 1 => left, _ => _x - width };
        // A line is as high as the text size, whatever letters it has, so the background does not change with them.
        var height = Math.Max(_lines, Math.Round((bottom - top) / _size + 0.1)) * _size;
        var (x, w, h) = (left - Padding * _size, width + 2 * Padding * _size, height + 0.2 * _size);
        var y = _row switch { 0 => _y - height, 1 => _y - height / 2, _ => _y } - 0.1 * _size;
        var r = Math.Min(_style.CornerPercent / 100.0 * _size, Math.Min(w, h) / 2);
        var k = r * 0.4477; // Where the control points of a quarter circle are.
        var shape = string.Create(CultureInfo.InvariantCulture,
            $"m {r:0.##} 0 l {w - r:0.##} 0 b {w - k:0.##} 0 {w:0.##} {k:0.##} {w:0.##} {r:0.##} l {w:0.##} {h - r:0.##} b {w:0.##} {h - k:0.##} {w - k:0.##} {h:0.##} {w - r:0.##} {h:0.##} l {r:0.##} {h:0.##} b {k:0.##} {h:0.##} 0 {h - k:0.##} 0 {h - r:0.##} l 0 {r:0.##} b 0 {k:0.##} {k:0.##} 0 {r:0.##} 0");
        return $$"""{\an7\pos({{N(x)}},{{N(y)}})\bord0\shad0\1c{{Color(_style.BackgroundColor)}}\1a&H{{Opacity(_style.BackgroundPercent)}}&\p1}{{shape}}{\p0}""" + "\n" + _text;
    }

    // ASS counts how see-through something is.
    private static string Opacity(int percent) => (255 - percent * 255 / 100).ToString("X2", CultureInfo.InvariantCulture);

    // It writes colours as blue, green, red.
    private static string Color(int rgb) => $"&H{(rgb & 0xFF) << 16 | rgb & 0xFF00 | rgb >> 16 & 0xFF:X6}&";
    private static string N(double value) => value.ToString("0.##", CultureInfo.InvariantCulture);

    [GeneratedRegex(@"\\an([1-9])")]
    private static partial Regex Placement();

    [GeneratedRegex(@"\\an[1-9]|\\(pos|move|org)\([^)]*\)")]
    private static partial Regex Position();
}
