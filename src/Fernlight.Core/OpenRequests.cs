namespace Fernlight.Core;

/// <summary>What the app was started with: a video to open, or a title to go on with.</summary>
public sealed record OpenRequest(string? File, string? ResumeKey)
{
    public const string Resume = "--resume";

    /// <summary>Windows, in the installer's file types and the taskbar's menu, starts the app with these.</summary>
    public static OpenRequest? Read(IReadOnlyList<string> arguments)
    {
        if (arguments.Count >= 2 && arguments[0] == Resume) return new OpenRequest(null, arguments[1]);
        return arguments.FirstOrDefault(a => !a.StartsWith('-')) is { Length: > 0 } file ? new OpenRequest(file, null) : null;
    }

    public static IReadOnlyList<string> VideoTypes { get; } = [".mkv", ".mp4", ".m4v", ".webm", ".avi", ".mov", ".ts", ".m2ts", ".mpg", ".mpeg", ".wmv", ".flv"];
    public static IReadOnlyList<string> SubtitleTypes { get; } = [".srt", ".ass", ".ssa", ".vtt", ".sub"];

    public static bool IsVideo(string path) => VideoTypes.Contains(Path.GetExtension(path), StringComparer.OrdinalIgnoreCase);
    public static bool IsSubtitle(string path) => SubtitleTypes.Contains(Path.GetExtension(path), StringComparer.OrdinalIgnoreCase);

    /// <summary>One argument for a command line, as Windows splits it again.</summary>
    public static string Quote(string argument)
    {
        var result = new System.Text.StringBuilder("\"");
        var slashes = 0;
        foreach (var c in argument)
        {
            if (c == '\\') { slashes++; continue; }
            // Backslashes only need another in front of a quote.
            result.Append('\\', c == '"' ? slashes * 2 + 1 : slashes).Append(c);
            slashes = 0;
        }
        return result.Append('\\', slashes * 2).Append('"').ToString();
    }
}
