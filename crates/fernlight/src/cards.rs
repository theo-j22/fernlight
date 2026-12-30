//! Titles, videos and folders as cards, and rows of them.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use fernlight_core::addons::CatalogRef;
use fernlight_core::collections::CollectionFolder;
use fernlight_core::extras::Person;
use fernlight_core::models::{ArtworkShape, MediaDetails, MediaItem};
use fernlight_core::progress::ProgressEntry;
use fernlight_core::util::{Locked, Time, Watch};
use fernlight_core::youtube::{YouTubeItem, YouTubeVideo};
use windows_reactor::*;

use crate::actions;
use crate::picture::{Picture, PictureInput, picture, shade, width_for};
use crate::preview;
use crate::services::{now, services, settings};
use crate::shell::{Listing, Msg, Route, go, play_youtube, show_details, tell};
use crate::ui::*;

/// Something that a row can hold.
#[derive(Clone, PartialEq)]
pub enum Card {
    Title(MediaItem),
    /// Is wide and shows how far along it is.
    Progress(ProgressEntry),
    YouTube(YouTubeItem),
    Folder(CollectionFolder),
    Person(Person),
}

impl Card {
    pub fn key(&self) -> String {
        match self {
            Self::Title(item) => item.key(),
            Self::Progress(entry) => entry.key(),
            Self::YouTube(item) => item.id().to_owned(),
            Self::Folder(folder) => folder.id.clone(),
            Self::Person(person) => person.id.clone().unwrap_or_else(|| format!("{} {}", person.name, person.role.as_deref().unwrap_or_default())),
        }
    }

    pub fn view(&self) -> View {
        match self {
            Self::Title(item) => poster(item.clone(), false),
            Self::Progress(entry) => View::component::<Poster>(PosterInput { card: self.clone(), item: entry.item.clone(), hides_saved: false }),
            Self::YouTube(item) => youtube(item.clone(), false),
            Self::Folder(folder) => folder_card(folder),
            Self::Person(person) => portrait(person),
        }
    }

    fn shape(&self) -> ArtworkShape {
        match self {
            Self::Title(item) => item.shape,
            Self::Folder(folder) => folder.shape,
            Self::Progress(_) | Self::YouTube(_) => ArtworkShape::Landscape,
            Self::Person(_) => ArtworkShape::Square,
        }
    }

    pub fn width(&self, look: &Look) -> f64 {
        look.art(self.shape()).0 + 12.0
    }
}

pub fn poster(item: MediaItem, hides_saved: bool) -> View {
    View::component::<Poster>(PosterInput { card: Card::Title(item.clone()), item, hides_saved })
}

/// `in_player`: it is a suggestion in the player, whose place the video then takes.
pub fn youtube(item: YouTubeItem, in_player: bool) -> View {
    View::component::<YouTubeCard>((item, in_player))
}

/// How high a card with a poster is with its text.
pub fn poster_height(look: &Look, shape: ArtworkShape) -> f64 {
    look.art(shape).1 + 12.0 + if look.hide_text { 0.0 } else { 46.0 }
}

/// How far the picture of a card grows under the mouse.
const GROWTH: f64 = 4.0;
const QUICK: Duration = Duration::from_millis(150);

/// The picture of a card with everything on it. It grows and gets a ring under the mouse.
pub fn art(size: (f64, f64), corner: f64, hovered: bool, look: &Look, layers: Parts) -> View {
    let (width, height) = size;
    let mut layers = layers;
    layers.add(
        "ring",
        Border::new()
            .border_brush(ThemeBrush::Accent)
            .border_thickness(2.0)
            .corner_radius(corner)
            .is_hit_test_visible(false)
            .opacity(if hovered { 1.0 } else { 0.0 })
            .opacity_transition(QUICK),
    );
    // The button cuts off what reaches past its padding, so a wide picture may not grow by more than a tall one.
    let scale = if hovered && animates() { 1.0 + 2.0 * GROWTH / width.max(height) } else { 1.0 };
    Border::new()
        .width(width)
        .height(height)
        .corner_radius(corner)
        .background(look.card())
        .scale(scale, scale)
        .scale_transition(QUICK)
        .content(layers.grid())
        .into()
}

fn badge(code: &str, name: &str, accent: bool, look: &Look) -> Border {
    let on_accent = if look.dark { Color::rgb(0, 0, 0) } else { Color::rgb(255, 255, 255) };
    let icon = glyph(code, 14.0).automation_name(name).foreground(if accent { on_accent } else { Color::rgb(255, 255, 255) });
    let brush: Brush = if accent { ThemeBrush::Accent.into() } else { Color::argb(0xB3, 0, 0, 0).into() };
    Border::new().width(28.0).height(28.0).margin(8.0).corner_radius(14.0).vertical_alignment(VerticalAlignment::Top).background(brush).content(icon)
}

pub fn watched_badge(look: &Look) -> View {
    badge("\u{E73E}", "Watched", true, look).horizontal_alignment(HorizontalAlignment::Right).into()
}

/// How far along something is, across the lower edge of its picture.
pub fn progress_strip(entry: &ProgressEntry, width: f64) -> View {
    const EDGE: f64 = 12.0;
    let white = Color::rgb(255, 255, 255);
    let text = |words: &str| TextBlock::new().text(words).font_weight(weight(600)).foreground(white);
    let episode = entry.number.map(|n| format!("S{} E{n}", entry.season.unwrap_or(1))).unwrap_or_default();
    let left = if is_next(entry) { "Up next".to_owned() } else { left(entry) };
    let mut lines = Parts::new();
    lines.add("text", Grid::new().children((text(&episode), text(&left).horizontal_alignment(HorizontalAlignment::Right))));
    lines.when(entry.fraction() > 0.0, "track", || {
        let bar = Border::new()
            .width(((width - 2.0 * EDGE) * entry.fraction()).max(6.0))
            .corner_radius(3.0)
            .horizontal_alignment(HorizontalAlignment::Left)
            .background(ThemeBrush::Accent);
        Border::new().height(6.0).corner_radius(3.0).background(Color::argb(0x66, 255, 255, 255)).content(bar).into()
    });
    Grid::new()
        .vertical_alignment(VerticalAlignment::Bottom)
        .is_hit_test_visible(false)
        .children((
            Image::new().source_data(shade()).height(if entry.fraction() > 0.0 { 84.0 } else { 70.0 }).stretch(Stretch::Fill),
            Border::new().padding(Thickness::new(EDGE, 36.0, EDGE, EDGE)).content(lines.stack(8.0)),
        ))
        .into()
}

/// Notices the mouse over a card.
fn hover(card: View, menu: Menu, width: f64, moved: Callback<bool>) -> View {
    let (over, away, gone) = (moved.clone(), moved.clone(), moved);
    Border::new()
        .width(width)
        .vertical_alignment(VerticalAlignment::Top)
        .pointer_cursor(InputSystemCursorShape::Hand)
        .on_pointer_entered(move |_: PointerEventInfo| over.call(true))
        .on_pointer_exited(move |_: PointerEventInfo| away.call(false))
        .on_pointer_canceled(move || gone.call(false))
        .content(card)
        .menu(menu)
}

// A title

#[derive(Clone, PartialEq)]
pub struct PosterInput {
    card: Card,
    item: MediaItem,
    /// The Library page does not need to say what is in the library.
    hides_saved: bool,
}

pub struct Poster {
    hovered: bool,
    saved: bool,
    watched: bool,
    /// The right picture of what is being watched, once it is known.
    still: Option<String>,
    _asking: Option<Job>,
    _watches: Vec<Watch>,
}

pub enum PosterMsg {
    Hover(bool),
    Changed,
    Still(Option<String>),
}

impl Poster {
    fn read(&mut self, input: &PosterInput) {
        let plain = matches!(input.card, Card::Title(_));
        self.saved = plain && !input.hides_saved && services().library.contains(&input.item);
        self.watched = plain && actions::is_watched(&input.item);
    }

    fn look_for_still(&mut self, input: &PosterInput, context: &ComponentContext<Self>) {
        self._asking = None;
        let Card::Progress(entry) = &input.card else { return };
        if entry.item.is_youtube() {
            self.still = YouTubeVideo::from_progress(entry).picture;
            return;
        }
        self.still = stills::known(entry);
        let entry = entry.clone();
        self._asking = Some(work(context, async move { PosterMsg::Still(stills::find(&entry).await) }));
    }
}

impl Component for Poster {
    type Input = PosterInput;
    type Message = PosterMsg;

    fn create(input: &PosterInput, context: &ComponentContext<Self>) -> Self {
        let watch = |event: &fernlight_core::util::Event| {
            let done = context.completion();
            event.watch(move |()| {
                done.clone().complete(PosterMsg::Changed);
            })
        };
        let watches = match input.card {
            Card::Title(_) => vec![watch(&services().library.changed), watch(&services().marked)],
            _ => Vec::new(),
        };
        let mut card = Self { hovered: false, saved: false, watched: false, still: None, _asking: None, _watches: watches };
        card.read(input);
        card.look_for_still(input, context);
        card
    }

    fn input_changed(&mut self, _: &PosterInput, context: &ComponentContext<Self>) {
        let input = context.input().clone();
        self.read(&input);
        self.look_for_still(&input, context);
    }

    fn update(&mut self, message: PosterMsg, context: &ComponentContext<Self>) {
        match message {
            PosterMsg::Hover(on) => self.hovered = on,
            PosterMsg::Changed => self.read(&context.input().clone()),
            PosterMsg::Still(found) => self.still = found.or(self.still.take()),
        }
    }

    fn view(&self, input: &PosterInput, context: &mut ViewContext<Self>) -> View {
        let look = context.use_context(&LOOK);
        let item = &input.item;
        let progress = if let Card::Progress(entry) = &input.card { Some(entry) } else { None };
        let video = progress.filter(|p| p.item.is_youtube()).map(YouTubeVideo::from_progress);
        let shape = input.card.shape();
        let (width, height) = look.art(shape);

        let mut layers = Parts::new();
        layers.add(
            "name",
            quiet(&item.name)
                .margin(12.0)
                .max_lines(4)
                .text_alignment(TextAlignment::Center)
                .text_wrapping(TextWrapping::Wrap)
                .text_trimming(TextTrimming::CharacterEllipsis)
                .horizontal_alignment(HorizontalAlignment::Center)
                .vertical_alignment(VerticalAlignment::Center),
        );
        let url = if progress.is_some() { self.still.clone() } else { item.poster.clone() };
        layers.add("picture", View::component::<Picture>(PictureInput { url, width: width_for(shape), keep: progress.is_some(), ..Default::default() }));
        if self.hovered && let Some(video) = &video {
            layers.add("preview", preview::view(video));
        }
        layers
            .with(progress, "progress", |entry| progress_strip(entry, width))
            .when(self.saved, "saved", || badge("\u{E8F1}", "In library", false, &look).horizontal_alignment(HorizontalAlignment::Left).into())
            .when(self.watched, "watched", || watched_badge(&look));

        let detail = match progress {
            None => facts(item),
            Some(entry) => entry.episode_title.clone().filter(|t| !t.is_empty()).or_else(|| item.release_info.clone()).unwrap_or_default(),
        };
        let mut parts = Parts::new();
        // Progress is nowhere else, so Continue watching keeps its text.
        parts.add("art", art((width, height), f64::from(look.corner), self.hovered, &look, layers)).when(!look.hide_text || progress.is_some(), "text", || {
            StackPanel::new().children((one_line(TextBlock::new().text(&item.name)), one_line(quiet(&detail)))).into()
        });
        let name = join([Some(item.name.clone()), Some(progress.map_or(detail, progress_text))]);
        let open = {
            let (item, entry, video) = (item.clone(), progress.cloned(), video.clone());
            move || match (&video, &entry) {
                (Some(video), _) => play_youtube(video),
                (None, Some(entry)) if settings().continue_plays => actions::resume(entry.clone(), false),
                _ => show_details(&item),
            }
        };
        let menu = match &video {
            Some(video) => actions::youtube_menu(&YouTubeItem::Video(video.clone())),
            None => actions::title_menu(item, progress),
        };
        hover(
            bare_button(open).automation_name(name).content(parts.stack(6.0)).tooltip(&item.name),
            menu.menu(),
            width + 12.0,
            context.callback(PosterMsg::Hover),
        )
    }
}

/// Finds wide pictures for Continue watching. Each title is asked for once while the app runs.
mod stills {
    use super::*;

    static KNOWN: LazyLock<Mutex<HashMap<String, MediaDetails>>> = LazyLock::new(Mutex::default);

    /// What is known at once, and otherwise the poster.
    pub fn known(entry: &ProgressEntry) -> Option<String> {
        let details = KNOWN.hold().get(&entry.item.key()).cloned();
        choose(entry, details.as_ref()).or_else(|| entry.item.poster.clone())
    }

    pub async fn find(entry: &ProgressEntry) -> Option<String> {
        if entry.number.is_none() && entry.item.background.is_some() {
            return entry.item.background.clone();
        }
        let key = entry.item.key();
        let mut details = KNOWN.hold().get(&key).cloned();
        if details.is_none() {
            details = actions::find(&entry.item).await;
            if let Some(details) = &details {
                KNOWN.hold().insert(key, details.clone());
            }
        }
        choose(entry, details.as_ref())
    }

    fn choose(entry: &ProgressEntry, details: Option<&MediaDetails>) -> Option<String> {
        // The setting hides pictures of episodes that may give something away.
        let still = details
            .filter(|_| !settings().hide_unwatched)
            .and_then(|d| d.episodes.iter().find(|e| entry.is_for(e)))
            .and_then(|e| e.thumbnail.clone());
        still.or_else(|| details.and_then(|d| d.item.background.clone())).or_else(|| entry.item.background.clone())
    }
}

// YouTube

pub struct YouTubeCard {
    hovered: bool,
    progress: Option<ProgressEntry>,
    follows: bool,
    _watches: Vec<Watch>,
}

pub enum YouTubeCardMsg {
    Hover(bool),
    Changed,
}

impl YouTubeCard {
    fn read(&mut self, item: &YouTubeItem) {
        if let YouTubeItem::Video(video) = item {
            self.progress = services().progress.find(&video.target());
            self.follows = services().youtube_follows.contains_channel_of(video);
        }
    }
}

impl Component for YouTubeCard {
    type Input = (YouTubeItem, bool);
    type Message = YouTubeCardMsg;

    fn create((item, _): &Self::Input, context: &ComponentContext<Self>) -> Self {
        let watches = [&services().progress.changed, &services().youtube_follows.changed]
            .map(|event| {
                let done = context.completion();
                event.watch(move |()| {
                    done.clone().complete(YouTubeCardMsg::Changed);
                })
            })
            .into();
        let mut card = Self { hovered: false, progress: None, follows: false, _watches: watches };
        card.read(item);
        card
    }

    fn input_changed(&mut self, _: &Self::Input, context: &ComponentContext<Self>) {
        self.progress = None;
        self.read(&context.input().0.clone());
    }

    fn update(&mut self, message: YouTubeCardMsg, context: &ComponentContext<Self>) {
        match message {
            YouTubeCardMsg::Hover(on) => self.hovered = on,
            YouTubeCardMsg::Changed => self.read(&context.input().0.clone()),
        }
    }

    fn view(&self, (item, in_player): &Self::Input, context: &mut ViewContext<Self>) -> View {
        let look = context.use_context(&LOOK);
        let (item, in_player) = (item.clone(), *in_player);
        let is_channel = matches!(item, YouTubeItem::Channel(_));
        let ((width, height), corner) = youtube_art(&item, &look);
        let (title, picture_url, detail, label) = match &item {
            YouTubeItem::Video(v) => {
                let label = v.duration.map(|d| clock(d.as_millis() as i64)).or_else(|| v.is_live().then(|| "Live".to_owned()));
                (&v.title, &v.picture, join([Some(v.channel.clone()), v.published.map(ago)]), label.unwrap_or_default())
            }
            YouTubeItem::Channel(c) => (&c.title, &c.picture, String::new(), String::new()),
            YouTubeItem::Playlist(p) => (&p.title, &p.picture, p.channel.clone().unwrap_or_default(), "Playlist".to_owned()),
        };
        let begun = self.progress.as_ref().filter(|p| !p.completed && p.fraction() > 0.0);

        let mut layers = Parts::new();
        layers.add("picture", picture(picture_url.clone(), width.ceil() as u32));
        // In the player something is playing already.
        if self.hovered && !in_player && let YouTubeItem::Video(video) = &item {
            layers.add("preview", preview::view(video));
        }
        layers
            // The time that is left takes the place of the length.
            .when(begun.is_none() && !label.is_empty(), "label", || {
                Border::new()
                    .margin(8.0)
                    .padding(Thickness::xy(6.0, 2.0))
                    .corner_radius(4.0)
                    .horizontal_alignment(HorizontalAlignment::Right)
                    .vertical_alignment(VerticalAlignment::Bottom)
                    .background(Color::argb(0xCC, 0, 0, 0))
                    .content(TextBlock::new().text(&label).font_size(12.0).font_weight(weight(600)).foreground(Color::rgb(255, 255, 255)))
                    .into()
            })
            .with(begun, "progress", |entry| progress_strip(entry, width))
            .when(self.progress.as_ref().is_some_and(|p| p.completed), "watched", || watched_badge(&look));

        let follow = if let YouTubeItem::Video(video) = &item { Some(video).filter(|v| !in_player && !v.channel.is_empty()) } else { None };
        let mut words = Parts::new();
        words
            .add(
                "title",
                TextBlock::new()
                    .text(title)
                    .max_lines(2)
                    .text_wrapping(TextWrapping::Wrap)
                    .text_trimming(TextTrimming::CharacterEllipsis)
                    .text_alignment(if is_channel { TextAlignment::Center } else { TextAlignment::Left })
                    // The same height for all, so that rows line up.
                    .min_height(if is_channel { 0.0 } else { 40.0 }),
            )
            .when(!is_channel, "detail", || {
                one_line(quiet(&detail)).margin(Thickness::new(0.0, 0.0, if follow.is_some() { 28.0 } else { 0.0 }, 0.0)).into()
            });
        let open = {
            let item = item.clone();
            move || match &item {
                YouTubeItem::Video(video) if in_player => crate::player::switch(video),
                other => actions::open_item(other),
            }
        };
        let card = bare_button(open)
            .automation_name(join([Some(title.clone()), Some(detail.clone()), Some(label.clone())]))
            .content(StackPanel::new().spacing(6.0).children((art((width, height), corner, self.hovered, &look, layers), words.stack(0.0))))
            .tooltip(title);
        let mut both = Parts::new();
        // Beside the card's own button, because one inside the other would press both.
        both.add("card", card).with(follow, "follow", |video| {
            let text = actions::follow_text(video);
            let video = video.clone();
            Button::new()
                .on_click(move || actions::toggle_follow(video.clone(), actions::say_here))
                .style(ButtonStyle::Subtle)
                .width(28.0)
                .height(28.0)
                .padding(0.0)
                .margin(Thickness::new(0.0, 0.0, 4.0, 2.0))
                .horizontal_alignment(HorizontalAlignment::Right)
                .vertical_alignment(VerticalAlignment::Bottom)
                .automation_name(&text)
                .content(glyph(if self.follows { "\u{E73E}" } else { "\u{E710}" }, 14.0))
                .tooltip(&text)
        });
        hover(both.grid().into(), actions::youtube_menu(&item).menu(), width + 12.0, context.callback(YouTubeCardMsg::Hover))
    }
}

/// The size of the picture, and how round its corners are.
pub fn youtube_art(item: &YouTubeItem, look: &Look) -> ((f64, f64), f64) {
    if matches!(item, YouTubeItem::Channel(_)) {
        let size = 148.0 * f64::from(look.percent) / 100.0;
        ((size, size), size / 2.0)
    } else {
        (look.art(ArtworkShape::Landscape), f64::from(look.corner))
    }
}

fn ago(at: Time) -> String {
    let age = now() - at;
    let count = |number: i64, unit: &str| format!("{number} {unit}{} ago", if number == 1 { "" } else { "s" });
    match () {
        () if age.num_minutes() < 60 => "Just now".into(),
        () if age.num_hours() < 24 => count(age.num_hours(), "hour"),
        () if age.num_days() < 14 => count(age.num_days(), "day"),
        () => day_text(at),
    }
}

/// A date the way Windows writes it.
pub fn day_text(at: Time) -> String {
    crate::native::short_date(at.with_timezone(&chrono::Local).date_naive())
}

// A folder of one of the user's collections

fn folder_card(folder: &CollectionFolder) -> View {
    View::component::<Folder>(folder.clone())
}

struct Folder;

impl Component for Folder {
    type Input = CollectionFolder;
    type Message = ();

    fn create(_: &CollectionFolder, _: &ComponentContext<Self>) -> Self {
        Self
    }

    fn update(&mut self, (): (), _: &ComponentContext<Self>) {}

    fn view(&self, folder: &CollectionFolder, context: &mut ViewContext<Self>) -> View {
        let look = context.use_context(&LOOK);
        let (width, height) = look.art(folder.shape);
        let name = TextBlock::new()
            .text(folder.emoji.as_ref().unwrap_or(&folder.title))
            .font_size(if folder.emoji.is_some() { 48.0 } else { 14.0 })
            .margin(12.0)
            .text_alignment(TextAlignment::Center)
            .text_wrapping(TextWrapping::Wrap)
            .horizontal_alignment(HorizontalAlignment::Center)
            .vertical_alignment(VerticalAlignment::Center);
        let art = Border::new()
            .width(width)
            .height(height)
            .corner_radius(f64::from(look.corner))
            .background(look.card())
            .content(Grid::new().children((name, picture(folder.cover.clone(), width_for(folder.shape)))));
        let mut parts = Parts::new();
        parts.add("art", art).when(!folder.hide_title, "title", || one_line(TextBlock::new().text(&folder.title)).max_width(width).into());
        let open = folder.clone();
        hand(
            bare_button(move || go(Route::Catalog(Box::new(Listing::Folder(open.clone()))))).automation_name(&folder.title).content(parts.stack(8.0)).tooltip(&folder.title),
        )
        .vertical_alignment(VerticalAlignment::Top)
        .into()
    }
}

// Someone in a film

fn portrait(person: &Person) -> View {
    let words = |text: TextBlock| text.text_alignment(TextAlignment::Center).text_wrapping(TextWrapping::Wrap).max_lines(2).text_trimming(TextTrimming::CharacterEllipsis);
    let face = Border::new()
        .width(88.0)
        .height(88.0)
        .corner_radius(44.0)
        .horizontal_alignment(HorizontalAlignment::Center)
        .background(ThemeBrush::CardBackground)
        .content(picture(person.picture.clone(), 96));
    let card = StackPanel::new().width(108.0).spacing(4.0).children((
        face,
        words(TextBlock::new().text(&person.name)),
        words(quiet(person.role.as_deref().unwrap_or_default())),
    ));
    if person.id.is_none() {
        return Border::new().padding(6.0).content(card).into();
    }
    let shown = person.clone();
    hand(
        bare_button(move || go(Route::Catalog(Box::new(Listing::Person(shown.clone())))))
            .vertical_alignment(VerticalAlignment::Top)
            .automation_name(join([Some(person.name.clone()), person.role.clone()]))
            .content(card),
    )
    .into()
}

// A row

/// What a horizontal row shows. It fills in when whoever was asked answers.
#[derive(Clone, Default)]
pub struct Row {
    pub title: String,
    pub source: Option<String>,
    pub items: Rc<Vec<Card>>,
    pub loading: bool,
    pub message: Option<String>,
    /// Asks again after a failure.
    pub retry: Option<Callback<()>>,
    /// Where all of it is.
    pub catalog: Option<CatalogRef>,
    /// Rows far down the page wait, so that the posters on screen are fetched first.
    pub far: bool,
    /// Whose place in the row is remembered.
    pub visit: u64,
}

impl PartialEq for Row {
    fn eq(&self, other: &Self) -> bool {
        // Every drawing of the page makes a new callback, which does the same.
        self.title == other.title
            && self.source == other.source
            && (Rc::ptr_eq(&self.items, &other.items) || self.items == other.items)
            && self.loading == other.loading
            && self.message == other.message
            && self.retry.is_some() == other.retry.is_some()
            && self.catalog == other.catalog
            && self.far == other.far
    }
}

impl Row {
    pub fn new(title: &str, items: Vec<Card>, visit: u64) -> Self {
        // The same thing can come twice, but a row cannot show that.
        let mut seen = std::collections::HashSet::new();
        let items = items.into_iter().filter(|card| seen.insert(card.key())).collect();
        Self { title: title.to_owned(), items: Rc::new(items), visit, ..Default::default() }
    }

    pub fn view(self) -> View {
        View::component::<RowView>(self)
    }

    /// How high it is about, with its heading.
    pub fn height(&self, look: &Look) -> f64 {
        let first = self.items.first();
        let words = if look.hide_text && !matches!(first, Some(Card::Progress(_))) { 0.0 } else { 46.0 };
        let card = look.art(first.map_or(ArtworkShape::Poster, Card::shape)).1 + 12.0 + words;
        28.0 + if self.source.is_some() { 16.0 } else { 0.0 } + 8.0 + 24.0 + if self.items.is_empty() && !self.loading { 24.0 } else { card }
    }
}

pub struct RowView {
    scroller: ElementRef<ScrollView>,
    metrics: Rc<std::cell::Cell<ScrollViewMetrics>>,
    /// The cards past the right edge wait until the user goes there.
    all: bool,
    entered: bool,
    _watch: ElementObservation,
}

pub enum RowMsg {
    /// The mouse is over it.
    Entered,
    Scroll(f64),
    All,
}

impl Component for RowView {
    type Input = Row;
    type Message = RowMsg;

    fn create(row: &Row, context: &ComponentContext<Self>) -> Self {
        let scroller = ElementRef::<ScrollView>::new();
        let metrics = Rc::new(std::cell::Cell::new(ScrollViewMetrics::default()));
        let (visit, name) = (row.visit, format!("row {}", row.title));
        let wanted = std::cell::Cell::new(kept::<f64>(visit, &name).filter(|x| *x > 0.0));
        let all = wanted.get().is_some();
        let watch = scroller.observe_view({
            let (metrics, scroller, sender) = (metrics.clone(), scroller.clone(), context.sender());
            move |now: ScrollViewMetrics| {
                metrics.set(now);
                if let Some(x) = wanted.get() {
                    if now.extent_width >= x + now.viewport_width {
                        wanted.set(None);
                        scroller.request_scroll_to(x, 0.0, false, |_| {});
                    }
                } else {
                    keep(visit, &name, now.horizontal_offset);
                    if now.horizontal_offset > 0.0 {
                        sender.send(RowMsg::All);
                    }
                }
            }
        });
        Self { scroller, metrics, all, entered: false, _watch: watch }
    }

    fn update(&mut self, message: RowMsg, _: &ComponentContext<Self>) {
        match message {
            RowMsg::All => self.all = true,
            RowMsg::Entered => {
                self.all = true;
                if !std::mem::replace(&mut self.entered, true) {
                    crate::roots::free_wheel(crate::shell::window());
                }
            }
            RowMsg::Scroll(share) => {
                self.all = true;
                let now = self.metrics.get();
                self.scroller.request_scroll_to((now.horizontal_offset + share * now.viewport_width).max(0.0), 0.0, true, |_| {});
            }
        }
    }

    fn view(&self, row: &Row, context: &mut ViewContext<Self>) -> View {
        let look = context.use_context(&LOOK);
        let mut names = Parts::new();
        names.add("title", one_line(section(&row.title))).with(row.source.as_ref(), "source", |s| one_line(quiet(s)).into());
        let mut head = Parts::new();
        head.add("names", names.stack(0.0))
            .with(row.catalog.clone().filter(|_| !row.items.is_empty()), "all", |catalog| {
                hand(HyperlinkButton::new().on_click(move || go(Route::Catalog(Box::new(Listing::Catalog(catalog.clone()))))).content("See all")).grid_column(1).into()
            })
            .add("left", arrow("\u{E76B}", "Scroll left", context.callback(|()| RowMsg::Scroll(-0.8))).grid_column(2))
            .add("right", arrow("\u{E76C}", "Scroll right", context.callback(|()| RowMsg::Scroll(0.8))).grid_column(3));

        let mut parts = Parts::new();
        parts
            .add(
                "head",
                head.grid()
                    .column_spacing(8.0)
                    .margin(Thickness::xy(36.0, 0.0))
                    .columns([GridLength::Star(1.0), GridLength::Auto, GridLength::Auto, GridLength::Auto]),
            )
            .when(row.loading, "waiting", || Border::new().margin(Thickness::new(30.0, 0.0, 0.0, 0.0)).content(skeleton(Shapes::Posters)).into())
            .with(row.message.as_ref().filter(|_| !row.loading), "message", |text| {
                let mut line = Parts::new();
                line.add("text", quiet(text).vertical_alignment(VerticalAlignment::Center))
                    .with(row.retry.clone(), "again", |again| button("Try again", move || again.call(())).into());
                line.line(12.0).margin(Thickness::xy(36.0, 0.0)).into()
            });
        if !row.items.is_empty() {
            let height = row.height(&look) - 76.0;
            if row.far {
                // Holding the height keeps the page still.
                parts.add("cards", Border::new().height(height));
            } else {
                let fits = (look.width / (row.items[0].width(&look) + 4.0)) as usize + 3;
                let shown = if self.all { row.items.len() } else { fits.min(row.items.len()) };
                let cards = row.items[..shown].iter().map(|card| keyed(card.key(), card.view()));
                let cards = StackPanel::new().orientation(Orientation::Horizontal).spacing(4.0).margin(Thickness::xy(30.0, 0.0)).keyed_children(cards);
                parts.add(
                    "cards",
                    Border::new().on_pointer_entered(context.callback(|_: PointerEventInfo| RowMsg::Entered)).on_got_focus(context.callback(|_: FocusEventInfo| RowMsg::All)).content(
                        ScrollView::new()
                            .element_ref(&self.scroller)
                            .content_orientation(ScrollingContentOrientation::Horizontal)
                            .horizontal_scroll_bar_visibility(ScrollingScrollBarVisibility::Hidden)
                            .vertical_scroll_bar_visibility(ScrollingScrollBarVisibility::Hidden)
                            .content(cards),
                    ),
                );
            }
        }
        parts.stack(8.0).margin(Thickness::new(0.0, 0.0, 0.0, 24.0)).into()
    }
}

fn arrow(code: &str, name: &str, click: Callback<()>) -> Button {
    Button::new().on_click(click).automation_name(name).vertical_alignment(VerticalAlignment::Center).content(glyph(code, 12.0))
}

/// Rows of cards that go on below each other, of which only those near the screen exist.
pub fn card_grid(cards: Vec<View>, keys: Vec<String>, card_width: f64, across_width: f64) -> View {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let across = (((across_width + 12.0 + 4.0) / (card_width + 4.0)) as usize).max(1);
    let mut hash = DefaultHasher::new();
    (across, &keys).hash(&mut hash);
    let (cards, keys) = (Rc::new(cards), Rc::new(keys));
    let count = cards.len().div_ceil(across);
    let first_keys = keys.clone();
    let source = VirtualSource::new(
        hash.finish(),
        count,
        move |at| first_keys[at * across].clone(),
        move |at| {
            let part = at * across..((at + 1) * across).min(cards.len());
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(4.0)
                .margin(Thickness::new(0.0, 0.0, 0.0, 12.0))
                .keyed_children(part.map(|i| keyed(keys[i].clone(), cards[i].clone())))
        },
    );
    ItemsRepeater::new().virtual_source(source).margin(Thickness::xy(-6.0, 0.0)).into()
}

/// The same for titles.
pub fn title_grid(items: &[MediaItem], hides_saved: bool, look: &Look) -> View {
    let width = items.iter().map(|i| look.art(i.shape).0).fold(0.0, f64::max) + 12.0;
    let cards = items.iter().map(|i| poster(i.clone(), hides_saved)).collect();
    card_grid(cards, items.iter().map(MediaItem::key).collect(), width, look.inner())
}

/// Shows the details of a title in the main window, from another one.
pub fn bring_details(item: &MediaItem) {
    show_details(item);
    tell(Msg::ComeForward);
}

/// Cards that grow together until they fill the row. Each is told how wide it is.
pub fn stretched_grid(keys: Vec<String>, least: f64, gap: f64, room: f64, view: impl Fn(usize, f64) -> View + 'static) -> View {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let across = (((room + gap) / (least + gap)) as usize).max(1);
    let width = (room - gap * (across - 1) as f64) / across as f64;
    let mut hash = DefaultHasher::new();
    (across, &keys).hash(&mut hash);
    let keys = Rc::new(keys);
    let first_keys = keys.clone();
    let source = VirtualSource::new(hash.finish(), keys.len().div_ceil(across), move |at| first_keys[at * across].clone(), move |at| {
        let part = at * across..((at + 1) * across).min(keys.len());
        StackPanel::new()
            .orientation(Orientation::Horizontal)
            .spacing(gap)
            .margin(Thickness::new(0.0, 0.0, 0.0, gap))
            .keyed_children(part.map(|i| keyed(keys[i].clone(), Border::new().width(width).content(view(i, width)))))
    });
    ItemsRepeater::new().virtual_source(source).into()
}
