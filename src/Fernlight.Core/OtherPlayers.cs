using System.Globalization;
using System.Text.Json;

namespace Fernlight.Core;

public enum OtherPlayerKind { Unknown, Vlc, Mpv }

/// <summary>How to start another video player so that it tells how far it is.</summary>
public static class OtherPlayers
{
    public static OtherPlayerKind KindOf(string program)
    {
        var name = program.Split('/', '\\')[^1];
        return name.StartsWith("vlc", StringComparison.OrdinalIgnoreCase) ? OtherPlayerKind.Vlc
            : name.StartsWith("mpv", StringComparison.OrdinalIgnoreCase) ? OtherPlayerKind.Mpv : OtherPlayerKind.Unknown;
    }

    /// <summary>VLC answers on this PC only, and only with the password. A copy that is already open would not listen, so this is one of its own.</summary>
    public static IReadOnlyList<string> VlcArguments(string url, string title, long startMs, int port, string password) =>
    [
        "--no-one-instance", "--extraintf=http", "--http-host=127.0.0.1", $"--http-port={port}", $"--http-password={password}", "--play-and-exit",
        url, $":meta-title={title}", .. startMs > 0 ? [$":start-time={Seconds(startMs)}"] : (string[])[],
    ];

    /// <param name="pipe">The name of the pipe through which it answers.</param>
    public static IReadOnlyList<string> MpvArguments(string url, string title, long startMs, string pipe) =>
        [$@"--input-ipc-server=\\.\pipe\{pipe}", $"--force-media-title={title}", .. startMs > 0 ? [$"--start={Seconds(startMs)}"] : (string[])[], "--", url];

    /// <summary>Reads VLC's status page. Null while nothing plays.</summary>
    public static (long PositionMs, long DurationMs)? ReadVlc(string json)
    {
        try
        {
            using var document = JsonDocument.Parse(json);
            var status = document.RootElement;
            if (status.Text("state") == "stopped" || status.Number("length") is not { } seconds || seconds <= 0) return null;
            var length = seconds * 1000;
            // The time comes in whole seconds, the position does not.
            var position = status.Number("position") is { } part and > 0 ? part * length : (status.Number("time") ?? 0) * 1000;
            return ((long)position, (long)length);
        }
        catch (JsonException) { return null; }
    }

    public static string MpvQuestion(int id, string property) => $"{{\"command\":[\"get_property\",\"{property}\"],\"request_id\":{id}}}\n";

    /// <summary>Reads one line from mpv. Null for everything but the answer to a question.</summary>
    public static (int Id, double Value)? ReadMpv(string line)
    {
        try
        {
            using var document = JsonDocument.Parse(line);
            var answer = document.RootElement;
            return answer.Number("request_id") is { } id && answer.Number("data") is { } value ? ((int)id, value) : null;
        }
        catch (JsonException) { return null; }
    }

    private static string Seconds(long milliseconds) => (milliseconds / 1000.0).ToString("0.###", CultureInfo.InvariantCulture);
}
