//! What the add-ons and YouTube find.

use std::cell::RefCell;
use std::rc::Rc;

use fernlight_core::Result;
use fernlight_core::addons::CatalogResult;
use fernlight_core::storage::log;
use fernlight_core::youtube::{YouTubeItem, YouTubeKind};
use futures::StreamExt;
use windows_reactor::*;

use crate::cards::{Card, Row};
use crate::paged::{Answer, Paged, youtube_grid, youtube_loader};
use crate::services::{services, settings};
use crate::ui::*;

const ALL: usize = 0;
const YOUTUBE: usize = 3;

#[derive(Clone, Default)]
struct Data {
    /// With the kind of the titles in it.
    rows: Vec<(String, Row)>,
    videos: Vec<Card>,
    asked: bool,
    failures: usize,
    can_search: bool,
    kind: usize,
    youtube_kind: usize,
    opened: Option<usize>,
    found: Paged<YouTubeItem>,
}

pub struct Search {
    scroller: Scroller,
    data: Rc<RefCell<Data>>,
    _jobs: Vec<Job>,
}

pub enum SearchMsg {
    Catalogs(bool),
    Row(String, Row2),
    Done(usize),
    Videos(Result<Option<Vec<YouTubeItem>>>),
    Kind(usize),
    YouTubeKind(usize),
    Found(Answer<YouTubeItem>),
    Near,
    Again,
}

/// What a row is made of. A row itself stays with the window.
pub struct Row2 {
    title: String,
    source: String,
    page: CatalogResult,
}

impl Component for Search {
    type Input = (u64, String);
    type Message = SearchMsg;

    fn create((visit, query): &Self::Input, context: &ComponentContext<Self>) -> Self {
        let scroller = Scroller::watching(*visit, {
            let sender = context.sender();
            move |now| {
                if nears_end(&now) {
                    sender.send(SearchMsg::Near);
                }
            }
        });
        // Coming back from a title finds the results as they were.
        let known: Option<Rc<RefCell<Data>>> = kept(*visit, "data");
        let data = known.unwrap_or_default();
        keep(*visit, "data", data.clone());
        let mut jobs = Vec::new();
        if !data.borrow().asked {
            *data.borrow_mut() = Data { can_search: true, ..Default::default() };
            let (done, text) = (context.completion(), query.clone());
            jobs.push(work(context, async move {
                services().addons.ensure_loaded().await;
                let catalogs = services().addons.search_catalogs();
                done.clone().complete(SearchMsg::Catalogs(!catalogs.is_empty()));
                let asked = futures::stream::iter(catalogs).map(|catalog| {
                    let (text, done) = (text.clone(), done.clone());
                    async move {
                        match services().addons.client.catalog(&catalog, 0, Some(&text), None).await {
                            Ok(page) if page.items.is_empty() => 0,
                            Ok(page) => {
                                done.complete(SearchMsg::Row(catalog.catalog.kind.clone(), Row2 { title: catalog.title(), source: catalog.addon.display_name(), page }));
                                0
                            }
                            Err(_) => 1,
                        }
                    }
                });
                SearchMsg::Done(asked.buffer_unordered(32).fold(0, |sum, failed| async move { sum + failed }).await)
            }));
            if settings().unify_youtube {
                let text = query.clone();
                jobs.push(work(context, async move { SearchMsg::Videos(services().youtube.search(&text, YouTubeKind::Videos).next().await) }));
            }
        }
        Self { scroller, data, _jobs: jobs }
    }

    fn update(&mut self, message: SearchMsg, context: &ComponentContext<Self>) {
        let (visit, query) = context.input().clone();
        let mut data = self.data.borrow_mut();
        match message {
            SearchMsg::Catalogs(some) => data.can_search = some,
            SearchMsg::Row(kind, Row2 { title, source, page }) => {
                let row = Row { source: Some(source), ..Row::new(&title, page.items.into_iter().map(Card::Title).collect(), visit) };
                data.rows.push((kind, row));
            }
            SearchMsg::Done(failures) => (data.asked, data.failures) = (true, failures),
            SearchMsg::Videos(Ok(found)) => data.videos = found.unwrap_or_default().into_iter().map(Card::YouTube).collect(),
            SearchMsg::Videos(Err(error)) => log(error), // Its own tab says what is wrong.
            SearchMsg::Kind(at) => data.kind = at,
            SearchMsg::YouTubeKind(at) => data.youtube_kind = at,
            SearchMsg::Found(answer) => {
                data.found.take(answer);
                // One part may not fill a large window, which then cannot be scrolled.
                data.found.near(&self.scroller.metrics(), context, SearchMsg::Found);
            }
            SearchMsg::Near if data.kind == YOUTUBE => data.found.near(&self.scroller.metrics(), context, SearchMsg::Found),
            SearchMsg::Near => {}
            SearchMsg::Again => data.found.load(context, SearchMsg::Found),
        }
        if data.kind == YOUTUBE && data.opened != Some(data.youtube_kind) {
            let kind = [YouTubeKind::Videos, YouTubeKind::Channels, YouTubeKind::Playlists][data.youtube_kind];
            data.opened = Some(data.youtube_kind);
            data.found.open(Some(youtube_loader(services().youtube.search(&query, kind))));
            data.found.load(context, SearchMsg::Found);
        }
    }

    fn view(&self, (_, query): &Self::Input, context: &mut ViewContext<Self>) -> View {
        let look = context.use_context(&LOOK);
        let data = self.data.borrow();
        let side = Thickness::xy(36.0, 0.0);
        let names = ["All", "Films", "Series", "YouTube"];
        let names = &names[..if settings().unify_youtube { 4 } else { 3 }];
        let mut parts = Parts::new();
        parts
            .add("title", title(&format!("Results for “{query}”")).margin(side))
            .add("kinds", Border::new().margin(Thickness::xy(24.0, 0.0)).content(tabs(names, data.kind, context.callback(SearchMsg::Kind))));
        if data.kind == YOUTUBE {
            parts
                .add(
                    "youtube kinds",
                    Border::new()
                        .margin(Thickness::xy(24.0, 0.0))
                        .content(tabs(&["Videos", "Channels", "Playlists"], data.youtube_kind, context.callback(SearchMsg::YouTubeKind))),
                )
                .add("found", {
                    let mut found = Parts::new();
                    found.when(!data.found.items.is_empty(), "grid", || youtube_grid(&data.found.items, &look));
                    data.found.add_state(&mut found, "Nothing found.", context.callback(|()| SearchMsg::Again));
                    Border::new().margin(side).content(found.stack(16.0))
                });
        } else {
            let fits = |kind: &str| data.kind == ALL || kind == if data.kind == 1 { "movie" } else { "series" };
            let rows: Vec<_> = data.rows.iter().enumerate().filter(|(_, (kind, _))| fits(kind)).collect();
            let videos = data.kind == ALL && !data.videos.is_empty();
            let status = if !data.can_search {
                "None of your add-ons can search. Install one that offers a searchable catalogue.".to_owned()
            } else if data.asked {
                let unanswered = match data.failures {
                    0 => String::new(),
                    1 => "1 catalogue did not answer.".into(),
                    n => format!("{n} catalogues did not answer."),
                };
                if rows.is_empty() && !videos {
                    format!("{} {unanswered}", if data.rows.is_empty() { "Nothing found." } else { "Nothing found of this kind." }).trim().to_owned()
                } else {
                    unanswered
                }
            } else {
                "Asking your add-ons…".into()
            };
            parts.when(!status.is_empty(), "status", || body(&status).margin(side).into());
            let rows = rows.into_iter().map(|(at, (_, row))| keyed(at, row.clone().view()));
            parts
                .add("rows", StackPanel::new().keyed_children(rows))
                .when(!data.asked && data.can_search, "waiting", || {
                    Border::new().margin(Thickness::new(30.0, 0.0, 0.0, 0.0)).content(skeleton(Shapes::Rows)).into()
                })
                .when(videos, "videos", || Row::new("YouTube", data.videos.clone(), 0).view());
        }
        self.scroller.view(Border::new().padding(Thickness::new(0.0, 24.0, 0.0, 36.0)).content(parts.stack(16.0))).into()
    }
}
