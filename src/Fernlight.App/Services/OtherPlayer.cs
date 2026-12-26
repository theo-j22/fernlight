using System.ComponentModel;
using System.Diagnostics;
using System.IO.Pipes;
using System.Net.Http.Headers;
using System.Net.NetworkInformation;
using System.Text;
using Fernlight.Core;

namespace Fernlight.App.Services;

/// <summary>A video player outside this app that the user has chosen in the settings.</summary>
internal static class OtherPlayer
{
    private static readonly TimeSpan AskInterval = TimeSpan.FromSeconds(2), SaveInterval = TimeSpan.FromSeconds(10), StartLimit = TimeSpan.FromSeconds(60);

    private static string Program => App.Services.Settings.Current.OtherPlayer;

    public static string? Name => Program.Length > 0 ? Path.GetFileNameWithoutExtension(Program) : null;

    /// <summary>Links that need extra headers, and torrents, only play inside the app.</summary>
    public static bool CanPlay(string url, StreamSource? source) =>
        Name is not null && Uri.TryCreate(url, UriKind.Absolute, out var uri) && uri.Scheme is "http" or "https" && source is null or { Torrent: null, ServerId: null, RequestHeaders.Count: 0 };

    /// <summary>Opens the video there. VLC and mpv start where the user left off, and tell how far they are.</summary>
    public static bool Play(string url, PlaybackTarget target, long startMs)
    {
        var address = new Uri(url).AbsoluteUri;
        var title = Ui.Join(target.Title, target.Subtitle);
        var kind = OtherPlayers.KindOf(Program);
        var (port, secret) = (FreePort(), Guid.NewGuid().ToString("N"));
        var arguments = kind switch
        {
            OtherPlayerKind.Vlc => OtherPlayers.VlcArguments(address, title, startMs, port, secret),
            OtherPlayerKind.Mpv => OtherPlayers.MpvArguments(address, title, startMs, $"fernlight-{secret}"),
            _ => [address],
        };
        try
        {
            // In the app's own folder it would keep that folder in use after the app has closed.
            var process = Process.Start(new ProcessStartInfo(Program, arguments) { WorkingDirectory = Path.GetDirectoryName(Program) });
            if (process is null || kind == OtherPlayerKind.Unknown) process?.Dispose();
            else _ = FollowAsync(process, target, kind == OtherPlayerKind.Vlc ? (ct => AskVlcAsync(port, secret, ct)) : new MpvPipe($"fernlight-{secret}").AskAsync);
            return true;
        }
        catch (Exception error) when (error is Win32Exception or FileNotFoundException)
        {
            Log.Write(error);
            return false;
        }
    }

    private static int FreePort()
    {
        var used = IPGlobalProperties.GetIPGlobalProperties().GetActiveTcpListeners().Select(l => l.Port).ToHashSet();
        return Enumerable.Range(0, 100).Select(_ => Random.Shared.Next(49_152, 65_000)).First(p => !used.Contains(p));
    }

    /// <summary>Notes the position for as long as the other player is open.</summary>
    private static async Task FollowAsync(Process process, PlaybackTarget target, Func<CancellationToken, Task<(long PositionMs, long DurationMs)?>> ask)
    {
        using var _ = process;
        (long PositionMs, long DurationMs)? last = null, saved = null;
        var (started, savedAt) = (DateTimeOffset.Now, DateTimeOffset.Now);
        try
        {
            while (!process.HasExited)
            {
                await Task.Delay(AskInterval).ConfigureAwait(false);
                using var limit = new CancellationTokenSource(AskInterval);
                try { last = await ask(limit.Token).ConfigureAwait(false) ?? last; }
                catch (Exception error) when (error is HttpRequestException or IOException or OperationCanceledException or UnauthorizedAccessException or TimeoutException) { }
                // A player that does not answer at all is left alone.
                if (last is null && DateTimeOffset.Now - started > StartLimit) return;
                if (last != saved && DateTimeOffset.Now - savedAt > SaveInterval) Save();
            }
            if (last != saved) Save();
            App.Services.Sync.SendSoon();
        }
        catch (Exception error) when (error is InvalidOperationException or IOException) { Log.Write(error); }

        void Save()
        {
            if (last is not var (position, duration)) return;
            (saved, savedAt) = (last, DateTimeOffset.Now);
            App.Services.Progress.Record(target, position, duration, ended: false, savedAt);
        }
    }

    private static async Task<(long, long)?> AskVlcAsync(int port, string password, CancellationToken ct)
    {
        using var question = new HttpRequestMessage(HttpMethod.Get, $"http://127.0.0.1:{port}/requests/status.json");
        question.Headers.Authorization = new AuthenticationHeaderValue("Basic", Convert.ToBase64String(Encoding.UTF8.GetBytes($":{password}")));
        using var answer = await App.Services.CastHttp.SendAsync(question, ct).ConfigureAwait(false);
        return answer.IsSuccessStatusCode ? OtherPlayers.ReadVlc(await answer.Content.ReadAsStringAsync(ct).ConfigureAwait(false)) : null;
    }

    /// <summary>mpv answers questions through a pipe, one line each, with news in between.</summary>
    private sealed class MpvPipe(string name)
    {
        private NamedPipeClientStream? _pipe;
        private StreamReader? _reader;

        public async Task<(long, long)?> AskAsync(CancellationToken ct)
        {
            try
            {
                if (_pipe is null)
                {
                    var pipe = new NamedPipeClientStream(".", name, PipeDirection.InOut, PipeOptions.Asynchronous);
                    try { await pipe.ConnectAsync(ct).ConfigureAwait(false); }
                    catch
                    {
                        await pipe.DisposeAsync().ConfigureAwait(false);
                        throw;
                    }
                    (_pipe, _reader) = (pipe, new StreamReader(pipe, Encoding.UTF8));
                }
                await _pipe.WriteAsync(Encoding.UTF8.GetBytes(OtherPlayers.MpvQuestion(1, "time-pos") + OtherPlayers.MpvQuestion(2, "duration")), ct).ConfigureAwait(false);
                double? time = null, duration = null;
                while ((time is null || duration is null) && await _reader!.ReadLineAsync(ct).ConfigureAwait(false) is { } line)
                {
                    if (OtherPlayers.ReadMpv(line) is not var (id, value)) continue;
                    if (id == 1) time = value;
                    else if (id == 2) duration = value;
                }
                return time is { } at && duration is { } length ? ((long)(at * 1000), (long)(length * 1000)) : null;
            }
            catch (Exception)
            {
                // The next question starts afresh.
                _pipe?.Dispose();
                (_pipe, _reader) = (null, null);
                throw;
            }
        }
    }
}
