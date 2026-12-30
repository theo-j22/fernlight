//! What to watch: what was begun, the user's collections, and the catalogues of the add-ons.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use fernlight_core::Result;
use fernlight_core::addons::{CatalogRef, CatalogResult};
use fernlight_core::connections::ServerLibrary;
use fernlight_core::home::{RememberedSlides, arrange, slides};
use fernlight_core::models::{MediaDetails, MediaItem};
use fernlight_core::progress::{ProgressEntry, rules};
use fernlight_core::servers::ServerClient;
use fernlight_core::storage::log;
use fernlight_core::util::Watch;
use fernlight_core::youtube::{YouTubeItem, YouTubeVideo};
use futures::{FutureExt, StreamExt};
use tokio::sync::Semaphore;
use windows_reactor::*;

use crate::actions;
use crate::cards::{Card, Row};
use crate::services::{DATA_FOLDER, now, services, settings};
use crate::shell::{Route, go};
use crate::slideshow::{self, Slideshow};
use crate::ui::*;

/// Home is always the same one, however the user comes to it.
const VISIT: u64 = u64::MAX;
const ITEMS_PER_ROW: usize = 24;
const NEXT_EPISODE_LIMIT: usize = 10;
const TRAKT_AGE: Duration = Duration::from_secs(5 * 60);
const SUGGESTIONS_AGE: Duration = Duration::from_secs(15 * 60);
/// The slideshow does not wait for all rows.
const SLIDE_ROWS: usize = 4;
const SLIDES_WAIT: Duration = Duration::from_secs(3);
/// How far below the window a row begins to load its pictures.
const LOAD_AHEAD: f64 = 600.0;

#[derive(Default)]
struct Data {
    begun: Vec<Card>,
    next: HashMap<String, Option<ProgressEntry>>,
    trakt: Option<(String, Instant)>,
    started: Vec<MediaItem>,
    watchlist: Vec<MediaItem>,
    suggested: Option<(String, Instant)>,
    suggestions: Row,
    servers: String,
    server_rows: Vec<(Arc<ServerClient>, ServerLibrary, Row)>,
    /// What the rows below show. Nothing before the add-ons are read.
    catalogs: Option<String>,
    rows: Vec<(CatalogRef, Row)>,
    /// Counts the times that the rows were loaded anew.
    load: u64,
    welcome: Option<bool>,
    slides: Vec<MediaDetails>,
    remembered: Option<RememberedSlides>,
    slides_for: u64,
    slides_shown: bool,
    /// How far down the user has been.
    reached: f64,
}

thread_local! {
    static HOME: Rc<RefCell<Data>> = Rc::default();
}

pub struct Home {
    data: Rc<RefCell<Data>>,
    scroller: Scroller,
    slots: Arc<Semaphore>,
    jobs: HashMap<String, Job>,
    asking_next: usize,
    new_slides: Vec<MediaDetails>,
    pending_slides: usize,
    slides_due: bool,
    _slides_timer: Option<ComponentTimer>,
    _watches: Vec<Watch>,
}

pub enum HomeMsg {
    Progress,
    Next(String, Option<ProgressEntry>),
    Trakt,
    TraktFound(String, Result<(Vec<MediaItem>, Vec<MediaItem>)>),
    Suggested(String, bool, Result<Option<Vec<YouTubeItem>>>),
    Connected,
    Server(String, usize, Result<Vec<MediaItem>>),
    AskServer(usize),
    Addons,
    Ready,
    Filled(u64, usize, Result<CatalogResult>),
    AskRow(usize),
    SlidesDue,
    Slide(u64, Option<MediaDetails>),
    Reached(f64),
}

impl Component for Home {
    type Input = ();
    type Message = HomeMsg;

    fn create((): &(), context: &ComponentContext<Self>) -> Self {
        let services = services();
        let watch = |event: &fernlight_core::util::Event, message: fn() -> HomeMsg| {
            let done = context.completion();
            event.watch(move |()| {
                done.clone().complete(message());
            })
        };
        let data = HOME.with(Rc::clone);
        let scroller = Scroller::watching(VISIT, {
            let (sender, data) = (context.sender(), data.clone());
            move |now| {
                let reached = now.vertical_offset + now.viewport_height;
                if data.borrow().reached + 200.0 < reached {
                    sender.send(HomeMsg::Reached(reached));
                }
            }
        });
        let mut home = Self {
            data,
            scroller,
            slots: Arc::new(Semaphore::new(6)),
            jobs: HashMap::new(),
            asking_next: 0,
            new_slides: Vec::new(),
            pending_slides: 0,
            slides_due: false,
            _slides_timer: None,
            _watches: vec![
                watch(&services.progress.changed, || HomeMsg::Progress),
                watch(&services.next_hidden, || HomeMsg::Progress),
                watch(&services.connected.changed, || HomeMsg::Connected),
                watch(&services.trakt.changed, || HomeMsg::Trakt),
                watch(&services.addons.changed, || HomeMsg::Addons),
            ],
        };
        home.show_begun(context);
        home.ask_trakt(context);
        home.ask_suggestions(context);
        home.show_servers(context);
        if home.data.borrow().catalogs.is_none() {
            home.show_remembered_slides();
        }
        home.wait_for_addons(context);
        home
    }

    fn update(&mut self, message: HomeMsg, context: &ComponentContext<Self>) {
        match message {
            HomeMsg::Progress => self.show_begun(context),
            HomeMsg::Next(finished, next) => {
                self.jobs.remove(&format!("next {finished}"));
                // Also remembers that there is none, until the app starts again.
                self.data.borrow_mut().next.insert(finished, next);
                self.asking_next = self.asking_next.saturating_sub(1);
                if self.asking_next == 0 {
                    self.show_begun(context);
                }
            }
            HomeMsg::Trakt => self.ask_trakt(context),
            HomeMsg::TraktFound(owner, found) => {
                self.jobs.remove("trakt");
                if owner != services().owner() {
                    return self.ask_trakt(context);
                }
                let mut data = self.data.borrow_mut();
                data.trakt = Some((owner, Instant::now()));
                match found {
                    Ok((started, watchlist)) => {
                        // What this PC knows already is in Continue watching.
                        let here: HashSet<String> = services().progress.continue_watching(false).iter().map(|p| p.item.key()).collect();
                        data.started = started.into_iter().filter(|i| !here.contains(&i.key())).take(ITEMS_PER_ROW * 2).collect();
                        data.watchlist = watchlist.into_iter().take(ITEMS_PER_ROW * 2).collect();
                    }
                    Err(error) => log(error),
                }
            }
            HomeMsg::Suggested(owner, popular, found) => {
                self.jobs.remove("suggested");
                match found {
                    Ok(found) => {
                        let cards = found.unwrap_or_default().into_iter().take(ITEMS_PER_ROW).map(Card::YouTube).collect();
                        let mut data = self.data.borrow_mut();
                        data.suggestions = Row::new(if popular { "Popular on YouTube" } else { "Suggested on YouTube" }, cards, VISIT);
                        data.suggested = Some((owner, Instant::now()));
                    }
                    Err(error) => log(error), // Tries again the next time Home opens.
                }
            }
            HomeMsg::Connected => {
                self.ask_trakt(context);
                self.show_servers(context);
            }
            HomeMsg::Server(signature, at, found) => {
                self.jobs.remove(&format!("server {at}"));
                let mut data = self.data.borrow_mut();
                if data.servers != signature {
                    return;
                }
                let (_, library, row) = &mut data.server_rows[at];
                *row = match found {
                    Ok(items) => Row::new(&row.title, items.into_iter().map(Card::Title).collect(), VISIT),
                    Err(error) => Row {
                        message: Some(error.message),
                        retry: Some(context.callback(move |()| HomeMsg::AskServer(at))),
                        ..Row::new(&format!("New in {}", library.name), Vec::new(), VISIT)
                    },
                }
                .from_source(row.source.clone());
            }
            HomeMsg::AskServer(at) => self.ask_server(at, context),
            HomeMsg::Addons => self.wait_for_addons(context),
            HomeMsg::Ready => self.show_rows(context),
            HomeMsg::Filled(load, at, page) => {
                self.jobs.remove(&format!("row {load} {at}"));
                self.fill(load, at, page, context);
                self.choose_slides(context);
            }
            HomeMsg::AskRow(at) => {
                let load = self.data.borrow().load;
                self.data.borrow_mut().rows[at].1.loading = true;
                self.ask_row(load, at, context);
            }
            HomeMsg::SlidesDue => {
                self.slides_due = true;
                self.choose_slides(context);
            }
            HomeMsg::Slide(load, slide) => self.add_slide(load, slide),
            HomeMsg::Reached(at) => self.data.borrow_mut().reached = at,
        }
    }

    fn view(&self, (): &(), context: &mut ViewContext<Self>) -> View {
        let look = context.use_context(&LOOK);
        let settings = settings();
        let data = self.data.borrow();
        let mut parts = Parts::new();
        let mut top = 24.0;
        if settings.show_slides && data.slides_shown {
            // Reaches to the edge, unlike the rows.
            top += slideshow::height(&look);
            parts.add("slides", Border::new().margin(Thickness::new(0.0, -24.0, 0.0, 12.0)).content(View::component::<Slideshow>(Rc::new(data.slides.clone()))));
        }
        let limit = data.reached.max(look.height) + LOAD_AHEAD;
        let mut add = |parts: &mut Parts, key: String, mut row: Row| {
            row.far = top > limit;
            top += row.height(&look);
            parts.add(key, row.view());
        };
        if settings.show_continue && !data.begun.is_empty() {
            add(&mut parts, "begun".into(), Row::new("Continue watching", data.begun.clone(), VISIT));
        }
        for (key, name, items) in [("started", "Continue from Trakt", &data.started), ("watchlist", "Watchlist", &data.watchlist)] {
            if !items.is_empty() {
                add(&mut parts, key.into(), Row::new(name, items.iter().cloned().map(Card::Title).collect(), VISIT).from_source(Some("Trakt".into())));
            }
        }
        if settings.unify_youtube && !data.suggestions.items.is_empty() {
            add(&mut parts, "suggested".into(), data.suggestions.clone());
        }
        let mut collections = services().connected.current().collections;
        collections.sort_by_key(|c| !c.pin_to_top);
        for collection in collections.iter().filter(|c| !c.folders.is_empty()) {
            let folders = collection.folders.iter().cloned().map(Card::Folder).collect();
            add(&mut parts, format!("collection {}", collection.id), Row::new(&collection.title, folders, VISIT));
        }
        for (server, library, row) in data.server_rows.iter().filter(|(_, _, row)| row.loading || row.message.is_some() || !row.items.is_empty()) {
            add(&mut parts, format!("server {} {}", server.server.id, library.id), row.clone());
        }
        if data.catalogs.is_none() {
            parts.add("waiting", Border::new().margin(Thickness::new(30.0, 0.0, 0.0, 0.0)).content(skeleton(Shapes::Rows)));
        }
        for (at, (_, row)) in data.rows.iter().enumerate() {
            add(&mut parts, format!("row {} {at}", data.load), row.clone());
        }
        if let Some(none) = data.welcome {
            let (heading, text) = if none {
                ("Bring your own sources", "Fernlight has no content of its own. Install an add-on by pasting its address, and its catalogues appear here.")
            } else {
                ("No catalogues to show", "Your add-ons are turned off, could not be reached, or do not offer any catalogues.")
            };
            let mut welcome = Parts::new();
            let centre = HorizontalAlignment::Center;
            welcome
                .add("heading", title(heading).horizontal_alignment(centre).text_alignment(TextAlignment::Center))
                .add("text", body(text).horizontal_alignment(centre).text_alignment(TextAlignment::Center))
                .add("go", accent_button("Go to Add-ons", || go(Route::Addons)).horizontal_alignment(centre));
            parts.add("welcome", welcome.stack(12.0).max_width(460.0).margin(Thickness::xy(24.0, 96.0)).horizontal_alignment(centre));
        }
        self.scroller.view(Border::new().padding(Thickness::new(0.0, 24.0, 0.0, 36.0)).content(parts.stack(0.0))).into()
    }
}

impl Row {
    fn from_source(self, source: Option<String>) -> Self {
        Self { source, ..self }
    }
}

impl Home {
    // What was begun

    fn show_begun(&mut self, context: &ComponentContext<Self>) {
        let settings = settings();
        let mut entries = services().continue_watching();
        if settings.show_next {
            entries.extend(self.next_episodes(&settings.hidden_next, context));
        }
        entries.sort_by_key(|p| std::cmp::Reverse(p.updated_at));
        self.data.borrow_mut().begun = entries.into_iter().map(Card::Progress).collect();
    }

    /// The next episodes that are known. Asks the add-ons about the others, and then shows the row again.
    fn next_episodes(&mut self, hidden: &[String], context: &ComponentContext<Self>) -> Vec<ProgressEntry> {
        let name = |p: &ProgressEntry| format!("{} {}", p.key(), p.updated_at);
        let mut finished = rules::finished_series(&services().progress.all());
        finished.truncate(NEXT_EPISODE_LIMIT);
        if self.asking_next == 0 {
            for done in finished.iter().filter(|p| !self.data.borrow().next.contains_key(&name(p))) {
                let (key, done) = (name(done), done.clone());
                self.asking_next += 1;
                self.jobs.insert(
                    format!("next {key}"),
                    work(context, async move {
                        let details = actions::find(&done.item).await;
                        let episodes = details.map(|d| d.episodes).unwrap_or_default();
                        HomeMsg::Next(key, rules::up_next(&done, &episodes, &services().progress.of(&done.item), now()))
                    }),
                );
            }
        }
        let data = self.data.borrow();
        finished.iter().filter_map(|p| data.next.get(&name(p)).cloned().flatten()).filter(|n| !hidden.contains(&n.key())).collect()
    }

    /// What was begun on other devices, and the watchlist. Asks Trakt again after some minutes.
    fn ask_trakt(&mut self, context: &ComponentContext<Self>) {
        let owner = services().owner();
        let mut data = self.data.borrow_mut();
        let same = data.trakt.as_ref().is_some_and(|(o, _)| *o == owner);
        if !services().trakt.is_connected() || !same {
            (data.trakt, data.started, data.watchlist) = (None, Vec::new(), Vec::new());
        }
        if !services().trakt.is_connected() || self.jobs.contains_key("trakt") || data.trakt.as_ref().is_some_and(|(_, at)| at.elapsed() < TRAKT_AGE) {
            return;
        }
        drop(data);
        let job = work(context, async move {
            let trakt = &services().trakt;
            HomeMsg::TraktFound(owner, futures::try_join!(trakt.started(), trakt.watchlist()))
        });
        self.jobs.insert("trakt".into(), job);
    }

    /// What YouTube suggests, if the user wants it together with everything else.
    fn ask_suggestions(&mut self, context: &ComponentContext<Self>) {
        let owner = services().owner();
        let mut data = self.data.borrow_mut();
        if !settings().unify_youtube {
            data.suggested = None;
            return;
        }
        if data.suggested.as_ref().is_some_and(|(o, at)| *o == owner && at.elapsed() < SUGGESTIONS_AGE) {
            return;
        }
        let history: Vec<YouTubeVideo> = services().progress.youtube_history().iter().map(YouTubeVideo::from_progress).collect();
        let job = work(context, async move {
            let popular = history.is_empty();
            let found = services().youtube_suggestions.after(history).next().await;
            HomeMsg::Suggested(owner, popular, found)
        });
        self.jobs.insert("suggested".into(), job);
    }

    // The user's own servers

    /// One row for each library: what was added last, described by the add-ons.
    fn show_servers(&mut self, context: &ComponentContext<Self>) {
        let mut libraries = Vec::new();
        if settings().server_rows {
            for server in services().servers().into_iter().map(Arc::new) {
                let known = server.server.libraries.clone();
                libraries.extend(known.into_iter().filter(|l| matches!(l.kind.as_str(), "movie" | "series" | "mixed")).map(|l| (server.clone(), l)));
            }
        }
        let signature = libraries.iter().map(|(s, l)| format!("{} {}", s.server.id, l.id)).collect::<Vec<_>>().join("\n");
        let changed = self.data.borrow().servers != signature;
        if changed {
            let rows = libraries.into_iter().map(|(server, library)| {
                let row = Row { loading: true, ..Row::new(&format!("New in {}", library.name), Vec::new(), VISIT) }.from_source(Some(server.server.name.clone()));
                (server, library, row)
            });
            let mut data = self.data.borrow_mut();
            data.server_rows = rows.collect();
            data.servers = signature;
        }
        let waiting: Vec<usize> = self.data.borrow().server_rows.iter().enumerate().filter(|(_, (_, _, row))| row.loading).map(|(at, _)| at).collect();
        for at in waiting {
            self.ask_server(at, context);
        }
    }

    fn ask_server(&mut self, at: usize, context: &ComponentContext<Self>) {
        let mut data = self.data.borrow_mut();
        let signature = data.servers.clone();
        let Some((server, library, row)) = data.server_rows.get_mut(at) else { return };
        (row.loading, row.message) = (true, None);
        let (server, library) = (server.clone(), library.clone());
        let job = work(context, async move {
            let found = within(Duration::from_secs(40), async {
                services().addons.ensure_loaded().await;
                let latest = server.latest(&library, ITEMS_PER_ROW).await?;
                let asks: Vec<futures::future::BoxFuture<'static, Option<MediaItem>>> = latest
                    .into_iter()
                    .map(|(kind, imdb)| async move { services().addons.details(&MediaItem::new(&imdb, kind, "")).await.ok().flatten().map(|d| d.item) }.boxed())
                    .collect();
                let known = futures::stream::iter(asks)
                    .buffered(6)
                    .filter_map(|item| async { item });
                Ok(known.collect().await)
            })
            .await;
            let late = || Err(fernlight_core::Error::new(format!("{} took too long to answer.", server.server.name)));
            HomeMsg::Server(signature, at, found.unwrap_or_else(late))
        });
        self.jobs.insert(format!("server {at}"), job);
    }

    // The catalogues of the add-ons

    fn wait_for_addons(&mut self, context: &ComponentContext<Self>) {
        let job = work(context, async {
            services().addons.ensure_loaded().await;
            HomeMsg::Ready
        });
        self.jobs.insert("addons".into(), job);
    }

    fn show_rows(&mut self, context: &ComponentContext<Self>) {
        let addons = &services().addons;
        let catalogs = addons.home_catalogs();
        let welcome = catalogs.is_empty().then(|| addons.all().is_empty());
        let rows: Vec<_> = arrange(catalogs, &settings().home_rows).into_iter().filter(|(_, row)| !row.hidden).collect();

        // Coming back to Home, or an unrelated add-on change, keeps the rows that are already there.
        let signature =
            rows.iter().map(|(c, row)| format!("{} {} {} {}", c.addon.manifest_url, c.catalog.kind, c.catalog.id, row.name)).collect::<Vec<_>>().join("\n");
        let mut data = self.data.borrow_mut();
        data.welcome = welcome;
        if data.catalogs.as_ref() != Some(&signature) {
            data.load += 1;
            data.slides_shown = !rows.is_empty() || data.remembered.is_some();
            if data.remembered.as_ref().is_none_or(|early| early.owner != services().owner() || early.rows != signature) {
                data.remembered = None;
                data.slides.clear();
            }
            data.rows = rows
                .into_iter()
                .map(|(catalog, row)| {
                    let name = if row.name.is_empty() { catalog.title() } else { row.name };
                    let shown = Row { loading: true, catalog: Some(catalog.clone()), ..Row::new(&name, Vec::new(), VISIT) }.from_source(Some(catalog.addon.display_name()));
                    (catalog, shown)
                })
                .collect();
            data.catalogs = Some(signature);
            self.slides_due = false;
            self._slides_timer = Some(context.set_timeout(SLIDES_WAIT, HomeMsg::SlidesDue));
        }
        let load = data.load;
        let waiting: Vec<usize> = data.rows.iter().enumerate().filter(|(_, (_, row))| row.loading).map(|(at, _)| at).collect();
        drop(data);
        for at in waiting {
            self.ask_row(load, at, context);
        }
        self.choose_slides(context);
    }

    fn ask_row(&mut self, load: u64, at: usize, context: &ComponentContext<Self>) {
        let name = format!("row {load} {at}");
        if self.jobs.contains_key(&name) {
            return;
        }
        let (slots, catalog) = (self.slots.clone(), self.data.borrow().rows[at].0.clone());
        let job = work(context, async move {
            let _slot = slots.acquire().await;
            HomeMsg::Filled(load, at, services().addons.client.catalog(&catalog, 0, None, None).await)
        });
        self.jobs.insert(name, job);
    }

    fn fill(&mut self, load: u64, at: usize, page: Result<CatalogResult>, context: &ComponentContext<Self>) {
        let mut data = self.data.borrow_mut();
        if load != data.load {
            return;
        }
        let row = &mut data.rows[at].1;
        let filled = match page {
            Ok(page) if page.items.is_empty() => Row { message: Some("Nothing here right now.".into()), ..Row::new(&row.title, Vec::new(), VISIT) },
            Ok(page) => Row::new(&row.title, page.items.into_iter().take(ITEMS_PER_ROW).map(Card::Title).collect(), VISIT),
            Err(error) => {
                Row { message: Some(error.message), retry: Some(context.callback(move |()| HomeMsg::AskRow(at))), ..Row::new(&row.title, Vec::new(), VISIT) }
            }
        };
        *row = Row { source: row.source.clone(), catalog: row.catalog.clone(), ..filled };
    }

    // The slideshow

    /// The add-ons can take seconds to answer, so Home begins with slides from the last start.
    fn show_remembered_slides(&mut self) {
        let mut data = self.data.borrow_mut();
        data.slides_shown = settings().show_slides;
        if !data.slides_shown || data.remembered.is_some() {
            return;
        }
        let stored = RememberedSlides::file(&DATA_FOLDER).load();
        if !stored.slides.is_empty() && stored.owner == services().owner() {
            data.slides = stored.slides.clone();
            data.remembered = Some(stored);
        }
    }

    /// Picks some titles of the rows, and asks the add-ons for their large pictures.
    fn choose_slides(&mut self, context: &ComponentContext<Self>) {
        let mut data = self.data.borrow_mut();
        if !settings().show_slides {
            (data.slides_for, data.remembered, data.slides_shown) = (0, None, false);
            data.slides.clear();
            return;
        }
        let load = data.load;
        let ready = self.slides_due || data.rows.iter().take(SLIDE_ROWS).all(|(_, row)| !row.loading);
        let nothing_yet = data.rows.iter().all(|(_, row)| row.items.is_empty()) && data.rows.iter().any(|(_, row)| row.loading);
        if load == data.slides_for || load == 0 || !ready || nothing_yet {
            return;
        }
        data.slides_for = load;
        let titles = data.rows.iter().map(|(_, row)| row.items.iter().filter_map(|c| if let Card::Title(item) = c { Some(item.clone()) } else { None }).collect());
        let chosen = slides::pick(titles.collect(), &mut rand::rng());
        // Those from the last start stay for this one. The new ones are for the next.
        if data.remembered.is_none() {
            data.slides_shown = !chosen.is_empty();
        }
        self.new_slides.clear();
        self.pending_slides = chosen.len();
        for (at, item) in chosen.into_iter().enumerate() {
            let job = work(context, async move {
                let details = within(Duration::from_secs(10), services().addons.details(&item)).await.and_then(Result::ok).flatten();
                HomeMsg::Slide(load, slides::complete(&item, details))
            });
            self.jobs.insert(format!("slide {at}"), job);
        }
    }

    fn add_slide(&mut self, load: u64, slide: Option<MediaDetails>) {
        let mut data = self.data.borrow_mut();
        if load != data.load || self.pending_slides == 0 {
            return;
        }
        self.pending_slides -= 1;
        let for_later = data.remembered.is_some();
        if let Some(slide) = slide.filter(|_| self.new_slides.len() < slides::COUNT) {
            self.new_slides.push(slide);
            if !for_later {
                data.slides.clone_from(&self.new_slides);
            }
        }
        if self.pending_slides > 0 {
            return;
        }
        if self.new_slides.is_empty() {
            if !for_later {
                data.slides_shown = false;
            }
            return;
        }
        let rows = data.catalogs.clone().unwrap_or_default();
        RememberedSlides::file(&DATA_FOLDER).save_or_log(&RememberedSlides::of(&services().owner(), &rows, &self.new_slides));
        slideshow::prepare(&self.new_slides[0]);
    }
}
