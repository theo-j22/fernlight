//! Small things that everything else uses: errors, events, web requests and careful reading of JSON.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use chrono::{DateTime, Utc};
use futures::future::BoxFuture;
use reqwest::ResponseBuilderExt;
use serde_json::Value;

pub type Time = DateTime<Utc>;
pub type Result<T> = std::result::Result<T, Error>;

/// Something went wrong, with a message for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub message: String,
    /// It may well work a little later.
    pub temporary: bool,
    /// The account server no longer accepts the session, so the user has to sign in again.
    pub signed_out: bool,
    /// The drive has no room left.
    pub full: bool,
}

impl Error {
    pub fn new(message: impl Into<String>) -> Self {
        Self { message: message.into(), temporary: false, signed_out: false, full: false }
    }

    pub fn temporary(message: impl Into<String>) -> Self {
        Self { temporary: true, ..Self::new(message) }
    }

    pub fn signed_out(message: impl Into<String>) -> Self {
        Self { signed_out: true, ..Self::new(message) }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        // ERROR_HANDLE_DISK_FULL and ERROR_DISK_FULL.
        let full = matches!(error.raw_os_error(), Some(39 | 112));
        Self { full, ..Self::new(error.to_string()) }
    }
}

/// Fails with a message for the user.
#[macro_export]
macro_rules! fail {
    ($($text:tt)*) => { return Err($crate::Error::new(format!($($text)*))) };
}

/// Locks, also after a panic elsewhere: what is stored is replaced as a whole and never half done.
pub trait Locked<T> {
    fn hold(&self) -> MutexGuard<'_, T>;
}

impl<T> Locked<T> for Mutex<T> {
    fn hold(&self) -> MutexGuard<'_, T> {
        self.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

type Listener<T> = Arc<dyn Fn(&T) + Send + Sync>;

/// Tells everyone who asked for it that something has happened, on the thread where it did.
pub struct Event<T = ()>(Arc<Mutex<Vec<(u64, Listener<T>)>>>);

/// Stops listening when it is dropped.
#[must_use]
pub struct Watch(Option<Box<dyn FnOnce() + Send>>);

impl Drop for Watch {
    fn drop(&mut self) {
        if let Some(stop) = self.0.take() {
            stop();
        }
    }
}

impl<T> Default for Event<T> {
    fn default() -> Self {
        Self(Arc::default())
    }
}

impl<T: 'static> Event<T> {
    /// Listens for as long as the app runs.
    pub fn listen(&self, listener: impl Fn(&T) + Send + Sync + 'static) {
        self.add(listener);
    }

    /// Listens until the answer is dropped.
    pub fn watch(&self, listener: impl Fn(&T) + Send + Sync + 'static) -> Watch {
        let (id, listeners) = (self.add(listener), Arc::downgrade(&self.0));
        Watch(Some(Box::new(move || {
            if let Some(listeners) = listeners.upgrade() {
                listeners.hold().retain(|(other, _)| *other != id);
            }
        })))
    }

    fn add(&self, listener: impl Fn(&T) + Send + Sync + 'static) -> u64 {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.0.hold().push((id, Arc::new(listener)));
        id
    }

    pub fn raise(&self, value: &T) {
        let listeners: Vec<_> = self.0.hold().iter().map(|(_, listener)| listener.clone()).collect();
        for listener in listeners {
            listener(value);
        }
    }
}

/// Escapes everything but letters, digits and "-_.~".
pub fn escape(text: &str) -> String {
    const KEEP: percent_encoding::AsciiSet = percent_encoding::NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'.').remove(b'~');
    percent_encoding::utf8_percent_encode(text, &KEEP).to_string()
}

pub fn unescape(text: &str) -> String {
    percent_encoding::percent_decode_str(text).decode_utf8_lossy().into_owned()
}

/// An absolute http or https address.
pub fn web(url: &str) -> Option<url::Url> {
    url::Url::parse(url).ok().filter(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some_and(|h| !h.is_empty()))
}

pub fn host(url: &str) -> String {
    url::Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_owned)).unwrap_or_default()
}

/// Everything before the query.
pub fn without_query(url: &url::Url) -> String {
    let mut url = url.clone();
    url.set_query(None);
    url.set_fragment(None);
    url.into()
}

pub fn contains_ignoring_case(text: &str, part: &str) -> bool {
    text.to_lowercase().contains(&part.to_lowercase())
}

/// The first of each key, in their order.
pub fn distinct_by<T, K: std::hash::Hash + Eq>(items: impl IntoIterator<Item = T>, key: impl Fn(&T) -> K) -> Vec<T> {
    let mut seen = std::collections::HashSet::new();
    items.into_iter().filter(|i| seen.insert(key(i))).collect()
}

/// The last part of a path, whichever way its slashes lean.
pub fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// With the dot and in small letters, or empty.
pub fn extension(path: &str) -> String {
    let name = file_name(path);
    name.rfind('.').map(|at| name[at..].to_lowercase()).unwrap_or_default()
}

/// Shortens to at most this many characters.
pub fn cut(text: &str, most: usize) -> &str {
    text.char_indices().nth(most).map_or(text, |(at, _)| &text[..at])
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A name nobody can guess.
pub fn random_name() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

pub fn file_url(path: impl AsRef<std::path::Path>) -> String {
    url::Url::from_file_path(path).map(String::from).unwrap_or_default()
}

pub fn path_of(file_url: &str) -> Option<std::path::PathBuf> {
    url::Url::parse(file_url).ok().filter(|u| u.scheme() == "file")?.to_file_path().ok()
}

/// Reads a date in any of the forms that services use. Without a time zone it counts as UTC.
pub fn date(text: &str) -> Option<Time> {
    let text = text.trim();
    if let Ok(at) = DateTime::parse_from_rfc3339(text) {
        return Some(at.to_utc());
    }
    if let Ok(at) = DateTime::parse_from_rfc2822(text) {
        return Some(at.to_utc());
    }
    for form in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%dT%H:%M"] {
        if let Ok(at) = chrono::NaiveDateTime::parse_from_str(text, form) {
            return Some(at.and_utc());
        }
    }
    chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d").ok().and_then(|d| d.and_hms_opt(0, 0, 0)).map(|d| d.and_utc())
}

static KNOWN_REGION: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Two capital letters for the country that Windows is set to.
pub fn region() -> String {
    KNOWN_REGION.get().cloned().unwrap_or_else(|| "US".into())
}

/// The app says at the start which country Windows is set to.
pub fn set_region(region: &str) {
    if region.len() == 2 && region.bytes().all(|b| b.is_ascii_alphabetic()) {
        KNOWN_REGION.set(region.to_ascii_uppercase()).ok();
    }
}

/// Runs work in the background, from any thread.
pub fn spawn<T: Send + 'static>(work: impl Future<Output = T> + Send + 'static) -> tokio::task::JoinHandle<T> {
    match tokio::runtime::Handle::try_current() {
        Ok(current) => current.spawn(work),
        Err(_) => runtime().spawn(work),
    }
}

pub fn runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();
    RUNTIME.get_or_init(|| tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("Windows has no threads left"))
}

// Reading answers whose fields may be missing or of another kind.

static NOTHING: Value = Value::Null;

pub trait Json {
    fn at(&self, name: &str) -> &Value;
    /// A text or number that is not empty.
    fn text(&self, name: &str) -> Option<String>;
    fn number(&self, name: &str) -> Option<f64>;
    fn is(&self, name: &str) -> bool;
    fn list(&self, name: &str) -> &[Value];
}

impl Json for Value {
    fn at(&self, name: &str) -> &Value {
        self.as_object().and_then(|o| o.get(name)).unwrap_or(&NOTHING)
    }

    fn text(&self, name: &str) -> Option<String> {
        match self.at(name) {
            Value::String(text) if !text.is_empty() => Some(text.clone()),
            Value::Number(number) => Some(number.to_string()),
            _ => None,
        }
    }

    fn number(&self, name: &str) -> Option<f64> {
        self.at(name).as_f64()
    }

    fn is(&self, name: &str) -> bool {
        self.at(name) == &Value::Bool(true)
    }

    fn list(&self, name: &str) -> &[Value] {
        self.at(name).as_array().map_or(&[], Vec::as_slice)
    }
}

/// The rows of an answer, whether it is a list or a single one.
pub fn rows(answer: &Value) -> Vec<&Value> {
    match answer {
        Value::Array(list) => list.iter().collect(),
        Value::Null => vec![],
        one => vec![one],
    }
}

// The web

type Answer = Arc<dyn Fn(reqwest::Request) -> BoxFuture<'static, Result<reqwest::Response>> + Send + Sync>;

/// Sends web requests. In tests a function answers them instead.
#[derive(Clone)]
pub struct Http {
    client: reqwest::Client,
    answer: Option<Answer>,
}

pub const AGENT: &str = concat!("Fernlight/", env!("CARGO_PKG_VERSION"));

impl Http {
    /// Without a limit an answer may take as long as it likes, as a video does.
    pub fn new(limit: Option<Duration>) -> Self {
        Self::with(Self::builder(limit))
    }

    pub fn builder(limit: Option<Duration>) -> reqwest::ClientBuilder {
        let builder = reqwest::Client::builder().user_agent(AGENT).connect_timeout(Duration::from_secs(15));
        match limit {
            Some(limit) => builder.timeout(limit),
            None => builder,
        }
    }

    pub fn with(builder: reqwest::ClientBuilder) -> Self {
        Self { client: builder.build().expect("Windows has no TLS"), answer: None }
    }

    /// Answers every request with this function, for tests.
    pub fn fake<F>(answer: impl Fn(reqwest::Request) -> F + Send + Sync + 'static) -> Self
    where
        F: Future<Output = Result<reqwest::Response>> + Send + 'static,
    {
        Self { client: reqwest::Client::new(), answer: Some(Arc::new(move |r| Box::pin(answer(r)))) }
    }

    pub fn get(&self, url: &str) -> reqwest::RequestBuilder {
        self.client.get(url)
    }

    pub fn post(&self, url: &str) -> reqwest::RequestBuilder {
        self.client.post(url)
    }

    pub fn request(&self, method: reqwest::Method, url: &str) -> reqwest::RequestBuilder {
        self.client.request(method, url)
    }

    /// The message never contains the address, because it can hold a key.
    pub async fn send(&self, request: reqwest::RequestBuilder) -> std::result::Result<reqwest::Response, Failure> {
        let request = request.build().map_err(|_| Failure::Unreachable)?;
        match &self.answer {
            Some(answer) => {
                let url = request.url().clone();
                let (parts, body) = http::Response::<reqwest::Body>::from(answer(request).await.map_err(|_| Failure::Unreachable)?).into_parts();
                let end = parts.headers.get("x-final-url").and_then(|v| v.to_str().ok()?.parse().ok()).unwrap_or(url);
                let mut response = http::Response::builder().status(parts.status).url(end);
                response.headers_mut().into_iter().for_each(|h| h.clone_from(&parts.headers));
                response.body(body).map(Into::into).map_err(|_| Failure::Unreachable)
            }
            None => Ok(self.client.execute(request).await?),
        }
    }
}

/// Why there is no answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    Unreachable,
    TooSlow,
    /// The connection ended early.
    Lost,
    TooLarge,
}

impl From<reqwest::Error> for Failure {
    fn from(error: reqwest::Error) -> Self {
        if error.is_timeout() {
            Failure::TooSlow
        } else if error.is_body() || error.is_decode() {
            Failure::Lost
        } else {
            Failure::Unreachable
        }
    }
}

/// Reads an answer to its end, but no more than the given number of bytes.
pub async fn read_all(mut response: reqwest::Response, most: usize) -> std::result::Result<Vec<u8>, Failure> {
    if response.content_length().is_some_and(|l| l > most as u64) {
        return Err(Failure::TooLarge);
    }
    let mut bytes = Vec::new();
    while let Some(part) = response.chunk().await? {
        if bytes.len() + part.len() > most {
            return Err(Failure::TooLarge);
        }
        bytes.extend_from_slice(&part);
    }
    Ok(bytes)
}

pub fn text_of(bytes: Vec<u8>) -> String {
    let text = String::from_utf8(bytes).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
    match text.strip_prefix('\u{feff}') {
        Some(rest) => rest.to_owned(),
        None => text,
    }
}

// Connected services. Messages never contain the address, because it can hold a key.

const SERVICE_BYTES: usize = 32 * 1024 * 1024;
const SERVICE_LIMIT: Duration = Duration::from_secs(20);

/// Returns the status and the answer, which is null if it is empty or cannot be read.
pub async fn ask(http: &Http, service: &str, request: reqwest::RequestBuilder) -> Result<(u16, Value)> {
    ask_where(http, service, request).await.map(|(status, body, _)| (status, body))
}

/// Says also which address the answer came from in the end.
pub async fn ask_where(http: &Http, service: &str, request: reqwest::RequestBuilder) -> Result<(u16, Value, url::Url)> {
    let work = async {
        let response = http.send(request.header("Accept", "application/json")).await?;
        let (status, url) = (response.status().as_u16(), response.url().clone());
        Ok::<_, Failure>((status, read_all(response, SERVICE_BYTES).await?, url))
    };
    match tokio::time::timeout(SERVICE_LIMIT, work).await {
        Ok(Ok((status, bytes, url))) => Ok((status, serde_json::from_slice(&bytes).unwrap_or(Value::Null), url)),
        Ok(Err(Failure::Unreachable)) => Err(Error::temporary(format!("{service} could not be reached."))),
        Ok(Err(Failure::Lost)) => Err(Error::temporary(format!("The connection to {service} was lost."))),
        Ok(Err(Failure::TooLarge)) => Err(Error::new(format!("{service} sent too much."))),
        Ok(Err(Failure::TooSlow)) | Err(_) => Err(Error::temporary(format!("{service} took too long to answer."))),
    }
}

/// For requests where anything but success is a failure.
pub async fn read(http: &Http, service: &str, request: reqwest::RequestBuilder) -> Result<Value> {
    let (status, body) = ask(http, service, request).await?;
    check(service, status)?;
    Ok(body)
}

pub fn check(service: &str, status: u16) -> Result<()> {
    match status {
        200..=299 => Ok(()),
        401 | 403 => Err(Error::new(format!("{service} did not accept your sign-in. Check it on the Account page."))),
        _ => Err(Error { temporary: status == 429 || status >= 500, ..Error::new(format!("{service} answered with error {status}.")) }),
    }
}

/// Header names are the same in any case.
pub fn header<'a>(headers: &'a BTreeMap<String, String>, name: &str) -> Option<&'a str> {
    headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
}

#[cfg(test)]
pub mod testing {
    use super::*;

    pub fn reply(status: u16, body: impl Into<String>) -> Result<reqwest::Response> {
        reply_with(status, body.into().into_bytes(), &[])
    }

    pub fn reply_with(status: u16, body: impl Into<Vec<u8>>, headers: &[(&str, &str)]) -> Result<reqwest::Response> {
        let mut builder = http::Response::builder().status(status);
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        Ok(builder.body(body.into()).unwrap().into())
    }

    pub fn body(request: &reqwest::Request) -> String {
        request.body().and_then(|b| b.as_bytes()).map(|b| String::from_utf8_lossy(b).into_owned()).unwrap_or_default()
    }

    /// A website that answers by method and path, and remembers what it was asked.
    #[derive(Clone, Default)]
    pub struct Web(Arc<Mutex<(BTreeMap<String, (u16, String)>, Vec<Asked>)>>);

    #[derive(Debug, Clone)]
    pub struct Asked {
        /// Such as "GET /path?query".
        pub what: String,
        pub url: url::Url,
        pub body: String,
        pub token: Option<String>,
    }

    impl Web {
        pub fn set(&self, what: &str, text: &str) {
            self.set_status(what, 200, text);
        }

        pub fn set_status(&self, what: &str, status: u16, text: &str) {
            self.0.hold().0.insert(what.into(), (status, text.into()));
        }

        pub fn asked(&self) -> Vec<Asked> {
            self.0.hold().1.clone()
        }

        pub fn last(&self) -> String {
            self.asked().last().unwrap().what.clone()
        }

        pub fn http(&self) -> Http {
            let me = self.clone();
            Http::fake(move |request| {
                let (method, url) = (request.method().clone(), request.url().clone());
                let token = request.headers().get("authorization").map(|t| t.to_str().unwrap().trim_start_matches("Bearer ").to_owned());
                let what = format!("{method} {}{}", url.path(), url.query().map(|q| format!("?{q}")).unwrap_or_default());
                let mut state = me.0.hold();
                let (status, text) = state.0.get(&format!("{method} {}", url.path())).cloned().unwrap_or((404, String::new()));
                state.1.push(Asked { what, body: body(&request), token, url });
                async move { reply(status, text) }
            })
        }
    }

    /// A folder of its own that goes away with the test.
    pub struct Folder(pub std::path::PathBuf);
    impl Folder {
        pub fn new() -> Self {
            let path = std::env::temp_dir().join(format!("fernlight-test-{}", random_name()));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Folder {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).ok();
        }
    }
    impl std::ops::Deref for Folder {
        type Target = std::path::Path;
        fn deref(&self) -> &std::path::Path {
            &self.0
        }
    }
}
