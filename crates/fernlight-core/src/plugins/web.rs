use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::redirect::Policy;
use reqwest::{Method, Url};
use serde_json::{Map, Value, json};

use crate::util::*;

/// What a plugin gets for the user's TMDB key. The real one is only put in on the way to TMDB.
pub const KEY_STAND_IN: &str = "tmdb-key-of-the-user";

const MOST_BYTES: usize = 16 * 1024 * 1024;
const MOST_HEADER: usize = 8 * 1024;
const LIMIT: Duration = Duration::from_secs(30);
const BROWSER: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Fernlight/0.4";

/// Web requests of plugins. They may ask any site on the internet but nothing on this PC or the home network, where a router or
/// another program may trust whoever asks.
pub struct PluginWeb {
    following: Http,
    plain: Http,
    tmdb_key: Box<dyn Fn() -> Option<String> + Send + Sync>,
}

impl PluginWeb {
    pub fn new(tmdb_key: impl Fn() -> Option<String> + Send + Sync + 'static) -> Self {
        let follow = Policy::custom(|attempt| {
            if attempt.previous().len() > 10 || !names_public(attempt.url()) { attempt.error("The address is not on the internet.") } else { attempt.follow() }
        });
        Self::with(client(follow), client(Policy::none()), tmdb_key)
    }

    pub(super) fn with(following: Http, plain: Http, tmdb_key: impl Fn() -> Option<String> + Send + Sync + 'static) -> Self {
        Self { following, plain, tmdb_key: Box::new(tmdb_key) }
    }

    pub(super) fn has_key(&self) -> bool {
        (self.tmdb_key)().is_some()
    }

    /// Every answer is described, also a failure, because that is what plugins look at.
    pub(super) async fn fetch(&self, address: &str, method: &str, headers: &str, body_kind: &str, body: &str, follow: bool) -> String {
        match self.try_fetch(address, method, headers, body_kind, body, follow).await {
            Ok(answer) => answer,
            Err(failure) => describe(0, if failure == Failure::TooSlow { "Timeout" } else { "Failed" }, address, "", &[], Map::new()),
        }
    }

    async fn try_fetch(&self, address: &str, method: &str, headers: &str, body_kind: &str, body: &str, follow: bool) -> std::result::Result<String, Failure> {
        let url = web(address).filter(names_public).ok_or(Failure::Unreachable)?;
        let method = Method::from_bytes(if method.is_empty() { "GET" } else { method }.to_uppercase().as_bytes()).map_err(|_| Failure::Unreachable)?;
        let http = if follow { &self.following } else { &self.plain };
        let mut request = http.request(method.clone(), self.with_key(url).as_str());
        let bytes = match body_kind {
            "text" => Some(body.as_bytes().to_vec()),
            "base64" => Some(BASE64_STANDARD.decode(body).map_err(|_| Failure::Unreachable)?),
            _ => None,
        }.filter(|_| method != Method::GET && method != Method::HEAD);
        let headers: Value = serde_json::from_str(headers).unwrap_or_default();
        let headers = headers.as_object().cloned().unwrap_or_default();
        let has = |name: &str| headers.keys().any(|n| n.eq_ignore_ascii_case(name));
        for (name, value) in &headers {
            // The first two follow from the request itself. With the third the answer would arrive in a form that nobody unpacks.
            if ["host", "content-length", "accept-encoding"].contains(&name.to_lowercase().as_str()) {
                continue;
            }
            let value = value.as_str().map_or_else(|| value.to_string(), str::to_owned);
            let pair = (reqwest::header::HeaderName::from_bytes(name.as_bytes()), reqwest::header::HeaderValue::from_bytes(value.as_bytes()));
            if let (Ok(name), Ok(value)) = pair {
                request = request.header(name, value);
            }
        }
        if !has("user-agent") {
            request = request.header("User-Agent", BROWSER);
        }
        if let Some(bytes) = bytes {
            if !has("content-type") {
                request = request.header("Content-Type", "text/plain;charset=UTF-8");
            }
            request = request.body(bytes);
        }
        let response = http.send(request).await?;
        let (status, end) = (response.status(), response.url().clone());
        let mut received = Map::new();
        for name in response.headers().keys() {
            let values: Vec<_> = response.headers().get_all(name).iter().map(|v| String::from_utf8_lossy(v.as_bytes())).collect();
            received.insert(name.as_str().into(), cut(&values.join(", "), MOST_HEADER).into());
        }
        // Some plugins try whether a video is there by asking for it, which is too large to read.
        let content = read_all(response, MOST_BYTES).await?;
        let charset = received.get("content-type").and_then(Value::as_str).and_then(|t| t.to_lowercase().split_once("charset=").map(|(_, c)| c.split(';').next().unwrap_or(c).trim_matches(['"', ' ']).to_owned()));
        let encoding = charset.and_then(|c| encoding_rs::Encoding::for_label(c.as_bytes())).unwrap_or(encoding_rs::UTF_8);
        let text = encoding.decode(&content).0;
        Ok(describe(status.as_u16(), status.canonical_reason().unwrap_or_default(), &self.hide(end), &text, &content, received))
    }

    fn with_key(&self, url: Url) -> Url {
        let to_tmdb = url.scheme() == "https" && url.host_str() == Some("api.themoviedb.org") && url.port().is_none();
        match (self.tmdb_key)().filter(|_| to_tmdb) {
            Some(key) => Url::parse(&url.as_str().replace(KEY_STAND_IN, &escape(&key))).unwrap_or(url),
            None => url,
        }
    }

    fn hide(&self, url: Url) -> String {
        match (self.tmdb_key)() {
            Some(key) => url.as_str().replace(&escape(&key), KEY_STAND_IN),
            None => url.into(),
        }
    }
}

fn describe(status: u16, reason: &str, url: &str, text: &str, bytes: &[u8], headers: Map<String, Value>) -> String {
    json!({
        "ok": (200..300).contains(&status), "status": status, "statusText": reason, "url": url, "body": text, "bodyBase64": BASE64_STANDARD.encode(bytes), "headers": headers,
    }).to_string()
}

/// The parts of an address as JSON, all empty if it is none.
pub(super) fn parse_address(address: &str) -> String {
    let url = Url::parse(address).ok().filter(|u| u.host_str().is_some_and(|h| !h.is_empty()));
    let Some(url) = url else { return json!({ "protocol": "", "host": "", "hostname": "", "port": "", "pathname": "/", "search": "", "hash": "" }).to_string() };
    let (name, port) = (url.host_str().unwrap_or_default(), url.port().map(|p| p.to_string()).unwrap_or_default());
    let marked = |mark: char, part: Option<&str>| part.filter(|p| !p.is_empty()).map(|p| format!("{mark}{p}")).unwrap_or_default();
    json!({
        "protocol": format!("{}:", url.scheme()), "host": if port.is_empty() { name.into() } else { format!("{name}:{port}") }, "hostname": name, "port": port,
        "pathname": url.path(), "search": marked('?', url.query()), "hash": marked('#', url.fragment()),
    }).to_string()
}

fn client(follow: Policy) -> Http {
    // A proxy would look up names itself, past the check below.
    Http::with(Http::builder(Some(LIMIT)).redirect(follow).no_proxy().dns_resolver(Arc::new(OnlyPublic)))
}

/// False if the address names a number that is not on the internet. Names are checked once they are looked up.
fn names_public(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Ipv4(ip)) => is_public(ip.into()),
        Some(url::Host::Ipv6(ip)) => is_public(ip.into()),
        Some(url::Host::Domain(_)) => true,
        None => false,
    }
}

/// Checks the address actually connected to, because any name can point to the home network.
struct OnlyPublic;

impl Resolve for OnlyPublic {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let found: Vec<SocketAddr> = tokio::net::lookup_host((name.as_str(), 0)).await?.filter(|a| is_public(a.ip())).collect();
            if found.is_empty() {
                return Err("The address is not on the internet.".into());
            }
            Ok(Box::new(found.into_iter()) as Addrs)
        })
    }
}

pub(super) fn is_public(address: IpAddr) -> bool {
    match address.to_canonical() {
        IpAddr::V6(ip) => {
            let b = ip.octets();
            let wrapped = |at: usize| is_public(Ipv4Addr::new(b[at], b[at + 1], b[at + 2], b[at + 3]).into());
            // Only 2000::/3 is on the internet. The two forms that wrap an IPv4 address count as that address.
            match b {
                [0x20, 0x02, ..] => wrapped(2),
                [0x00, 0x64, 0xff, 0x9b, 0, 0, 0, 0, 0, 0, 0, 0, ..] => wrapped(12),
                _ => b[0] & 0xe0 == 0x20,
            }
        }
        IpAddr::V4(ip) => !matches!(
            ip.octets(),
            [0 | 10 | 127 | 224.., ..] | [169, 254, ..] | [192, 168, ..] | [192, 0, 0, _] | [198, 18 | 19, ..] | [172, 16..=31, ..] | [100, 64..=127, ..]
        ),
    }
}
