using System.Globalization;
using System.Reflection;
using System.Text.Json;
using System.Threading.Channels;
using Jint;
using Jint.Native;
using Jint.Runtime;
using Jint.Runtime.Interop;

namespace Fernlight.Core;

/// <summary>What a plugin is asked for.</summary>
/// <param name="Type">"movie", "tv" or "series", as the plugin calls it.</param>
public sealed record PluginQuestion(string TmdbId, string Type, int? Season, int? Episode);

/// <summary>
/// Runs plugins, which are small JavaScript programs written for Nuvio. A plugin sees no files, no programs and nothing of
/// this app: only web requests, reading HTML and cryptography, through the functions below. It has a limited time and
/// amount of memory, and every run starts from nothing.
/// </summary>
/// <param name="tmdbKey">The user's key. A plugin only gets a stand-in, see <see cref="PluginWeb"/>.</param>
public sealed class PluginRuntime(PluginWeb web, Func<string?> tmdbKey)
{
    private const long MaxMemory = 512L * 1024 * 1024;
    private const int MaxAtOnce = 8, MaxTimerMs = 60_000;

    // Written once and run in many engines.
    private static readonly Lazy<Prepared<Acornima.Ast.Script>> Surroundings = new(() =>
    {
        using var stream = Assembly.GetExecutingAssembly().GetManifestResourceStream("surroundings.js")!;
        using var reader = new StreamReader(stream);
        return Engine.PrepareScript(reader.ReadToEnd(), "surroundings.js");
    });

    private const string Call = """
        (async function() {
            var getStreams = module.exports.getStreams || globalThis.getStreams;
            if (typeof getStreams !== 'function') throw new Error('The plugin has no getStreams function.');
            var question = JSON.parse(__get_call_args());
            var result = await getStreams(question.tmdbId, question.mediaType, question.season, question.episode);
            return JSON.stringify(result || []);
        })().then(__capture_result, function(error) { __capture_failure(String(error && error.message ? error.message : error)); });
        """;

    private readonly SemaphoreSlim _running = new(MaxAtOnce);

    public TimeSpan Limit { get; init; } = TimeSpan.FromSeconds(60);

    /// <summary>Returns the JSON that the plugin answered with.</summary>
    /// <exception cref="SourceException">The plugin failed, or took too long.</exception>
    public async Task<string> RunAsync(string id, string code, PluginQuestion question, CancellationToken ct = default)
    {
        await _running.WaitAsync(ct).ConfigureAwait(false);
        try
        {
            using var limit = CancellationTokenSource.CreateLinkedTokenSource(ct);
            limit.CancelAfter(Limit);
            try { return await Task.Run(() => new Run(this, id, limit.Token).AnswerAsync(code, question), limit.Token).ConfigureAwait(false); }
            catch (Exception) when (ct.IsCancellationRequested) { throw new OperationCanceledException(ct); }
            catch (Exception) when (limit.IsCancellationRequested) { throw new SourceException("The plugin took too long."); }
            catch (SourceException) { throw; }
            // A mistake in a plugin can surface as almost any exception, and must stay the plugin's own problem.
            catch (Exception e) when (e is not OutOfMemoryException) { throw new SourceException($"The plugin failed: {Short(e.Message)}"); }
        }
        finally { _running.Release(); }
    }

    private static string Short(string text) => text.ReplaceLineEndings(" ") is { Length: > 160 } longer ? longer[..160] + "…" : text.ReplaceLineEndings(" ");

    /// <summary>One plugin answering one question. The engine is used by one thread at a time, though not always the same.</summary>
    private sealed class Run
    {
        private readonly Channel<Action> _arrived = Channel.CreateUnbounded<Action>(new UnboundedChannelOptions { SingleReader = true });
        private readonly CancellationToken _ct;
        private readonly Engine _engine;
        private readonly PluginRuntime _owner;
        private string? _answer, _failure;
        private string _question = "{}";

        public Run(PluginRuntime owner, string id, CancellationToken ct)
        {
            (_owner, _ct) = (owner, ct);
            _engine = new Engine(options =>
            {
                options.CancellationToken(ct);
                options.Constraints.StackOverflowGuard = true;
                options.Constraints.RegexTimeout = TimeSpan.FromSeconds(5);
                options.Constraints.MaxArraySize = 50_000_000;
                options.Constraint(new MemoryGuard());
            });
            var key = owner.HasTmdb ? PluginWeb.KeyStandIn : "";
            Function("__get_scraper_id", _ => new JsString(id));
            Function("__get_scraper_settings", _ => new JsString("{}"));
            Function("__get_tmdb_api_key", _ => new JsString(key));
            Function("__get_call_args", _ => new JsString(_question));
            Function("__capture_result", a => { _answer ??= Text(a, 0); return JsValue.Undefined; });
            Function("__capture_failure", a => { _failure ??= Text(a, 0); return JsValue.Undefined; });
            // Plugins write a lot of notes to themselves, with addresses in them.
            var console = new JsObject(_engine);
            foreach (var name in (string[])["log", "error", "warn", "info", "debug"]) console.Set(name, new ClrFunction(_engine, name, (_, _) => JsValue.Undefined));
            _engine.SetValue("console", console);

            Later("__plugin_sleep", async a =>
            {
                await Task.Delay((int)Math.Clamp(Number(a, 0, 0), 0, MaxTimerMs), _ct).ConfigureAwait(false);
                return null;
            });
            Later("__native_fetch", a => owner.Web.FetchAsync(Text(a, 0), Text(a, 1), Text(a, 2), Text(a, 3), Text(a, 4), a.Length <= 5 || !a[5].IsBoolean() || a[5].AsBoolean(), _ct));
            Function("__parse_url", a => new JsString(PluginWeb.ParseAddress(Text(a, 0))));

            var pages = new PluginPages();
            Function("__cheerio_load", a => new JsString(pages.Load(Text(a, 0))));
            Function("__cheerio_select", a => new JsString(pages.Select(Text(a, 0), Text(a, 1))));
            Function("__cheerio_find", a => new JsString(pages.Find(Text(a, 0), Text(a, 1), Text(a, 2))));
            Function("__cheerio_text", a => new JsString(pages.TextOf(Text(a, 1))));
            Function("__cheerio_html", a => new JsString(pages.Html(Text(a, 0), Text(a, 1))));
            Function("__cheerio_inner_html", a => new JsString(pages.Html("", Text(a, 1))));
            Function("__cheerio_attr", a => new JsString(pages.Attribute(Text(a, 1), Text(a, 2))));
            Function("__cheerio_next", a => new JsString(pages.Next(Text(a, 0), Text(a, 1))));
            Function("__cheerio_prev", a => new JsString(pages.Previous(Text(a, 0), Text(a, 1))));

            Function("__crypto_digest_hex_raw", a => Hex(PluginCrypto.Digest(Text(a, 0), Bytes(a, 1))));
            Function("__crypto_hmac_hex_raw", a => Hex(PluginCrypto.Hmac(Text(a, 0), Bytes(a, 1), Bytes(a, 2))));
            Function("__crypto_pbkdf2_hex", a => Hex(PluginCrypto.Pbkdf2(Bytes(a, 0), Bytes(a, 1), (int)Number(a, 2, 1000), (int)Number(a, 3, 256), Text(a, 4))));
            Function("__crypto_aes_encrypt_hex", a => Hex(PluginCrypto.Aes(true, Text(a, 0), Bytes(a, 1), Bytes(a, 2), Bytes(a, 3))));
            Function("__crypto_aes_decrypt_hex", a => Hex(PluginCrypto.Aes(false, Text(a, 0), Bytes(a, 1), Bytes(a, 2), Bytes(a, 3))));
            Function("__crypto_sign_hex", a => Hex(PluginCrypto.Sign(Text(a, 0), Bytes(a, 1), Bytes(a, 2))));
            Function("__crypto_verify_hex", a => PluginCrypto.Verify(Text(a, 0), Bytes(a, 1), Bytes(a, 2), Bytes(a, 3)) ? JsBoolean.True : JsBoolean.False);
            Function("__crypto_get_random_values_hex", a => Hex(PluginCrypto.Random((int)Number(a, 0, 0))));
            Function("__crypto_utf8_to_hex", a => Hex(System.Text.Encoding.UTF8.GetBytes(Text(a, 0))));
            Function("__crypto_hex_to_utf8", a => new JsString(System.Text.Encoding.UTF8.GetString(Bytes(a, 0))));
        }

        public async Task<string> AnswerAsync(string code, PluginQuestion question)
        {
            _question = JsonSerializer.Serialize(new Dictionary<string, JsonElement>
            {
                ["tmdbId"] = PluginJson.Of(question.TmdbId), ["mediaType"] = PluginJson.Of(question.Type),
                ["season"] = PluginJson.Of(question.Season), ["episode"] = PluginJson.Of(question.Episode),
            }.Where(p => p.Value.ValueKind != JsonValueKind.Null).ToDictionary(), PluginJson.Default.DictionaryStringJsonElement);

            _engine.Execute(Surroundings.Value);
            _engine.Execute($"var module = {{ exports: {{}} }}; var exports = module.exports; (function() {{\n{code}\n}})();", "plugin.js");
            _engine.Execute(Call, "call.js");
            while (_answer is null && _failure is null)
            {
                // Nothing on its way and no answer means that there will never be one.
                if (_waiting == 0) throw new SourceException("The plugin gave no answer.");
                (await _arrived.Reader.ReadAsync(_ct).ConfigureAwait(false))();
                _engine.Advanced.ProcessTasks();
            }
            return _answer ?? throw new SourceException($"The plugin failed: {Short(_failure!)}");
        }

        private int _waiting;

        private void Function(string name, Func<JsValue[], JsValue> body) => _engine.SetValue(name, (JsValue)new ClrFunction(_engine, name, (self, arguments) =>
        {
            try { return body(arguments); }
            catch (Exception e) when (e is ArgumentException or FormatException or NotSupportedException or System.Security.Cryptography.CryptographicException)
            {
                throw new JavaScriptException(_engine.Intrinsics.Error, e.Message);
            }
        }));

        /// <summary>A function whose result arrives later. The engine only ever hears of it between two pieces of the plugin's work.</summary>
        private void Later(string name, Func<JsValue[], Task<string?>> body) => _engine.SetValue(name, (JsValue)new ClrFunction(_engine, name, (self, arguments) =>
        {
            var promise = _engine.Advanced.RegisterPromise();
            _waiting++;
            _ = FinishAsync();
            return promise.Promise;

            async Task FinishAsync()
            {
                string? result = null, problem = null;
                try { result = await body(arguments).ConfigureAwait(false); }
                catch (Exception e) { problem = e.Message; }
                _arrived.Writer.TryWrite(() =>
                {
                    _waiting--;
                    if (problem is null) promise.Resolve(result is null ? JsValue.Undefined : new JsString(result));
                    else promise.Reject(new JsString(problem));
                });
            }
        }));

        private static string Text(JsValue[] arguments, int index) =>
            index < arguments.Length && !arguments[index].IsUndefined() && !arguments[index].IsNull() ? TypeConverter.ToString(arguments[index]) : "";

        private static double Number(JsValue[] arguments, int index, double otherwise) =>
            index < arguments.Length && arguments[index].IsNumber() && double.IsFinite(arguments[index].AsNumber()) ? arguments[index].AsNumber() : otherwise;

        private static byte[] Bytes(JsValue[] arguments, int index) => PluginCrypto.FromHex(Text(arguments, index));
        private static JsString Hex(byte[] bytes) => new(Convert.ToHexStringLower(bytes));
    }

    private PluginWeb Web => web;
    private bool HasTmdb => tmdbKey() is not null;

    /// <summary>Stops a plugin that fills the memory. This is the whole app's memory, so the limit is generous.</summary>
    private sealed class MemoryGuard : Constraint
    {
        private readonly long _before = GC.GetTotalMemory(false);
        private int _checks;

        public override void Reset() { }

        public override void Check()
        {
            if ((++_checks & 1023) == 0 && GC.GetTotalMemory(false) - _before > MaxMemory) throw new SourceException("The plugin used too much memory.");
        }
    }
}
