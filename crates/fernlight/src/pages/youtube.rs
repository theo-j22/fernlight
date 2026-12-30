//! Searches YouTube, suggests videos, and shows what is new in the channels that are followed.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use fernlight_core::Result;
use fernlight_core::storage::log;
use fernlight_core::util::{Event, Watch};
use fernlight_core::youtube::{YouTubeChannel, YouTubeItem, YouTubeKind, YouTubeVideo, is_address};
use rand::seq::SliceRandom;
use windows_reactor::*;

use crate::actions;
use crate::cards::{Card, Row};
use crate::paged::{Answer, Paged, youtube_grid, youtube_loader};
use crate::picture::picture;
use crate::services::services;
use crate::ui::*;

/// This page is always the same one, however the user comes to it.
const VISIT: u64 = u64::MAX - 1;
const MAX_BEGUN: usize = 20;
const MAX_LATEST: usize = 30;
const FRESH: Duration = Duration::from_secs(15 * 60);
/// After a failure it tries again sooner.
const SOON: Duration = Duration::from_secs(60);
const KINDS: [YouTubeKind; 3] = [YouTubeKind::Videos, YouTubeKind::Channels, YouTubeKind::Playlists];

#[derive(Default)]
struct Data {
    typed: String,
    query: String,
    kind: usize,
    found: Paged<YouTubeItem>,
    channels: String,
    latest: Vec<Card>,
    latest_until: Option<Instant>,
    popular: bool,
    suggested_until: Option<Instant>,
}

thread_local! {
    static PAGE: Rc<RefCell<Data>> = Rc::default();
}

/// F5 was pressed.
pub static REFRESH: LazyLock<Event> = LazyLock::new(Event::default);
/// The user wants to search for this.
pub static SEARCHED: LazyLock<Event<String>> = LazyLock::new(Event::default);
/// What stands in the empty search box.
pub const SEARCH: &str = "Search YouTube, or paste a link";

pub struct YouTubePage {
    data: Rc<RefCell<Data>>,
    scroller: Scroller,
    latest: Option<Job>,
    _watches: Vec<Watch>,
}

pub enum YouTubeMsg {
    Changed,
    Typed(String),
    Submit(String),
    Kind(usize),
    Refresh,
    Latest(String, Result<Vec<YouTubeVideo>>),
    Found(Answer<YouTubeItem>),
    Near,
    Again,
}

fn fresh(until: Option<Instant>) -> bool {
    until.is_some_and(|at| at > Instant::now())
}

impl Component for YouTubePage {
    type Input = ();
    type Message = YouTubeMsg;

    fn create((): &(), context: &ComponentContext<Self>) -> Self {
        let sender = context.sender();
        let scroller = Scroller::watching(VISIT, move |now| {
            if nears_end(&now) {
                sender.send(YouTubeMsg::Near);
            }
        });
        let watches = [&services().progress.changed, &services().youtube_follows.changed].map(|event| {
            let done = context.completion();
            event.watch(move |()| {
                done.clone().complete(YouTubeMsg::Changed);
            })
        });
        let mut watches = Vec::from(watches);
        watches.push({
            let done = context.completion();
            REFRESH.watch(move |()| {
                done.clone().complete(YouTubeMsg::Refresh);
            })
        });
        watches.push({
            let done = context.completion();
            SEARCHED.watch(move |text| {
                done.clone().complete(YouTubeMsg::Submit(text.clone()));
            })
        });
        let mut page = Self { data: PAGE.with(Rc::clone), scroller, latest: None, _watches: watches };
        page.start(false, context);
        page
    }

    fn update(&mut self, message: YouTubeMsg, context: &ComponentContext<Self>) {
        let data = self.data.clone();
        let mut data = data.borrow_mut();
        match message {
            YouTubeMsg::Changed => {
                drop(data);
                self.start(false, context);
            }
            YouTubeMsg::Typed(text) => {
                let back = text.is_empty() && !data.query.is_empty();
                data.typed = text;
                if back {
                    // An empty box leads back to the start.
                    data.query.clear();
                    data.suggested_until = None;
                    drop(data);
                    self.start(false, context);
                }
            }
            YouTubeMsg::Submit(text) => {
                data.typed.clone_from(&text);
                let text = text.trim().to_owned();
                if text.is_empty() {
                    return;
                }
                if is_address(&text) {
                    return actions::open_youtube(text);
                }
                data.query = text;
                self.search(&mut data, context);
            }
            YouTubeMsg::Kind(at) => {
                data.kind = at;
                if !data.query.is_empty() {
                    self.search(&mut data, context);
                }
            }
            YouTubeMsg::Refresh => {
                if !data.query.is_empty() {
                    return self.search(&mut data, context);
                }
                services().youtube.forget_latest();
                services().youtube_suggestions.forget();
                (data.latest_until, data.suggested_until) = (None, None);
                drop(data);
                self.start(true, context);
            }
            YouTubeMsg::Latest(names, found) => {
                self.latest = None;
                match found {
                    Ok(videos) if names == data.channels => {
                        data.latest = videos.into_iter().take(MAX_LATEST).map(|v| Card::YouTube(YouTubeItem::Video(v))).collect();
                    }
                    Ok(_) => {}
                    Err(error) => {
                        log(error);
                        data.latest_until = Some(Instant::now() + SOON);
                    }
                }
            }
            YouTubeMsg::Found(answer) => {
                data.found.take(answer);
                data.found.near(&self.scroller.metrics(), context, YouTubeMsg::Found);
            }
            YouTubeMsg::Near => data.found.near(&self.scroller.metrics(), context, YouTubeMsg::Found),
            YouTubeMsg::Again => data.found.load(context, YouTubeMsg::Found),
        }
    }

    fn view(&self, (): &(), context: &mut ViewContext<Self>) -> View {
        let look = context.use_context(&LOOK);
        let data = self.data.borrow();
        let side = Thickness::xy(36.0, 0.0);
        let refresh = Button::new()
            .on_click(context.callback(|()| YouTubeMsg::Refresh))
            .automation_name("Refresh")
            .content(glyph_text("\u{E72C}", "Refresh"))
            .tooltip("Look for new videos (F5)");
        let head = Grid::new().margin(side).columns([GridLength::Star(1.0), GridLength::Auto]).children((
            title("YouTube"),
            Border::new().grid_column(1).vertical_alignment(VerticalAlignment::Center).content(refresh),
        ));
        let query = AutoSuggestBox::new()
            .automation_name("Search YouTube")
            .placeholder_text(SEARCH)
            .query_icon(Symbol::Find)
            .text(&data.typed)
            .on_text_changed(context.callback(|t: Rc<str>| YouTubeMsg::Typed(t.to_string())));
        let mut parts = Parts::new();
        parts.add("title", head).add("query", query.width(look.inner().min(560.0)).margin(side).horizontal_alignment(HorizontalAlignment::Left));
        let searching = !data.query.is_empty();
        if searching {
            parts.add("kinds", Border::new().margin(side).content(tabs(&["Videos", "Channels", "Playlists"], data.kind, context.callback(YouTubeMsg::Kind))));
        } else {
            let history = services().progress.youtube_history();
            let channels = services().youtube_follows.channels();
            let begun: Vec<Card> = history.iter().filter(|p| !p.completed).take(MAX_BEGUN).cloned().map(Card::Progress).collect();
            let followed: Vec<Card> = channels.iter().cloned().map(|c| Card::YouTube(YouTubeItem::Channel(c))).collect();
            let hint = [
                history.is_empty().then_some("These are popular now. Once you have watched something, videos like it show up here."),
                channels.is_empty().then_some("Choose + below a video to follow its channel. New videos of the channels you follow then show up here."),
            ];
            let hint = hint.into_iter().flatten().collect::<Vec<_>>().join(" ");
            let mut start = Parts::new();
            start.when(!hint.is_empty(), "hint", || body(&hint).margin(Thickness::xy(36.0, 8.0)).into());
            for (name, cards) in [("Continue watching", begun), ("Channels you follow", followed), ("New from your channels", data.latest.clone())] {
                start.when(!cards.is_empty(), name, || Row::new(name, cards, VISIT).view());
            }
            start.add("suggested", section(if history.is_empty() { "Popular now" } else { "Suggested for you" }).margin(side));
            parts.add("start", start.stack(0.0));
        }
        let mut found = Parts::new();
        found.when(!data.found.items.is_empty(), "grid", || youtube_grid(&data.found.items, &look));
        let empty = if searching { "Nothing found." } else { "YouTube has no suggestions right now." };
        data.found.add_state(&mut found, empty, context.callback(|()| YouTubeMsg::Again));
        parts.add("found", Border::new().margin(side).content(found.stack(16.0)));
        self.scroller.view(Border::new().padding(Thickness::new(0.0, 24.0, 0.0, 36.0)).content(parts.stack(16.0))).into()
    }
}

impl YouTubePage {
    /// What is there without a search. Mixed begins with other videos of the history, so that the suggestions differ.
    fn start(&mut self, mixed: bool, context: &ComponentContext<Self>) {
        let mut data = self.data.borrow_mut();
        if !data.query.is_empty() {
            return;
        }
        let mut history = services().progress.youtube_history();
        let channels = services().youtube_follows.channels();

        // Both look again after a while, but keep the place when the user only comes back from a video.
        let names = channels.iter().map(|c| c.id.as_str()).collect::<Vec<_>>().join(" ");
        if names != data.channels || !fresh(data.latest_until) {
            (data.channels, data.latest_until) = (names.clone(), Some(Instant::now() + FRESH));
            if channels.is_empty() {
                data.latest.clear();
            } else {
                self.latest = Some(work(context, async move { YouTubeMsg::Latest(names, services().youtube.latest(&channels).await) }));
            }
        }
        if data.popular == history.is_empty() && fresh(data.suggested_until) && data.found.is_open() {
            if data.found.items.is_empty() {
                data.found.load(context, YouTubeMsg::Found);
            }
            return;
        }
        (data.popular, data.suggested_until) = (history.is_empty(), Some(Instant::now() + FRESH));
        if mixed {
            let first = history.len().min(MAX_BEGUN);
            history[..first].shuffle(&mut rand::rng());
        }
        let seeds = history.iter().map(YouTubeVideo::from_progress).collect();
        data.found.open(Some(youtube_loader(services().youtube_suggestions.after(seeds))));
        data.found.load(context, YouTubeMsg::Found);
    }

    fn search(&self, data: &mut Data, context: &ComponentContext<Self>) {
        self.scroller.to_top();
        data.found.open(Some(youtube_loader(services().youtube.search(&data.query, KINDS[data.kind]))));
        data.found.load(context, YouTubeMsg::Found);
    }
}

/// The videos of a channel or a playlist.
pub struct YouTubeList {
    scroller: Scroller,
    channel: Option<YouTubeChannel>,
    found: Rc<RefCell<Paged<YouTubeItem>>>,
    _picture: Option<Job>,
    _watch: Watch,
}

pub enum ListMsg {
    Followed,
    Channel(Result<YouTubeChannel>),
    Found(Answer<YouTubeItem>),
    Near,
    Again,
}

impl Component for YouTubeList {
    type Input = (u64, YouTubeItem);
    type Message = ListMsg;

    fn create((visit, item): &Self::Input, context: &ComponentContext<Self>) -> Self {
        let sender = context.sender();
        let scroller = Scroller::watching(*visit, move |now| {
            if nears_end(&now) {
                sender.send(ListMsg::Near);
            }
        });
        let channel = if let YouTubeItem::Channel(channel) = item { Some(channel.clone()) } else { None };
        let known: Option<Rc<RefCell<Paged<YouTubeItem>>>> = kept(*visit, "found");
        let found = known.unwrap_or_default();
        keep(*visit, "found", found.clone());
        if !found.borrow().is_open() {
            let pages = match &channel {
                Some(channel) => services().youtube.uploads(channel),
                None => services().youtube.videos(item.id()),
            };
            found.borrow_mut().open(Some(youtube_loader(pages)));
        }
        if found.borrow().items.is_empty() {
            found.borrow_mut().load(context, ListMsg::Found);
        }
        // A video only names its channel.
        let picture = channel.clone().filter(|c| c.picture.is_none()).map(|c| work(context, async move { ListMsg::Channel(services().youtube.channel(&c.id).await) }));
        let done = context.completion();
        let watch = services().youtube_follows.changed.watch(move |()| {
            done.clone().complete(ListMsg::Followed);
        });
        Self { scroller, channel, found, _picture: picture, _watch: watch }
    }

    fn update(&mut self, message: ListMsg, context: &ComponentContext<Self>) {
        let mut found = self.found.borrow_mut();
        match message {
            ListMsg::Followed | ListMsg::Channel(Err(_)) => {} // The videos are what counts.
            ListMsg::Channel(Ok(channel)) => self.channel = Some(channel),
            ListMsg::Found(answer) => {
                found.take(answer);
                found.near(&self.scroller.metrics(), context, ListMsg::Found);
            }
            ListMsg::Near => found.near(&self.scroller.metrics(), context, ListMsg::Found),
            ListMsg::Again => found.load(context, ListMsg::Found),
        }
    }

    fn view(&self, (_, item): &Self::Input, context: &mut ViewContext<Self>) -> View {
        let look = context.use_context(&LOOK);
        let (name, about) = match (item, &self.channel) {
            (_, Some(channel)) => (channel.title.clone(), "Channel".to_owned()),
            (YouTubeItem::Playlist(list), _) => (list.title.clone(), join([Some("Playlist".to_owned()), list.channel.clone()])),
            (YouTubeItem::Video(video), _) => (video.title.clone(), String::new()),
            (YouTubeItem::Channel(channel), _) => (channel.title.clone(), String::new()),
        };
        let mut head = Parts::new();
        head.with(self.channel.as_ref(), "face", |channel| {
            Border::new().width(72.0).height(72.0).corner_radius(36.0).background(ThemeBrush::CardBackground).content(picture(channel.picture.clone(), 72)).into()
        })
        .add("names", StackPanel::new().grid_column(1).vertical_alignment(VerticalAlignment::Center).children((one_line(title(&name)), quiet(&about))))
        .with(self.channel.clone(), "follow", |channel| {
            let on = services().youtube_follows.contains(&channel.id);
            let follow = ToggleButton::new()
                .is_checked(Some(on))
                .on_is_checked_changed(move |now: Option<bool>| {
                    if now.is_some_and(|now| now != services().youtube_follows.contains(&channel.id)) {
                        services().youtube_follows.toggle(&channel);
                    }
                })
                .content(if on { "Following" } else { "Follow" });
            let tip = "Shows new videos on the YouTube page of Fernlight. This does not subscribe you at YouTube.";
            Border::new().grid_column(2).vertical_alignment(VerticalAlignment::Center).content(follow.tooltip(tip)).into()
        });
        let found = self.found.borrow();
        let mut parts = Parts::new();
        parts
            .add("head", head.grid().column_spacing(16.0).columns([GridLength::Auto, GridLength::Star(1.0), GridLength::Auto]))
            .when(!found.items.is_empty(), "grid", || youtube_grid(&found.items, &look));
        found.add_state(&mut parts, "There are no videos here.", context.callback(|()| ListMsg::Again));
        page(&self.scroller, parts.stack(24.0))
    }
}
