//! The services of the present profile: those in the account, and those connected in this app. The account's are only read,
//! with an encrypted copy for when its server is away. This app's own stay on this PC and never go to the account.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::time::Instant;

use crate::account::AccountClient;
use crate::collections::MediaCollection;
use crate::storage::SharedVault;
use crate::util::*;

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct ServerLibrary {
    pub id: String,
    pub name: String,
    pub kind: String,
}

impl ServerLibrary {
    pub fn new(id: &str, name: &str, kind: &str) -> Self {
        Self { id: id.into(), name: name.into(), kind: kind.into() }
    }

    pub fn holds(&self, kind: &str) -> bool {
        self.kind == kind || self.kind == "mixed"
    }
}

/// A Jellyfin, Emby or Plex server that the user has connected.
#[derive(Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct MediaServer {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub address: String,
    pub user_id: String,
    pub token: String,
    pub libraries: Vec<ServerLibrary>,
}

// The token must not end up in a log.
impl fmt::Debug for MediaServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.kind, self.id)
    }
}

/// What the user has connected to one profile of the account.
#[derive(Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Connections {
    /// The account and profile this belongs to.
    pub owner: String,
    /// Keys by service: debrid:torbox, debrid:premiumize, debrid:realdebrid, tmdb, mdblist, introdb, animeskip.
    pub keys: BTreeMap<String, String>,
    pub servers: Vec<MediaServer>,
    pub collections: Vec<MediaCollection>,
}

impl fmt::Debug for Connections {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} keys, {} servers", self.keys.len(), self.servers.len())
    }
}

impl Connections {
    pub fn key(&self, service: &str) -> Option<&str> {
        self.keys.get(service).map(String::as_str)
    }
}

/// Asks for the connections of the moment.
pub type GetConnections = Arc<dyn Fn() -> Connections + Send + Sync>;

#[derive(Default)]
struct State {
    stored: Option<Connections>,
    own: BTreeMap<String, Connections>,
    pulled: Option<(String, Instant)>,
    problem: Option<String>,
}

pub struct ConnectionService {
    account: Arc<AccountClient>,
    vault: SharedVault<Connections>,
    own_vault: SharedVault<BTreeMap<String, Connections>>,
    pulling: tokio::sync::Mutex<()>,
    state: Mutex<State>,
    pub changed: Event,
}

const INTERVAL: Duration = Duration::from_secs(5 * 60);

impl ConnectionService {
    pub fn new(account: Arc<AccountClient>, vault: SharedVault<Connections>, own_vault: SharedVault<BTreeMap<String, Connections>>) -> Self {
        let state = State { stored: vault.load(), own: own_vault.load().unwrap_or_default(), ..State::default() };
        Self { account, vault, own_vault, pulling: tokio::sync::Mutex::new(()), state: Mutex::new(state), changed: Event::default() }
    }

    pub fn problem(&self) -> Option<String> {
        self.state.hold().problem.clone()
    }

    /// The account and profile of the moment. Empty without an account.
    pub fn owner(&self) -> String {
        self.account.session().map(|s| format!("{}/{}/{}", s.server.host(), s.user_id, s.profile)).unwrap_or_default()
    }

    /// What the present profile has in the account.
    pub fn from_account(&self) -> Connections {
        let owner = self.owner();
        self.state.hold().stored.clone().filter(|s| s.owner == owner && !owner.is_empty()).unwrap_or_default()
    }

    /// What was connected in this app for the present profile, or without an account.
    pub fn own(&self) -> Connections {
        let owner = self.owner();
        self.state.hold().own.get(&owner).cloned().unwrap_or_default()
    }

    /// Both together. This app's own come first when a service is in both.
    pub fn current(&self) -> Connections {
        let (mut all, own) = (self.from_account(), self.own());
        all.keys.extend(own.keys);
        let servers = own.servers.into_iter().chain(std::mem::take(&mut all.servers));
        all.servers = distinct_by(servers, |s| (s.kind.clone(), s.address.clone()));
        all
    }

    /// Keeps a key on this PC, or forgets it if there is none.
    pub fn set_key(&self, service: &str, key: Option<&str>) -> Result<()> {
        self.change(|own| match key {
            Some(key) => drop(own.keys.insert(service.into(), key.into())),
            None => drop(own.keys.remove(service)),
        })
    }

    pub fn add_servers(&self, servers: Vec<MediaServer>) -> Result<()> {
        self.change(|own| {
            own.servers.retain(|o| servers.iter().all(|s| s.id != o.id));
            own.servers.extend(servers);
        })
    }

    pub fn remove_server(&self, id: &str) -> Result<()> {
        self.change(|own| own.servers.retain(|s| s.id != id))
    }

    fn change(&self, change: impl FnOnce(&mut Connections)) -> Result<()> {
        let owner = self.owner();
        {
            let mut state = self.state.hold();
            let mut next = state.own.clone();
            let own = next.entry(owner.clone()).or_default();
            own.owner = owner;
            change(own);
            self.own_vault.save(Some(&next)).map_err(|_| Error::new("This could not be stored on your PC."))?;
            state.own = next;
        }
        self.changed.raise(&());
        Ok(())
    }

    /// Now means asking even if the last answer is recent.
    pub async fn pull(&self, now: bool) {
        {
            let _one = self.pulling.lock().await;
            if self.account.session().is_none() {
                if self.state.hold().stored.take().is_none() {
                    return;
                }
                self.vault.save(None).ok();
            } else {
                let owner = self.owner();
                {
                    let mut state = self.state.hold();
                    if !now && state.pulled.as_ref().is_some_and(|(o, at)| *o == owner && at.elapsed() < INTERVAL) {
                        return;
                    }
                    state.pulled = Some((owner.clone(), Instant::now()));
                }
                match self.ask(&owner).await {
                    Ok(answer) if self.owner() == owner => {
                        let kept = self.vault.save(Some(&answer));
                        let mut state = self.state.hold();
                        state.stored = Some(answer);
                        state.problem = kept.err().map(|_| "Your connected services could not be stored on this PC.".into());
                    }
                    Ok(_) => return, // The user has switched profiles meanwhile.
                    Err(error) => self.state.hold().problem = Some(error.message),
                }
            }
        }
        self.changed.raise(&());
    }

    async fn ask(&self, owner: &str) -> Result<Connections> {
        let profile = json!({ "p_profile_id": self.account.session().map(|s| s.profile) });
        let keys = read_keys(&self.account.call("sync_pull_provider_credentials", profile.clone()).await?);
        let servers = read_servers(&self.account.call("sync_pull_media_servers", profile.clone()).await?);
        // A server of the user's own may be too old to have collections.
        let collections = match self.account.call("sync_pull_collections", profile).await {
            Ok(answer) => MediaCollection::read(&answer),
            Err(_) => self.from_account().collections,
        };
        Ok(Connections { owner: owner.into(), keys, servers, collections })
    }
}

fn read_keys(answer: &Value) -> BTreeMap<String, String> {
    rows(answer).into_iter().filter_map(|row| {
        let credential = row.at("credential_json");
        let key = credential.text("api_key").or_else(|| credential.text("client_id"))?.trim().to_owned();
        Some((row.text("provider")?.to_lowercase(), key)).filter(|(_, key)| !key.is_empty())
    }).collect()
}

fn read_servers(answer: &Value) -> Vec<MediaServer> {
    rows(answer).first().map_or(&[][..], |r| r.list("servers_json")).iter().filter_map(|server| {
        if server.at("enabled") == &Value::Bool(false) {
            return None;
        }
        let kind = server.text("provider_id")?;
        Some(MediaServer {
            id: server.text("id")?, name: server.text("name").unwrap_or_else(|| kind.clone()), kind: kind.to_lowercase(), token: server.text("token")?,
            address: without_query(&web(&server.text("address")?)?).trim_end_matches('/').into(), user_id: server.text("remote_user_id").unwrap_or_default(),
            libraries: server.list("libraries").iter().filter(|l| l.is("selected")).filter_map(|l| {
                Some(ServerLibrary { id: l.text("id")?, name: l.text("name").unwrap_or_default(), kind: l.text("kind").unwrap_or_default() })
            }).collect(),
        })
    }).collect()
}

#[cfg(test)]
mod tests {
    include!("tests/connections.rs");
}
