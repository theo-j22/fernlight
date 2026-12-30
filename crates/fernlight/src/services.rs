//! Everything the windows share, put together once at the start.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::Duration;

use chrono::{TimeDelta, Utc};
use fernlight_core::account::AccountClient;
use fernlight_core::addons::{AddonClient, AddonStore, SourceProvider};
use fernlight_core::calendar::EpisodeCalendar;
use fernlight_core::connections::{ConnectionService, GetConnections};
use fernlight_core::debrid::SourceResolver;
use fernlight_core::downloads::{self, Download, DownloadHelp, DownloadManager};
use fernlight_core::extras::Tmdb;
use fernlight_core::images::ImageCache;
use fernlight_core::lists;
use fernlight_core::models::{MediaItem, SubtitleTrack};
use fernlight_core::plugins::{PluginRuntime, PluginStore, PluginWeb};
use fernlight_core::progress::{ProgressEntry, ProgressStore};
use fernlight_core::servers::ServerClient;
use fernlight_core::sources::SourceMemory;
use fernlight_core::storage::{LOG, LibraryStore, Settings, SettingsStore};
use fernlight_core::sync::SyncService;
use fernlight_core::torrents::TorrentVideo;
use fernlight_core::trakt::TraktClient;
use fernlight_core::upcoming::UpcomingEpisodes;
use fernlight_core::util::{Event, Http, Locked, Time, region, spawn};
use fernlight_core::youtube::{YouTube, YouTubeFollows, YouTubeSuggestions};

use crate::vault::vault;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Where the app keeps its files. FERNLIGHT_DATA names another folder, so that a test does not touch the user's own data.
pub static DATA_FOLDER: LazyLock<PathBuf> = LazyLock::new(|| match test_folder() {
    Some(other) => other,
    None => PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join("Fernlight-Rust"),
});

/// Set while the app is only being tried out. It then leaves the rest of Windows alone.
pub fn test_folder() -> Option<PathBuf> {
    std::env::var_os("FERNLIGHT_DATA").filter(|f| !f.is_empty()).map(PathBuf::from)
}

pub fn log_file() -> PathBuf {
    DATA_FOLDER.join("fernlight.log")
}

/// Holds a torrent's video while it plays.
pub fn torrent_folder() -> PathBuf {
    DATA_FOLDER.join("torrents")
}

/// Holds the captions of a YouTube video while it plays.
pub fn caption_folder() -> PathBuf {
    DATA_FOLDER.join("captions")
}

pub struct Services {
    pub addons: Arc<AddonStore>,
    pub library: Arc<LibraryStore>,
    pub progress: Arc<ProgressStore>,
    pub settings: Arc<SettingsStore>,
    pub sources: SourceMemory,
    pub images: ImageCache,
    /// Talks to TVs on the home network.
    pub cast_http: Http,
    /// Carries video, for as long as it lasts.
    pub stream_http: Http,
    pub account_http: Http,
    /// Talks to connected services such as debrid and media servers.
    pub service_http: Http,
    pub account: Arc<AccountClient>,
    pub sync: Arc<SyncService>,
    pub connected: Arc<ConnectionService>,
    pub connections: GetConnections,
    pub resolver: Arc<SourceResolver>,
    pub tmdb: Arc<Tmdb>,
    pub trakt: Arc<TraktClient>,
    pub upcoming: UpcomingEpisodes,
    pub calendar: EpisodeCalendar,
    pub plugins: Arc<PluginStore>,
    pub youtube: Arc<YouTube>,
    pub youtube_suggestions: Arc<YouTubeSuggestions>,
    pub youtube_follows: YouTubeFollows,
    pub downloads: Arc<DownloadManager>,
    /// The user has removed a next episode from Continue watching.
    pub next_hidden: Event,
    /// A title was marked as watched or not, so that its cards can show it.
    pub marked: Event,
}

static SERVICES: OnceLock<Services> = OnceLock::new();

pub fn services() -> &'static Services {
    SERVICES.get_or_init(create)
}

/// The settings as they are now.
pub fn settings() -> Arc<Settings> {
    services().settings.get()
}

pub fn write_log(text: &str) {
    static GATE: Mutex<()> = Mutex::new(());
    let _gate = GATE.hold();
    std::fs::create_dir_all(&*DATA_FOLDER).ok();
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(log_file()) {
        use std::io::Write;
        writeln!(file, "{} {text}", chrono::Local::now().to_rfc3339()).ok();
    }
}

fn create() -> Services {
    LOG.set(Box::new(write_log)).ok();
    let folder = &*DATA_FOLDER;
    let addons = AddonStore::new(folder, Arc::new(AddonClient::new(AddonClient::http())));
    let library = Arc::new(LibraryStore::new(folder));
    let progress = Arc::new(ProgressStore::new(folder));
    let settings = Arc::new(SettingsStore::new(folder));
    let service_http = Http::new(Some(Duration::from_secs(100)));
    let account_http = AddonClient::http();
    let account = Arc::new(AccountClient::new(account_http.clone(), vault(folder.join("session.bin"))));
    let sync = SyncService::new(folder, account.clone(), library.clone(), progress.clone(), addons.clone());
    let connected = Arc::new(ConnectionService::new(account.clone(), vault(folder.join("connected.bin")), vault(folder.join("services.bin"))));
    let connections: GetConnections = {
        let connected = connected.clone();
        Arc::new(move || connected.current())
    };
    let resolver = {
        let (torrents, debrid) = (settings.clone(), settings.clone());
        Arc::new(SourceResolver::new(service_http.clone(), connections.clone(), move || torrents.get().allow_torrents, move || debrid.get().use_debrid))
    };
    let tmdb = Tmdb::new(service_http.clone(), connections.clone());
    let owner = {
        let connected = connected.clone();
        move || connected.owner()
    };
    let trakt = TraktClient::new(service_http.clone(), vault(folder.join("trakt.bin")), owner.clone());
    let calendar = {
        let addons = addons.clone();
        EpisodeCalendar::new(move |item| {
            let addons = addons.clone();
            Box::pin(async move { addons.details(&item).await })
        })
    };
    let plugin_web = {
        let connections = connections.clone();
        PluginWeb::new(move || connections().key("tmdb").map(str::to_owned))
    };
    let find_tmdb = {
        let (connections, tmdb, addons) = (connections.clone(), tmdb.clone(), addons.clone());
        move |item: MediaItem| -> futures::future::BoxFuture<'static, Option<String>> {
            let (known, tmdb, addons) = (connections().key("tmdb").is_some(), tmdb.clone(), addons.clone());
            // From TMDB if it is connected, or else from an add-on that says it.
            Box::pin(async move {
                if known && let Some(id) = tmdb.find_id(&item).await {
                    return Some(id);
                }
                addons.details(&item).await.ok().flatten().and_then(|d| d.tmdb_id)
            })
        }
    };
    let plugins = Arc::new(PluginStore::new(folder, account_http.clone(), account.clone(), PluginRuntime::new(plugin_web), owner.clone(), find_tmdb));

    addons.set_own_sources({
        let (connections, http) = (connections.clone(), service_http.clone());
        move |target| {
            let servers = connections().servers.into_iter().filter_map(|s| ServerClient::new(s, http.clone()));
            servers
                .filter(|s| s.can_have(&target.item.kind))
                .map(|server| {
                    let (server, target) = (Arc::new(server), target.clone());
                    SourceProvider::new(server.server.name.clone(), move || {
                        let (server, target) = (server.clone(), target.clone());
                        async move { server.find(&target).await }
                    })
                })
                .collect()
        }
    });
    addons.set_plugin_sources({
        let plugins = plugins.clone();
        move |target| plugins.sources_for(target)
    });
    addons.set_checker({
        let resolver = resolver.clone();
        move |sources| {
            let resolver = resolver.clone();
            Box::pin(async move { resolver.mark(sources).await })
        }
    });
    sync.changed.listen({
        let (connected, plugins) = (connected.clone(), plugins.clone());
        move |()| {
            let (connected, plugins) = (connected.clone(), plugins.clone());
            spawn(async move { connected.pull(false).await });
            spawn(async move { plugins.refresh(false).await });
        }
    });
    library.edited.listen(|(entry, added)| {
        if *added && entry.status.is_none() {
            spawn(place_in_list(entry.item.clone()));
        }
    });
    progress.recorded.listen(|entry| {
        spawn(place_in_list(entry.item.clone()));
    });

    let stream_http = Http::new(None);
    let downloads = {
        let mut help = DownloadHelp::new(|| download_folder(&self::settings()));
        help.resolve = {
            let resolver = resolver.clone();
            Box::new(move |source, episode| {
                let resolver = resolver.clone();
                Box::pin(async move { resolver.resolve(source, episode.as_ref()).await })
            })
        };
        help.subtitles = Box::new(|download| Box::pin(find_subtitles(download)));
        DownloadManager::new(folder, stream_http.clone(), help)
    };
    let youtube_http = YouTube::http();
    let images = ImageCache::new(folder.join("images"), Http::new(Some(Duration::from_secs(30))));
    spawn(async {
        tokio::task::spawn_blocking(|| {
            services().images.trim();
            TorrentVideo::clean_up(&torrent_folder());
        })
        .await
    });
    Services {
        upcoming: UpcomingEpisodes::new(service_http.clone(), tmdb.clone(), trakt.clone()),
        sources: SourceMemory::new(folder),
        cast_http: Http::new(Some(Duration::from_secs(8))),
        youtube: YouTube::new(youtube_http.clone()),
        youtube_suggestions: YouTubeSuggestions::new(youtube_http, region()),
        youtube_follows: YouTubeFollows::new(folder, owner),
        next_hidden: Event::default(),
        marked: Event::default(),
        addons,
        library,
        progress,
        settings,
        images,
        stream_http,
        account_http,
        service_http,
        account,
        sync,
        connected,
        connections,
        resolver,
        tmdb,
        trakt,
        calendar,
        plugins,
        downloads,
    }
}

async fn find_subtitles(download: Download) -> Vec<SubtitleTrack> {
    let services = services();
    services.addons.ensure_loaded().await;
    let found = services.addons.subtitles(&download.item.kind, &download.video_id).await;
    downloads::choose_subtitles(&download.source.subtitles, &found, &settings().subtitle_language)
}

pub fn download_folder(settings: &Settings) -> PathBuf {
    if !settings.download_folder.is_empty() {
        return PathBuf::from(&settings.download_folder);
    }
    crate::native::videos_folder().join("Fernlight")
}

/// Moves a title of the library to the list it belongs in now that something was watched.
async fn place_in_list(item: MediaItem) {
    static PLACING: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);
    let services = services();
    if !services.library.contains(&item) || !PLACING.hold().insert(item.key()) {
        return;
    }
    // Marking a season comes as many changes at once.
    tokio::time::sleep(Duration::from_millis(500)).await;
    PLACING.hold().remove(&item.key());

    let progress = services.progress.of(&item);
    let mut all = false;
    if item.is_series() && progress.iter().max_by_key(|p| p.updated_at).is_some_and(|p| p.completed) {
        let details = tokio::time::timeout(Duration::from_secs(15), async {
            services.addons.ensure_loaded().await;
            services.addons.details(&item).await
        });
        if let Ok(Ok(details)) = details.await {
            all = lists::all_watched(&details.map(|d| d.episodes).unwrap_or_default(), &progress, Utc::now());
        }
    }
    if let Some(entry) = services.library.find(&item)
        && let Some((status, at)) = lists::list_after(&entry, &progress, all)
    {
        services.library.set_status(&entry.item, status, at);
    }
}

impl Services {
    /// What was begun and not finished, with YouTube if the user wants it together.
    pub fn continue_watching(&self) -> Vec<ProgressEntry> {
        self.progress.continue_watching(self.settings.get().unify_youtube)
    }

    pub fn hide_next(&self, next: &ProgressEntry) {
        self.settings.update(|s| {
            s.hidden_next.insert(0, next.key());
            s.hidden_next.truncate(200);
        });
        self.next_hidden.raise(&());
    }

    /// Whose downloads are shown: every profile has its own.
    pub fn owner(&self) -> String {
        self.connected.owner()
    }

    pub fn servers(&self) -> Vec<ServerClient> {
        self.connected.current().servers.into_iter().filter_map(|s| ServerClient::new(s, self.service_http.clone())).collect()
    }

    /// The source that was used for this video before, if the user wants it again.
    pub fn remembered(&self, target: &fernlight_core::progress::PlaybackTarget) -> Option<fernlight_core::models::StreamSource> {
        let hours = self.settings.get().reuse_hours;
        (hours > 0).then(|| self.sources.find(target, TimeDelta::hours(hours.into()), now())).flatten()
    }
}

pub fn now() -> Time {
    Utc::now()
}

