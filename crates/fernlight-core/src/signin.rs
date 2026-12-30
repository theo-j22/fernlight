//! Connects services from this app. Passwords are only used to sign in and are not kept.

use std::net::IpAddr;
use std::time::Duration;

use futures::future::join_all;
use reqwest::Method;
use serde_json::{Value, json};
use tokio::time::Instant;

use crate::account::is_acceptable;
use crate::connections::MediaServer;
use crate::fail;
use crate::servers::{ServerClient, identify, who};
use crate::util::*;

/// A service that is connected by pasting a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyService {
    pub id: &'static str,
    pub name: &'static str,
    pub usage: &'static str,
    /// Where its user finds the key.
    pub page: &'static str,
}

impl KeyService {
    pub const ALL: [Self; 5] = [
        Self { id: "debrid:torbox", name: "TorBox", usage: "torrents as links", page: "https://torbox.app/settings" },
        Self { id: "debrid:premiumize", name: "Premiumize", usage: "torrents as links", page: "https://www.premiumize.me/account" },
        Self { id: "debrid:realdebrid", name: "Real-Debrid", usage: "torrents as links", page: "https://real-debrid.com/apitoken" },
        Self { id: "tmdb", name: "TMDB", usage: "cast, age ratings, similar titles", page: "https://www.themoviedb.org/settings/api" },
        Self { id: "mdblist", name: "MDBList", usage: "ratings from several sites", page: "https://mdblist.com/preferences/" },
    ];

    /// Asks the service whether it accepts the key.
    pub async fn check(&self, http: &Http, key: &str) -> Result<()> {
        if key.is_empty() || !key.bytes().all(|b| b.is_ascii_graphic()) {
            fail!("Paste the key first. It has no spaces.");
        }
        if self.id == "tmdb" && key.starts_with("eyJ") {
            fail!("That is the Read Access Token. Copy the shorter API Key instead.");
        }
        let request = match self.id {
            "debrid:torbox" => http.get("https://api.torbox.app/v1/api/user/me").bearer_auth(key),
            "debrid:premiumize" => http.get("https://www.premiumize.me/api/account/info").bearer_auth(key),
            "debrid:realdebrid" => http.get("https://api.real-debrid.com/rest/1.0/user").bearer_auth(key),
            "tmdb" => http.get(&format!("https://api.themoviedb.org/3/configuration?api_key={}", escape(key))),
            _ => http.get(&format!("https://api.mdblist.com/imdb/movie/tt0111161/?apikey={}", escape(key))),
        };
        let (status, body) = ask(http, self.name, request).await?;
        // Premiumize reports a wrong key inside an ordinary answer.
        if matches!(status, 401 | 403) || body.text("status").as_deref() == Some("error") {
            fail!("{} did not accept this key.", self.name);
        }
        check(self.name, status)
    }
}

// Jellyfin and Emby

pub async fn sign_in(http: &Http, emby: bool, address: &str, user: &str, password: &str) -> Result<MediaServer> {
    const INFO: &str = "/System/Info/Public";
    let (product, prefix) = if emby { ("Emby", "/emby") } else { ("Jellyfin", "") };
    let text = address.trim().trim_end_matches('/');
    let text = if text.contains("://") { text.to_owned() } else { format!("http://{text}") };
    let Some(url) = web(&text) else { fail!("Enter the address of your {product} server, such as http://192.168.1.20:8096.") };
    if !is_acceptable(&url) {
        fail!("Outside your own network the address has to start with https://, or your password could be read on the way.");
    }
    let found = without_query(&url);
    let found = found.trim_end_matches('/');
    // Emby's addresses are sometimes copied with this part, which the app adds itself.
    let found = if emby && found.to_lowercase().ends_with("/emby") { &found[..found.len() - 5] } else { found };
    let (status, info, end) = ask_where(http, product, http.get(&format!("{found}{prefix}{INFO}"))).await?;
    check(product, status)?;
    // The address may lead to another one, such as from http to https. The password goes straight to the last one.
    let (path, wanted) = (without_query(&end), format!("{prefix}{INFO}"));
    if !path.to_lowercase().ends_with(&wanted.to_lowercase()) || !is_acceptable(&end) {
        fail!("This address leads somewhere else. Enter the address that your {product} server uses itself.");
    }
    let found = &path[..path.len() - wanted.len()];
    let Some(server_id) = info.text("Id") else { fail!("No {product} server answers at this address.") };
    let id = format!("{}-{server_id}", product.to_lowercase());
    let request = http.post(&format!("{found}{prefix}/Users/AuthenticateByName")).json(&json!({ "Username": user.trim(), "Pw": password }))
        .header(if emby { "X-Emby-Authorization" } else { "Authorization" }, who(&id, None));
    let (status, signed) = ask(http, product, request).await?;
    if matches!(status, 401 | 403) {
        fail!("The server did not accept this user name and password.");
    }
    check(product, status)?;
    let (Some(token), Some(user_id)) = (signed.text("AccessToken"), signed.at("User").text("Id")) else { fail!("The server's answer could not be read.") };
    let name = info.text("ServerName").unwrap_or_else(|| host(url.as_str()));
    with_libraries(http, MediaServer { id, kind: product.to_lowercase(), name, address: found.into(), user_id, token, libraries: vec![] }).await
}

async fn with_libraries(http: &Http, server: MediaServer) -> Result<MediaServer> {
    let client = ServerClient::new(server.clone(), http.clone()).ok_or_else(|| Error::new("This kind of server is not known."))?;
    let libraries = client.libraries().await?;
    if libraries.is_empty() {
        fail!("{} shows this user no films or series.", server.name);
    }
    Ok(MediaServer { libraries, ..server })
}

// Plex

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlexCode {
    pub id: String,
    pub code: String,
    pub client: String,
    pub url: String,
    pub lifetime: Duration,
}

const PLEX_INTERVAL: Duration = Duration::from_secs(2);
const REACH: Duration = Duration::from_secs(8);

fn plex(http: &Http, method: Method, url: &str, client: &str, token: Option<&str>) -> reqwest::RequestBuilder {
    identify(http.request(method, url), client, token)
}

/// Starts a sign-in that the user approves on Plex's own page.
pub async fn start_plex(http: &Http) -> Result<PlexCode> {
    let client = format!("fernlight-{}", random_name());
    let body = read(http, "Plex", plex(http, Method::POST, "https://plex.tv/api/v2/pins?strong=true", &client, None)).await?;
    let (Some(id), Some(code)) = (body.text("id"), body.text("code")) else { fail!("Plex did not return a code.") };
    let url = format!("https://app.plex.tv/auth#?clientID={client}&code={}&context%5Bdevice%5D%5Bproduct%5D=Fernlight", escape(&code));
    let lifetime = Duration::from_secs_f64(body.number("expiresIn").unwrap_or(900.0).clamp(60.0, 1800.0));
    Ok(PlexCode { id, code, client, url, lifetime })
}

/// Waits for the approval and returns the servers that answer.
pub async fn finish_plex(http: &Http, code: &PlexCode) -> Result<Vec<MediaServer>> {
    let end = Instant::now() + code.lifetime;
    let token = loop {
        if Instant::now() >= end {
            fail!("The sign-in at Plex took too long. Try again.");
        }
        tokio::time::sleep(PLEX_INTERVAL).await;
        let request = plex(http, Method::GET, &format!("https://plex.tv/api/v2/pins/{}", escape(&code.id)), &code.client, None);
        // A fresh code can be unknown for a moment, so only an answer with a token counts.
        match ask(http, "Plex", request).await {
            Ok((_, body)) => if let Some(token) = body.text("authToken") { break token },
            Err(error) if error.temporary => {}
            Err(error) => return Err(error),
        }
    };
    let get = async |url: &str| read(http, "Plex", plex(http, Method::GET, url, &code.client, Some(&token))).await;
    let user = get("https://plex.tv/api/v2/user").await?.text("id").unwrap_or_default();
    let resources = get("https://clients.plex.tv/api/v2/resources?includeHttps=1&includeRelay=1&includeIPv6=1").await?;
    let known: Vec<_> = resources.as_array().into_iter().flatten().filter(|r| r.text("provides").is_some_and(|p| p.split(',').any(|p| p == "server"))).collect();
    if known.is_empty() {
        fail!("This Plex account has no server.");
    }
    let servers: Vec<_> = join_all(known.into_iter().map(|r| connect(http, r, &user, &token))).await.into_iter().flatten().collect();
    if servers.is_empty() {
        fail!("None of your Plex servers with films or series could be reached. Check that the server is on.");
    }
    Ok(servers)
}

async fn connect(http: &Http, resource: &Value, user: &str, account_token: &str) -> Option<MediaServer> {
    let machine = resource.text("clientIdentifier")?;
    let token = resource.text("accessToken").or_else(|| resource.is("owned").then(|| account_token.to_owned()))?;
    let known = distinct_by(resource.list("connections").iter().flat_map(addresses), |a| a.0.clone());
    let answers = join_all(known.into_iter().map(async |(url, rank)| {
        // Without the token, because the address has not proven yet whose it is.
        let body = tokio::time::timeout(REACH, read(http, "Plex", http.get(&format!("{url}/identity")))).await.ok()?.ok()?;
        (body.at("MediaContainer").text("machineIdentifier").as_ref() == Some(&machine)).then_some((rank, !url.starts_with("https:"), url))
    })).await;
    // An address on the internet also works at home, but not the other way round. Plex's own relay is slow.
    let (.., address) = answers.into_iter().flatten().min_by_key(|a| (a.0, a.1))?;
    let server = MediaServer {
        id: format!("plex-{machine}"), kind: "plex".into(), name: resource.text("name").unwrap_or_else(|| "Plex".into()), address, user_id: user.into(), token, libraries: vec![],
    };
    with_libraries(http, server).await.ok()
}

fn addresses(connection: &Value) -> Vec<(String, u8)> {
    let (local, relay) = (connection.is("local"), connection.is("relay"));
    let rank = if relay { 2 } else if local { 1 } else { 0 };
    let mut found = vec![];
    // Unencrypted only at home, or the token could be read on the way.
    if let Some(listed) = connection.text("uri") && web(&listed).is_some_and(|u| u.scheme() == "https" || local) {
        found.push((listed.trim_end_matches('/').to_owned(), rank));
    }
    // Many routers do not look up the names that Plex gives to addresses at home.
    if let (true, false, Some(Ok(ip)), Some(port)) = (local, relay, connection.text("address").map(|a| a.parse::<IpAddr>()), connection.number("port")) {
        found.push((format!("http://{}", std::net::SocketAddr::new(ip, port as u16)), rank));
    }
    found
}

#[cfg(test)]
mod tests {
    include!("tests/signin.rs");
}
