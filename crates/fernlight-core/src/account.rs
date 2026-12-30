//! Signing in to a server that speaks the Nuvio account protocol.

use std::sync::Mutex;
use std::time::Duration;

use chrono::{TimeDelta, Utc};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::fail;
use crate::storage::SharedVault;
use crate::util::*;

/// The key identifies the app, not the user.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct AccountServer {
    pub url: String,
    pub key: String,
    pub link_url: String,
    pub offers_code: bool,
    pub offers_password: bool,
}

const DISCOVERY: &str = "/.well-known/nuvio";

impl AccountServer {
    pub const OFFICIAL: &str = "https://api.nuvio.tv";

    pub fn new(url: &str, key: &str, link_url: &str) -> Self {
        Self { url: url.into(), key: key.trim().into(), link_url: link_url.into(), offers_code: true, offers_password: true }
    }

    pub fn official(key: &str) -> Self {
        Self::new(Self::OFFICIAL, key, "https://nuvio.tv/link")
    }

    pub fn host(&self) -> String {
        host(&self.url)
    }

    /// Asks a self-hosted server to describe itself.
    pub async fn discover(http: &Http, input: &str) -> Result<Self> {
        const NOT_ONE: &str = "That address is not a Nuvio server.";
        const UNKNOWN: &str = "That address is not a Nuvio server this app understands.";
        let text = input.trim();
        let text = if text.contains("://") { text.to_owned() } else { format!("https://{text}") };
        let Some(url) = url::Url::parse(&text).ok().filter(is_acceptable) else {
            fail!("Enter the server's address, starting with https://. Plain http:// only works on your own network.");
        };
        let secure = url.scheme() == "https";
        let mut address = without_query(&url).trim_end_matches('/').to_owned();
        if !address.ends_with(DISCOVERY) {
            address += DISCOVERY;
        }
        let explain = |failure| match failure {
            Failure::TooSlow => Error::temporary("The server took too long to answer."),
            _ => Error::temporary("The server could not be reached."),
        };
        let response = http.send(http.get(&address)).await.map_err(explain)?;
        if !response.status().is_success() {
            fail!("The server answered with error {}.", response.status().as_u16());
        }
        if secure && response.url().scheme() != "https" {
            fail!("The server redirected to an address that is not encrypted.");
        }
        let info: Value = serde_json::from_slice(&read_all(response, 1 << 20).await.map_err(explain)?).map_err(|_| Error::new(NOT_ONE))?;
        let known = info.number("version") == Some(1.0) && info.text("service").is_some_and(|s| s.eq_ignore_ascii_case("nuvio"));
        let key = info.text("publishable_key").filter(|k| !k.trim().is_empty());
        let backend = info.text("backend_url").and_then(|u| url::Url::parse(&u).ok());
        let (true, Some(key), Some(backend)) = (known, key, backend) else { fail!("{UNKNOWN}") };
        if !is_acceptable(&backend) || (secure && backend.scheme() != "https") {
            fail!("The server asks for a connection that is not encrypted.");
        }
        let url = without_query(&backend).trim_end_matches('/').to_owned();
        let can = info.at("capabilities");
        Ok(Self { offers_code: can.is("tv_login"), offers_password: can.is("email_password_auth"), ..Self::new(&url, &key, &format!("{url}/link")) })
    }
}

/// Passwords travel to this address, so unencrypted connections are limited to the local network.
pub fn is_acceptable(url: &url::Url) -> bool {
    if !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    match (url.scheme(), url.host()) {
        ("https", Some(_)) => true,
        ("http", Some(url::Host::Domain(name))) => name.eq_ignore_ascii_case("localhost") || name.to_lowercase().ends_with(".local"),
        ("http", Some(url::Host::Ipv4(ip))) => ip.is_loopback() || ip.is_private(),
        ("http", Some(url::Host::Ipv6(ip))) => ip.is_loopback(),
        _ => false,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct AccountSession {
    pub server: AccountServer,
    pub access_token: String,
    pub refresh_token: String,
    pub expires_at: Time,
    pub user_id: String,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default = "main")]
    pub profile: i32,
    #[serde(default)]
    pub profile_name: String,
    #[serde(default)]
    pub profile_has_pin: bool,
    /// The profile whose add-ons are used, which can be the main one.
    #[serde(default = "main")]
    pub addon_profile: i32,
    /// The same for plugins.
    #[serde(default)]
    pub plugin_profile: Option<i32>,
}

fn main() -> i32 {
    1
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceCode {
    pub code: String,
    pub display_code: String,
    pub url: String,
    pub interval: Duration,
    pub nonce: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Profile {
    pub index: i32,
    pub name: String,
    pub uses_primary_addons: bool,
    pub uses_primary_plugins: bool,
    pub has_pin: bool,
    pub color: Option<String>,
    pub picture: Option<String>,
    pub avatar_id: Option<String>,
}

impl Profile {
    pub fn read(row: &Value) -> Self {
        Self {
            index: row.number("profile_index").map_or(1, |n| n as i32),
            name: row.text("name").unwrap_or_default(),
            uses_primary_addons: row.is("uses_primary_addons"),
            uses_primary_plugins: row.is("uses_primary_plugins"),
            has_pin: row.is("pin_enabled"),
            color: row.text("avatar_color_hex"),
            picture: row.text("avatar_url"),
            avatar_id: row.text("avatar_id"),
        }
    }

    pub fn addon_profile(&self) -> i32 {
        if self.uses_primary_addons { 1 } else { self.index }
    }

    pub fn plugin_profile(&self) -> i32 {
        if self.uses_primary_plugins { 1 } else { self.index }
    }
}

/// Signs in and makes authenticated calls, renewing the session when needed.
pub struct AccountClient {
    http: Http,
    vault: SharedVault<AccountSession>,
    session: Mutex<Option<AccountSession>>,
    renewing: tokio::sync::Mutex<()>,
    /// The server ended the session. Not raised by signing out.
    pub session_lost: Event,
}

const CODE_ATTEMPTS: usize = 120;

impl AccountClient {
    pub fn new(http: Http, vault: SharedVault<AccountSession>) -> Self {
        Self { http, session: Mutex::new(vault.load()), vault, renewing: tokio::sync::Mutex::new(()), session_lost: Event::default() }
    }

    pub fn session(&self) -> Option<AccountSession> {
        self.session.hold().clone()
    }

    fn keep(&self, session: Option<AccountSession>) -> Result<()> {
        self.vault.save(session.as_ref())?;
        *self.session.hold() = session;
        Ok(())
    }

    pub async fn sign_in(&self, server: &AccountServer, email: &str, password: &str) -> Result<()> {
        let body = json!({ "email": email.trim(), "password": password });
        let tokens = self.send(server, Method::POST, "/auth/v1/token?grant_type=password", Some(body), &server.key).await?;
        self.keep(Some(self.read_tokens(server, tokens).await?))
    }

    /// Starts signing in from a browser, so the password is never typed into this app.
    pub async fn start_code(&self, server: &AccountServer) -> Result<DeviceCode> {
        let nonce = uuid::Uuid::new_v4().to_string();
        let arguments = json!({
            "p_device_nonce": nonce, "p_redirect_base_url": server.link_url, "p_device_name": "Fernlight on Windows",
            "p_device_type": "mobile", // The only value the existing apps send.
        });
        let answer = self.call_as(server, &server.key, "start_device_login_session", arguments).await?;
        let row = first(&answer);
        let page = text(row, "verification_uri_complete").and_then(|u| web(&u));
        let (Some(code), Some(user), Some(page)) = (text(row, "device_code"), text(row, "user_code"), page) else {
            fail!("The server did not return a sign-in code.");
        };
        let letters: String = user.to_uppercase().chars().filter(|c| c.is_alphanumeric()).collect();
        let (head, tail) = letters.split_at(cut(&letters, 3).len());
        let seconds = row.at("poll_interval_seconds").as_i64().unwrap_or(3).clamp(2, 10) as u64;
        Ok(DeviceCode {
            code,
            display_code: if tail.is_empty() { letters.clone() } else { format!("{head}-{tail}") },
            url: page.into(),
            interval: Duration::from_secs(seconds),
            nonce,
        })
    }

    /// Waits until the code is approved in the browser, then signs in.
    pub async fn finish_code(&self, server: &AccountServer, code: &DeviceCode) -> Result<()> {
        let mut failures = 0;
        for _ in 0..CODE_ATTEMPTS {
            tokio::time::sleep(code.interval).await;
            let arguments = json!({ "p_code": code.code, "p_device_nonce": code.nonce });
            let status = match self.call_as(server, &server.key, "poll_tv_login_session", arguments).await {
                Ok(answer) => text(first(&answer), "status"),
                Err(_) if failures < 2 => {
                    failures += 1;
                    continue;
                }
                Err(error) => return Err(error),
            };
            failures = 0;
            match status.as_deref() {
                Some("pending") => continue,
                Some("approved") => {}
                _ => break,
            }
            let body = json!({ "code": code.code, "device_nonce": code.nonce });
            let tokens = self.send(server, Method::POST, "/functions/v1/tv-logins-exchange", Some(body), &server.key).await?;
            return self.keep(Some(self.read_tokens(server, tokens).await?));
        }
        fail!("The code expired. Get a new one and try again.")
    }

    pub async fn sign_out(&self) -> Result<()> {
        let Some(session) = self.session() else { return Ok(()) };
        self.keep(None)?;
        // This PC has already forgotten the session, which is what the user asked for.
        self.send(&session.server, Method::POST, "/auth/v1/logout?scope=local", None, &session.access_token).await.ok();
        Ok(())
    }

    pub fn select_profile(&self, profile: &Profile) -> Result<()> {
        let Some(session) = self.session() else { return Ok(()) };
        self.keep(Some(AccountSession {
            profile: profile.index, profile_name: profile.name.clone(), profile_has_pin: profile.has_pin,
            addon_profile: profile.addon_profile(), plugin_profile: Some(profile.plugin_profile()), ..session
        }))
    }

    /// Calls a server procedure as the signed-in user.
    pub async fn call(&self, procedure: &str, arguments: Value) -> Result<Value> {
        self.authorized(Method::POST, &format!("/rest/v1/rpc/{procedure}"), Some(arguments)).await
    }

    pub async fn get(&self, path_and_query: &str) -> Result<Value> {
        self.authorized(Method::GET, path_and_query, None).await
    }

    async fn authorized(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value> {
        let mut session = self.session().ok_or_else(not_signed_in)?;
        if session.expires_at - Utc::now() < TimeDelta::minutes(1) {
            session = self.renew(session).await?;
        }
        match self.send(&session.server, method.clone(), path, body.clone(), &session.access_token).await {
            Err(error) if error.signed_out => {
                session = self.renew(session).await?;
                self.send(&session.server, method, path, body, &session.access_token).await
            }
            answer => answer,
        }
    }

    async fn renew(&self, old: AccountSession) -> Result<AccountSession> {
        let _one = self.renewing.lock().await;
        // Each renewal token works once, so only one caller may use it. The others take its result.
        let current = self.session().filter(|s| s.user_id == old.user_id).ok_or_else(not_signed_in)?;
        if current.access_token != old.access_token {
            return Ok(current);
        }
        let body = json!({ "refresh_token": current.refresh_token });
        let tokens = match self.send(&current.server, Method::POST, "/auth/v1/token?grant_type=refresh_token", Some(body), &current.server.key).await {
            Err(error) if error.signed_out => {
                self.keep(None)?;
                self.session_lost.raise(&());
                return Err(Error::signed_out("Your session has ended. Sign in again."));
            }
            answer => answer?,
        };
        let renewed = self.read_tokens(&current.server, tokens).await?;
        let next = AccountSession { access_token: renewed.access_token, refresh_token: renewed.refresh_token, expires_at: renewed.expires_at, ..current };
        self.keep(Some(next.clone()))?;
        Ok(next)
    }

    async fn call_as(&self, server: &AccountServer, token: &str, procedure: &str, arguments: Value) -> Result<Value> {
        self.send(server, Method::POST, &format!("/rest/v1/rpc/{procedure}"), Some(arguments), token).await
    }

    async fn send(&self, server: &AccountServer, method: Method, path: &str, body: Option<Value>, token: &str) -> Result<Value> {
        let mut request = self.http.request(method, &format!("{}{path}", server.url)).header("apikey", &server.key).bearer_auth(token);
        if let Some(body) = body {
            request = request.json(&body);
        }
        let explain = |failure| match failure {
            Failure::TooSlow => Error::temporary("The account server took too long to answer."),
            _ => Error::temporary("The account server could not be reached."),
        };
        let response = self.http.send(request).await.map_err(explain)?;
        let status = response.status().as_u16();
        let bytes = read_all(response, 64 << 20).await.map_err(explain)?;
        if (200..300).contains(&status) {
            return if bytes.is_empty() { Ok(Value::Null) } else {
                serde_json::from_slice(&bytes).map_err(|_| Error::new("The account server sent something unexpected."))
            };
        }
        let error: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        let code = text(&error, "error_code").or_else(|| text(&error, "code"));
        let message = text(&error, "msg").or_else(|| text(&error, "error_description")).or_else(|| text(&error, "message"));
        let explained = match code.as_deref() {
            Some("invalid_credentials") => "That email and password do not match.".into(),
            Some("email_not_confirmed") => "Confirm your email address first, using the link Nuvio sent you.".into(),
            _ if status == 429 => "Too many attempts. Wait a minute and try again.".into(),
            _ if message.as_deref().is_some_and(|m| contains_ignoring_case(m, "api key")) => "The server did not accept the app key.".into(),
            _ => format!("The account server answered with error {status}.{}", message.map(|m| format!(" {m}")).unwrap_or_default()),
        };
        let rejected = status == 401 || (status == 400 && path.contains("grant_type=refresh_token"));
        Err(Error { signed_out: rejected, ..Error::new(explained) })
    }

    async fn read_tokens(&self, server: &AccountServer, tokens: Value) -> Result<AccountSession> {
        let (Some(access), Some(refresh)) = (text(&tokens, "access_token"), text(&tokens, "refresh_token")) else {
            fail!("The account server did not return a session.");
        };
        let mut user = tokens.at("user").clone();
        if text(&user, "id").is_none() {
            user = self.send(server, Method::GET, "/auth/v1/user", None, &access).await?;
        }
        let seconds = tokens.at("expires_in").as_i64().filter(|&s| s > 0).unwrap_or(3600);
        Ok(AccountSession {
            server: server.clone(),
            access_token: access,
            refresh_token: refresh,
            expires_at: Utc::now() + TimeDelta::seconds(seconds.min(31_536_000)),
            user_id: text(&user, "id").ok_or_else(|| Error::new("The account server did not say who signed in."))?,
            email: text(&user, "email"),
            profile: 1,
            profile_name: String::new(),
            profile_has_pin: false,
            addon_profile: 1,
            plugin_profile: None,
        })
    }
}

fn not_signed_in() -> Error {
    Error::signed_out("You are not signed in.")
}

fn first(answer: &Value) -> &Value {
    match answer {
        Value::Array(list) => list.first().unwrap_or(&Value::Null),
        one => one,
    }
}

/// Only text, where a number would be a mistake.
pub(crate) fn text(row: &Value, name: &str) -> Option<String> {
    row.at(name).as_str().filter(|t| !t.is_empty()).map(str::to_owned)
}

