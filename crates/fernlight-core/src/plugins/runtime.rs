//! Runs plugins, which are small JavaScript programs written for Nuvio. A plugin sees no files, no programs and nothing of this
//! app: only web requests, reading HTML and cryptography, through the functions below. It has a limited time and amount of
//! memory, and every run starts from nothing.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rquickjs::prelude::{Async, Coerced, Rest};
use rquickjs::{AsyncContext, AsyncRuntime, CatchResultExt, Ctx, Exception, FromJs, Function, Object, Value};
use serde_json::json;
use tokio::sync::{Notify, Semaphore};
use tokio_util::sync::CancellationToken;

use super::pages::PluginPages;
use super::web::{KEY_STAND_IN, PluginWeb, parse_address};
use super::crypto;
use crate::fail;
use crate::util::*;

/// What a plugin is asked for. The kind is "movie", "tv" or "series", as the plugin calls it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginQuestion {
    pub tmdb_id: String,
    pub kind: String,
    pub season: Option<i32>,
    pub episode: Option<i32>,
}

const MOST_MEMORY: usize = 512 * 1024 * 1024;
const STACK: usize = 1024 * 1024;
const AT_ONCE: usize = 8;
const LONGEST_TIMER: f64 = 60_000.0;
const SURROUNDINGS: &str = include_str!("surroundings.js");
const CALL: &str = r"
(async function() {
    var getStreams = module.exports.getStreams || globalThis.getStreams;
    if (typeof getStreams !== 'function') throw new Error('The plugin has no getStreams function.');
    var question = JSON.parse(__get_call_args());
    var result = await getStreams(question.tmdbId, question.mediaType, question.season, question.episode);
    return JSON.stringify(result || []);
})().then(__capture_result, function(error) { __capture_failure(String(error && error.message ? error.message : error)); });
";

pub struct PluginRuntime {
    web: Arc<PluginWeb>,
    running: Semaphore,
    pub(super) limit: Duration,
}

/// The first answer of a plugin, or why it has none.
#[derive(Default)]
struct Outcome {
    answer: Mutex<Option<std::result::Result<String, String>>>,
    arrived: Notify,
}

impl Outcome {
    fn set(&self, answer: std::result::Result<String, String>) {
        self.answer.hold().get_or_insert(answer);
        self.arrived.notify_one();
    }
}

impl PluginRuntime {
    pub fn new(web: PluginWeb) -> Arc<Self> {
        Arc::new(Self { web: Arc::new(web), running: Semaphore::new(AT_ONCE), limit: Duration::from_secs(60) })
    }

    /// Returns the JSON that the plugin answered with. Whoever stops waiting also stops the plugin.
    pub async fn run(&self, id: &str, code: String, question: PluginQuestion) -> Result<String> {
        let _slot = self.running.acquire().await;
        let (stop, web, id, end) = (CancellationToken::new(), self.web.clone(), id.to_owned(), Instant::now() + self.limit);
        let _leaving = stop.clone().drop_guard();
        // A plugin may compute for a long time, which must not hold up anything else.
        let work = tokio::task::spawn_blocking(move || {
            let handle = tokio::runtime::Handle::current();
            handle.block_on(async {
                let running = answer(web, id, code, question, stop.clone(), end);
                let limited = tokio::time::timeout_at(end.into(), running);
                stop.run_until_cancelled(limited).await
            })
        });
        match work.await {
            Ok(Some(Ok(Err(_)))) | Ok(Some(Err(_))) if Instant::now() >= end => fail!("The plugin took too long."),
            Ok(Some(Ok(answer))) => answer,
            _ => fail!("The plugin failed."),
        }
    }
}

fn short(text: &str) -> String {
    let text = text.replace(['\r', '\n'], " ");
    if text.chars().count() > 160 { format!("{}…", cut(&text, 160)) } else { text }
}

fn failed(reason: &str) -> Error {
    let reason = if reason.contains("out of memory") { "The plugin used too much memory.".into() } else { format!("The plugin failed: {}", short(reason)) };
    Error::new(reason)
}

async fn answer(web: Arc<PluginWeb>, id: String, code: String, question: PluginQuestion, stop: CancellationToken, end: Instant) -> Result<String> {
    let engine = |e: rquickjs::Error| failed(&e.to_string());
    let runtime = AsyncRuntime::new().map_err(engine)?;
    runtime.set_memory_limit(MOST_MEMORY).await;
    runtime.set_max_stack_size(STACK).await;
    runtime.set_interrupt_handler(Some(Box::new(move || stop.is_cancelled() || Instant::now() >= end))).await;
    let context = AsyncContext::full(&runtime).await.map_err(engine)?;
    let outcome = Arc::new(Outcome::default());
    let shown = outcome.clone();
    context.with(move |ctx| {
        prepare(&ctx, web, id, &question, shown).catch(&ctx).map_err(|e| failed(&e.to_string()))?;
        let code = format!("var module = {{ exports: {{}} }}; var exports = module.exports; (function() {{\n{code}\n}})();");
        for script in [SURROUNDINGS, &code, CALL] {
            let mut options = rquickjs::context::EvalOptions::default();
            options.strict = false;
            ctx.eval_with_options::<(), _>(script, options).catch(&ctx).map_err(|e| failed(&e.to_string()))?;
        }
        Ok::<_, Error>(())
    }).await?;
    tokio::select! {
        () = outcome.arrived.notified() => {}
        // Nothing on its way and no answer means that there will never be one.
        _ = async {
            // A job that fails is the plugin's own problem, and others may go on.
            while runtime.idle().await.is_err() {}
        } => {}
    }
    match outcome.answer.hold().take() {
        Some(Ok(answer)) => Ok(answer),
        Some(Err(reason)) => Err(failed(&reason)),
        None => Err(Error::new("The plugin gave no answer.")),
    }
}

/// What a plugin hands over, as text. Nothing counts as empty.
fn texts<'js>(ctx: &Ctx<'js>, arguments: Rest<Value<'js>>) -> rquickjs::Result<Vec<String>> {
    arguments.0.into_iter().map(|a| if a.is_undefined() || a.is_null() { Ok(String::new()) } else { Coerced::<String>::from_js(ctx, a).map(|t| t.0) }).collect()
}

fn text(arguments: &[String], index: usize) -> &str {
    arguments.get(index).map_or("", String::as_str)
}

fn bytes(arguments: &[String], index: usize) -> crypto::Outcome {
    crypto::from_hex(text(arguments, index))
}

fn number(arguments: &[String], index: usize, otherwise: f64) -> f64 {
    text(arguments, index).parse().ok().filter(|n: &f64| n.is_finite()).unwrap_or(otherwise)
}

type Answer = std::result::Result<String, String>;

fn define<'js>(ctx: &Ctx<'js>, name: &str, body: impl Fn(&[String]) -> Answer + 'js) -> rquickjs::Result<()> {
    let function = move |ctx: Ctx<'js>, arguments: Rest<Value<'js>>| body(&texts(&ctx, arguments)?).map_err(|problem| Exception::throw_message(&ctx, &problem));
    ctx.globals().set(name, Function::new(ctx.clone(), function)?)
}

/// A function whose result arrives later.
fn define_later<'js, F: Future<Output = Option<String>> + 'js>(ctx: &Ctx<'js>, name: &str, body: impl Fn(Vec<String>) -> F + 'js) -> rquickjs::Result<()> {
    let body = Rc::new(body);
    let function = move |ctx: Ctx<'js>, arguments: Rest<Value<'js>>| {
        let (body, arguments) = (body.clone(), texts(&ctx, arguments));
        async move { Ok::<_, rquickjs::Error>(body(arguments?).await) }
    };
    ctx.globals().set(name, Function::new(ctx.clone(), Async(function))?)
}

fn prepare<'js>(ctx: &Ctx<'js>, web: Arc<PluginWeb>, id: String, question: &PluginQuestion, outcome: Arc<Outcome>) -> rquickjs::Result<()> {
    let mut asked = json!({ "tmdbId": question.tmdb_id, "mediaType": question.kind });
    for (name, value) in [("season", question.season), ("episode", question.episode)] {
        if let Some(value) = value {
            asked[name] = value.into();
        }
    }
    let asked = asked.to_string();
    let key = if web.has_key() { KEY_STAND_IN } else { "" };
    define(ctx, "__get_scraper_id", move |_| Ok(id.clone()))?;
    define(ctx, "__get_scraper_settings", |_| Ok("{}".into()))?;
    define(ctx, "__get_tmdb_api_key", move |_| Ok(key.into()))?;
    define(ctx, "__get_call_args", move |_| Ok(asked.clone()))?;
    let found = outcome.clone();
    define(ctx, "__capture_result", move |a| {
        found.set(Ok(text(a, 0).into()));
        Ok(String::new())
    })?;
    define(ctx, "__capture_failure", move |a| {
        outcome.set(Err(text(a, 0).into()));
        Ok(String::new())
    })?;
    // Plugins write a lot of notes to themselves, with addresses in them.
    let console = Object::new(ctx.clone())?;
    for name in ["log", "error", "warn", "info", "debug"] {
        console.set(name, Function::new(ctx.clone(), |_: Rest<Value<'js>>| {})?)?;
    }
    ctx.globals().set("console", console)?;

    define_later(ctx, "__plugin_sleep", |a| async move {
        tokio::time::sleep(Duration::from_millis(number(&a, 0, 0.0).clamp(0.0, LONGEST_TIMER) as u64)).await;
        None
    })?;
    define_later(ctx, "__native_fetch", move |a| {
        let web = web.clone();
        async move { Some(web.fetch(text(&a, 0), text(&a, 1), text(&a, 2), text(&a, 3), text(&a, 4), text(&a, 5) != "false").await) }
    })?;
    define(ctx, "__parse_url", |a| Ok(parse_address(text(a, 0))))?;

    let pages = Rc::new(RefCell::new(PluginPages::default()));
    let with_pages = |name: &str, body: fn(&mut PluginPages, &[String]) -> String| {
        let pages = pages.clone();
        define(ctx, name, move |a| Ok(body(&mut pages.borrow_mut(), a)))
    };
    with_pages("__cheerio_load", |p, a| p.load(text(a, 0)))?;
    with_pages("__cheerio_select", |p, a| p.select(text(a, 0), text(a, 1)))?;
    with_pages("__cheerio_find", |p, a| p.find(text(a, 0), text(a, 1), text(a, 2)))?;
    with_pages("__cheerio_text", |p, a| p.text_of(text(a, 1)))?;
    with_pages("__cheerio_html", |p, a| p.html(text(a, 0), text(a, 1)))?;
    with_pages("__cheerio_inner_html", |p, a| p.html("", text(a, 1)))?;
    with_pages("__cheerio_attr", |p, a| p.attribute(text(a, 1), text(a, 2)))?;
    with_pages("__cheerio_next", |p, a| p.beside(text(a, 0), text(a, 1), true))?;
    with_pages("__cheerio_prev", |p, a| p.beside(text(a, 0), text(a, 1), false))?;

    let with_bytes = |name: &str, body: fn(&[String]) -> crypto::Outcome| define(ctx, name, move |a| body(a).map(|bytes| hex(&bytes)));
    with_bytes("__crypto_digest_hex_raw", |a| crypto::digest(text(a, 0), &bytes(a, 1)?))?;
    with_bytes("__crypto_hmac_hex_raw", |a| crypto::hmac(text(a, 0), &bytes(a, 1)?, &bytes(a, 2)?))?;
    with_bytes("__crypto_pbkdf2_hex", |a| crypto::pbkdf2(&bytes(a, 0)?, &bytes(a, 1)?, number(a, 2, 1000.0) as u32, number(a, 3, 256.0) as usize, text(a, 4)))?;
    with_bytes("__crypto_aes_encrypt_hex", |a| crypto::aes(true, text(a, 0), &bytes(a, 1)?, &bytes(a, 2)?, &bytes(a, 3)?))?;
    with_bytes("__crypto_aes_decrypt_hex", |a| crypto::aes(false, text(a, 0), &bytes(a, 1)?, &bytes(a, 2)?, &bytes(a, 3)?))?;
    with_bytes("__crypto_sign_hex", |a| crypto::sign(text(a, 0), &bytes(a, 1)?, &bytes(a, 2)?))?;
    with_bytes("__crypto_get_random_values_hex", |a| crypto::random(number(a, 0, 0.0) as usize))?;
    with_bytes("__crypto_utf8_to_hex", |a| Ok(text(a, 0).as_bytes().to_vec()))?;
    define(ctx, "__crypto_hex_to_utf8", |a| bytes(a, 0).map(|b| String::from_utf8_lossy(&b).into_owned()))?;
    let verify = |ctx: Ctx<'js>, arguments: Rest<Value<'js>>| {
        let a = texts(&ctx, arguments)?;
        let verified = (|| crypto::verify(text(&a, 0), &bytes(&a, 1)?, &bytes(&a, 2)?, &bytes(&a, 3)?))();
        verified.map_err(|problem: String| Exception::throw_message(&ctx, &problem))
    };
    ctx.globals().set("__crypto_verify_hex", Function::new(ctx.clone(), verify)?)
}
