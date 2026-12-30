//! Everything about a film or a series.

use std::rc::Rc;
use std::sync::Arc;

use fernlight_core::Result;
use fernlight_core::downloads::{Download, DownloadState};
use fernlight_core::extras::{self, MoreDetails, Score};
use fernlight_core::models::{ArtworkShape, Episode, MediaDetails, MediaItem, Trailer};
use fernlight_core::progress::{PlaybackTarget, ProgressEntry, rules};
use fernlight_core::sources::SourceMode;
use fernlight_core::upcoming::{self, Upcoming};
use fernlight_core::util::Watch;
use rand::seq::IndexedRandom;
use windows_reactor::*;

use crate::actions;
use crate::cards::{Card, Row, stretched_grid, watched_badge};
use crate::dialogs::link;
use crate::native;
use crate::picture::{Fade, HIDDEN_WIDTH, Picture, PictureInput, width_for};
use crate::services::{now, services, settings};
use crate::shell::{Route, SourcesRequest, go, show_sources};
use crate::ui::*;

const ROOM_FOR_LABELS: f64 = 780.0;
const PINNED_HEIGHT: f64 = 64.0;

/// What the add-ons and services have answered so far. Coming back to the page finds it again.
#[derive(Clone)]
struct Known {
    details: MediaDetails,
    /// The add-ons have answered.
    asked: bool,
    notice: Option<String>,
    season: Option<i32>,
    more: Option<MoreDetails>,
    scores: Vec<Score>,
    related: Option<Row>,
    upcoming: Option<Upcoming>,
}

pub struct Details {
    scroller: Scroller,
    known: Known,
    past: bool,
    jobs: Vec<Job>,
    _watches: Vec<Watch>,
}

pub enum DetailsMsg {
    Changed,
    Past(bool),
    Found(Result<Option<MediaDetails>>),
    More(Option<MoreDetails>),
    Scores(Vec<Score>),
    Related(Row2),
    Upcoming(Option<Upcoming>),
    Season(i32),
    Play(Option<Episode>, bool),
    Save(Option<Episode>),
    Shuffle,
    Mark(Vec<Episode>, bool),
    MarkFilm(bool),
}

/// Other titles of the same genre, and where they are from.
pub struct Row2 {
    title: String,
    source: String,
    items: Vec<MediaItem>,
}

impl Component for Details {
    type Input = (u64, MediaItem);
    type Message = DetailsMsg;

    fn create((visit, item): &Self::Input, context: &ComponentContext<Self>) -> Self {
        let sender = context.sender();
        let was = std::cell::Cell::new(false);
        let series = item.is_series();
        let scroller = Scroller::watching(*visit, move |now| {
            let distance = hero_height(series, now.viewport_width, now.viewport_height) - PINNED_HEIGHT;
            let past = now.vertical_offset > distance * 0.85;
            if was.replace(past) != past {
                sender.send(DetailsMsg::Past(past));
            }
        });
        let watches = [&services().progress.changed, &services().downloads.changed, &services().library.changed].map(|event| {
            let done = context.completion();
            event.watch(move |()| {
                done.clone().complete(DetailsMsg::Changed);
            })
        });
        let known = kept(*visit, "known").unwrap_or_else(|| Known {
            details: MediaDetails { item: item.clone(), ..Default::default() },
            asked: false,
            notice: None,
            season: None,
            more: None,
            scores: Vec::new(),
            related: None,
            upcoming: None,
        });
        let mut page = Self { scroller, known, past: false, jobs: Vec::new(), _watches: watches.into() };
        if page.known.asked {
            page.ask_more(context);
        } else {
            let item = item.clone();
            page.jobs.push(work(context, async move {
                services().addons.ensure_loaded().await;
                DetailsMsg::Found(services().addons.details(&item).await)
            }));
        }
        page
    }

    fn update(&mut self, message: DetailsMsg, context: &ComponentContext<Self>) {
        let (visit, item) = context.input().clone();
        match message {
            DetailsMsg::Changed => return,
            DetailsMsg::Past(on) => {
                self.past = on;
                return;
            }
            DetailsMsg::Found(answer) => {
                match answer {
                    Ok(Some(details)) => {
                        self.known.details = details;
                        self.choose_season(&item);
                    }
                    Ok(None) => self.known.notice = Some("None of your add-ons has more information about this title.".into()),
                    Err(error) => self.known.notice = Some(error.message),
                }
                self.known.asked = true;
                self.ask_more(context);
            }
            DetailsMsg::More(more) => self.known.more = Some(more.unwrap_or_default()),
            DetailsMsg::Scores(scores) => self.known.scores = scores,
            DetailsMsg::Related(Row2 { title, source, items }) => {
                self.known.related = Some(Row { source: Some(source), ..Row::new(&title, items.into_iter().map(Card::Title).collect(), visit) });
            }
            DetailsMsg::Upcoming(found) => {
                if let Some(found) = found {
                    self.known.details.episodes = upcoming::merge(&self.known.details.episodes, &found.episodes);
                    if self.known.season.is_none() {
                        self.choose_season(&item);
                    }
                    self.known.upcoming = Some(found);
                }
            }
            DetailsMsg::Season(season) => self.known.season = Some(season),
            DetailsMsg::Play(episode, ask) => return self.open(&item, episode, ask, false),
            DetailsMsg::Save(episode) => {
                if download_of(&self.target(&item, episode.clone())).is_some() {
                    return go(Route::Downloads);
                }
                return self.open(&item, episode, false, true);
            }
            DetailsMsg::Shuffle => {
                if let Some(episode) = self.shuffled().choose(&mut rand::rng()) {
                    return self.open(&item, Some(episode.clone()), false, false);
                }
            }
            DetailsMsg::Mark(episodes, watched) => {
                let targets: Vec<_> = episodes.into_iter().filter(|e| e.is_released(now())).map(|e| self.target(&item, Some(e))).collect();
                return actions::mark(&targets, watched);
            }
            DetailsMsg::MarkFilm(watched) => return actions::mark(&[self.target(&item, None)], watched),
        }
        keep(visit, "known", self.known.clone());
    }

    fn view(&self, (_, item): &Self::Input, context: &mut ViewContext<Self>) -> View {
        let look = context.use_context(&LOOK);
        let details = &self.known.details;
        let mut parts = Parts::new();
        parts.add("hero", self.hero(item, &look, context)).when(!self.known.asked && item.is_series(), "waiting", || {
            Border::new().margin(Thickness::new(30.0, 0.0, 0.0, 0.0)).content(skeleton(Shapes::Episodes)).into()
        });
        if !details.episodes.is_empty() {
            parts.add("episodes", self.episodes(item, &look, context));
        }
        parts.with(about(details), "about", |v| v);
        if let Some(more) = &self.known.more {
            let row = |name: &str, cards: Vec<Card>| Row::new(name, cards, 0);
            parts
                .when(!more.cast.is_empty(), "cast", || row("Cast", more.cast.iter().cloned().map(Card::Person).collect()).view())
                .when(!more.similar.is_empty(), "similar", || {
                    Row { source: Some("TMDB".into()), ..row("More like this", more.similar.iter().cloned().map(Card::Title).collect()) }.view()
                });
        }
        parts.with(self.known.related.clone(), "related", Row::view);
        let page = self.scroller.view(Border::new().padding(Thickness::new(0.0, 0.0, 0.0, 36.0)).content(parts.stack(24.0)));
        Grid::new().children((page, self.pinned(item, &look, context))).into()
    }
}

/// Tall enough for the picture on a wide window. A series keeps room for its episodes, a film uses most of the page.
fn hero_height(series: bool, width: f64, height: f64) -> f64 {
    if series { (width / 2.4).clamp(440.0, 600.0) } else { (height * 0.72).clamp(440.0, 820.0) }
}

fn download_of(target: &PlaybackTarget) -> Option<Download> {
    services().downloads.of(&target.item, &services().owner()).into_iter().find(|d| d.target().key() == target.key())
}

fn progress_of(target: &PlaybackTarget) -> Option<ProgressEntry> {
    services().progress.find(target)
}

impl Details {
    /// What TMDB, MDBList and others add, once the add-ons have said what this is.
    fn ask_more(&mut self, context: &ComponentContext<Self>) {
        let item = context.input().1.clone();
        let services = services();
        let ask_ratings = self.known.scores.is_empty();
        if self.known.more.is_none() {
            let item = item.clone();
            self.jobs.push(work(context, async move { DetailsMsg::More(services.tmdb.details(&item).await) }));
        }
        if ask_ratings {
            let item = item.clone();
            self.jobs.push(work(context, async move {
                let order = settings().rating_sites.clone();
                DetailsMsg::Scores(extras::ratings(&services.service_http, &services.connections, &order, &item).await)
            }));
        }
        if self.known.related.is_none()
            && let Some((catalog, genre)) = services.addons.genre_catalog(&item.kind, &self.known.details.genres)
        {
            let key = item.key();
            let done = context.completion();
            self.jobs.push(Job::run(async move {
                // The page is complete without it.
                let Ok(page) = services.addons.client.catalog(&catalog, 0, None, Some(&genre)).await else { return };
                let items: Vec<_> = page.items.into_iter().filter(|i| i.key() != key).take(24).collect();
                if !items.is_empty() {
                    done.complete(DetailsMsg::Related(Row2 { title: format!("More {}", genre.to_lowercase()), source: catalog.addon.display_name(), items }));
                }
            }));
        }
        if item.is_series() && settings().show_upcoming && self.known.upcoming.is_none() {
            let episodes = self.known.details.episodes.clone();
            self.jobs.push(work(context, async move { DetailsMsg::Upcoming(services.upcoming.get(&item, &episodes).await) }));
        }
    }

    fn next(&self, item: &MediaItem) -> Option<Episode> {
        rules::next_episode(&self.known.details.episodes, &services().progress.of(item), now())
    }

    fn choose_season(&mut self, item: &MediaItem) {
        let seasons = self.known.details.seasons();
        let next = self.next(item).and_then(|e| e.season).filter(|s| seasons.contains(s));
        self.known.season = next.or_else(|| seasons.first().copied());
    }

    /// What Shuffle picks from: everything that is out, without specials.
    fn shuffled(&self) -> Vec<Episode> {
        self.known.details.episodes.iter().filter(|e| e.season != Some(0) && e.is_released(now())).cloned().collect()
    }

    /// Progress is filed under the item the user opened, so it matches however an add-on spells the id.
    fn target(&self, item: &MediaItem, episode: Option<Episode>) -> PlaybackTarget {
        let details = &self.known.details;
        let episode = episode.or_else(|| self.next(item));
        let item = MediaItem {
            poster: item.poster.clone().or_else(|| details.item.poster.clone()),
            background: details.item.background.clone().or_else(|| item.background.clone()),
            ..item.clone()
        };
        let video = episode.as_ref().map(|e| e.id.clone()).or_else(|| details.default_video_id.clone()).unwrap_or_else(|| item.id.clone());
        PlaybackTarget { item, video_id: video, episode }
    }

    fn open(&self, item: &MediaItem, episode: Option<Episode>, ask: bool, save: bool) {
        show_sources(SourcesRequest { target: self.target(item, episode), episodes: Arc::new(self.known.details.episodes.clone()), ask, save });
    }

    fn can_play(&self, item: &MediaItem) -> bool {
        self.known.asked && (self.known.details.episodes.is_empty() || self.next(item).is_some())
    }

    fn poster(&self, item: &MediaItem, width: f64, height: f64, corner: f64) -> Border {
        let url = self.known.details.item.poster.clone().or_else(|| item.poster.clone());
        let picture = PictureInput { url, width: width_for(item.shape), keep: true, ..Default::default() };
        Border::new().width(width).height(height).corner_radius(corner).background(ThemeBrush::CardBackground).content(View::component::<Picture>(picture))
    }

    fn hero(&self, item: &MediaItem, look: &Look, context: &ViewContext<Self>) -> View {
        let details = &self.known.details;
        let shown = &details.item;
        let height = hero_height(item.is_series(), look.width, look.height);
        // Only the top is ever cut off, because the picture fades out at the bottom.
        let across = (height * 16.0 / 9.0).max(look.width * 0.75);
        // In a narrow window the text reaches across the picture, so the picture steps back.
        let strength = ((look.width - 500.0) / 1000.0).clamp(0.4, 1.0);
        let backdrop = PictureInput {
            url: shown.background.clone().or_else(|| item.background.clone()),
            width: 1600,
            fade: Fade::Clear,
            keep: true,
            ..Default::default()
        };
        let backdrop = Border::new()
            .width(across)
            .height(across * 9.0 / 16.0)
            .horizontal_alignment(HorizontalAlignment::Right)
            .vertical_alignment(VerticalAlignment::Bottom)
            .opacity(strength)
            .is_hit_test_visible(false)
            .content(View::component::<Picture>(backdrop));

        let target = self.target(item, None);
        let started = progress_of(&target);
        let mut words = Parts::new();
        words.add(
            "name",
            TextBlock::new()
                .text(&shown.name)
                .font_size(40.0)
                .font_weight(weight(600))
                .max_lines(2)
                .text_wrapping(TextWrapping::Wrap)
                .text_trimming(TextTrimming::CharacterEllipsis)
                .automation_heading_level(AutomationHeadingLevel::Level1),
        );
        let facts = join([shown.release_info.clone(), details.runtime.clone(), shown.rating.as_ref().map(|r| format!("★ {r}"))]);
        let genres = join(details.genres.iter().map(Some));
        let age = self.known.more.as_ref().and_then(|m| m.age_rating.clone());
        let scores = join(std::iter::once(age).chain(self.known.scores.iter().map(|s| Some(format!("{} {}", s.site, s.value)))));
        let mut lines = Parts::new();
        lines
            .when(!facts.is_empty(), "facts", || strong(&facts).into())
            .when(!genres.is_empty(), "genres", || TextBlock::new().text(&genres).opacity(0.78).into())
            .when(!scores.is_empty(), "scores", || quiet(&scores).text_wrapping(TextWrapping::Wrap).into());
        let description = shown.description.clone().filter(|d| !d.is_empty());
        words
            .add("lines", lines.stack(4.0))
            .when(description.is_none() && !self.known.asked, "waiting", || skeleton(Shapes::Text))
            .with(description, "about", |text| {
                body(&text).max_lines(5).is_text_selection_enabled(true).text_trimming(TextTrimming::CharacterEllipsis).into()
            })
            .with(started.filter(|p| !p.completed), "resume", |p| {
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(12.0)
                    .children((ProgressBar::new().width(180.0).maximum(1.0).value(p.fraction()).vertical_alignment(VerticalAlignment::Center), quiet(&left(&p))))
                    .into()
            })
            .add("buttons", self.buttons(item, &target, look, context))
            .with(self.known.notice.as_ref(), "notice", |text| InfoBar::new().message(text).is_open(true).is_closable(false).into());

        let poster_width = f64::from(width_for(item.shape));
        let poster_height = poster_width
            * match item.shape {
                ArtworkShape::Square => 1.0,
                ArtworkShape::Landscape => 9.0 / 16.0,
                ArtworkShape::Poster => 1.5,
            };
        let front = Grid::new()
            .margin(Thickness::new(36.0, 48.0, 36.0, 8.0))
            .column_spacing(32.0)
            .vertical_alignment(VerticalAlignment::Bottom)
            .columns([GridLength::Auto, GridLength::Star(1.0)])
            .children((
                self.poster(item, poster_width, poster_height, 8.0).vertical_alignment(VerticalAlignment::Bottom),
                words.stack(12.0).max_width(620.0).grid_column(1).horizontal_alignment(HorizontalAlignment::Left).vertical_alignment(VerticalAlignment::Bottom),
            ));
        Grid::new().min_height(height).children((Border::new().height(height).vertical_alignment(VerticalAlignment::Bottom).content(backdrop), front)).into()
    }

    fn buttons(&self, item: &MediaItem, target: &PlaybackTarget, look: &Look, context: &ViewContext<Self>) -> View {
        // Without their words all buttons still fit into the smallest window.
        let roomy = look.width >= ROOM_FOR_LABELS;
        let (settings, can_play) = (settings(), self.can_play(item));
        let label = target.episode.as_ref().map(Episode::label).unwrap_or_default();
        let play = format!("{} {label}", if services().progress.resume_position(target) > 0 { "Resume" } else { "Play" }).trim().to_owned();
        let labelled = |code: &str, text: &str, always: bool| -> View {
            let mut line = Parts::new();
            line.add("icon", glyph(code, 16.0)).when(roomy || always, "text", || TextBlock::new().text(text).into());
            line.line(10.0).into()
        };
        let small = |code: &str, name: &str, click: Callback<()>| Button::new().on_click(click).automation_name(name).padding(Thickness::xy(14.0, 10.0)).content(glyph(code, 16.0));
        let mut all: Vec<(f64, KeyedView)> = Vec::new();
        let mut add = |width: f64, name: &str, view: View| all.push((width, keyed(name, view)));
        let words = |text: &str| text.chars().count() as f64 * 6.6;
        add(
            (66.0 + words(&play)).max(if roomy { 140.0 } else { 0.0 }),
            "play",
            Button::new()
                .style(ButtonStyle::Accent)
                .on_click(context.callback(|()| DetailsMsg::Play(None, false)))
                .is_enabled(can_play)
                .automation_name(&play)
                .min_width(if roomy { 140.0 } else { 0.0 })
                .padding(Thickness::xy(if roomy { 20.0 } else { 14.0 }, 10.0))
                .content(labelled("\u{F5B0}", &play, true))
                .into(),
        );
        if self.known.asked && (settings.source_mode != SourceMode::Ask || settings.reuse_hours > 0) {
            add(46.0, "ask", small("\u{E8AB}", "Choose a source", context.callback(|()| DetailsMsg::Play(None, true))).is_enabled(can_play).tooltip("Choose a source"));
        }
        let entry = services().library.find(item);
        let saved = entry.as_ref().map_or("Add to library", |e| e.status.map_or("In library", |s| s.name()));
        let library_item = {
            let known = self.known.details.item.clone();
            MediaItem { id: item.id.clone(), kind: item.kind.clone(), poster: known.poster.clone().or_else(|| item.poster.clone()), ..known }
        };
        let is_saved = entry.is_some();
        add(
            if roomy { 53.0 + words(saved) } else { 48.0 },
            "saved",
            ToggleButton::new()
                .is_checked(Some(is_saved))
                .automation_name(saved)
                .on_is_checked_changed({
                    let item = library_item.clone();
                    move |on: Option<bool>| {
                        if on.is_some_and(|on| on != services().library.contains(&item)) {
                            services().library.toggle(&item, now());
                        }
                    }
                })
                .content(Border::new().margin(Thickness::xy(4.0, 4.0)).content(labelled(if is_saved { "\u{E73E}" } else { "\u{E710}" }, saved, false)))
                .tooltip("Library"),
        );
        let lists = "Lists and watched marks";
        add(46.0, "marks", small("\u{E8FD}", lists, Callback::new(|()| {})).menu(self.mark_menu(&library_item, item, context).menu()));
        let trailers = self.trailers();
        match &trailers[..] {
            [] => {}
            [only] => {
                let page = only.page();
                add(46.0, "trailer", small("\u{E8B2}", "Trailer", Callback::new(move |()| native::browse(&page))).tooltip("Watch the trailer on YouTube"));
            }
            several => {
                let mut menu = Choices::new();
                for trailer in several {
                    let page = trailer.page();
                    menu.add(&trailer.name, move || native::browse(&page));
                }
                add(46.0, "trailers", small("\u{E8B2}", "Trailer", Callback::new(|()| {})).menu(menu.menu()));
            }
        }
        let download = download_of(target);
        let done = download.as_ref().is_some_and(|d| d.state == DownloadState::Done);
        let text = if done { "Saved offline" } else if download.is_some() { "Saving" } else { "Save offline" };
        let which = join([Some(text), Some(&label)]);
        add(
            if roomy { 53.0 + words(text) } else { 48.0 },
            "save",
            Button::new()
                .on_click(context.callback(|()| DetailsMsg::Save(None)))
                .is_enabled(can_play)
                .automation_name(&which)
                .padding(Thickness::xy(16.0, 10.0))
                .content(labelled(if done { "\u{E73E}" } else { "\u{E896}" }, text, false))
                .tooltip(&which),
        );
        if self.shuffled().len() > 1 {
            add(46.0, "shuffle", small("\u{E8B1}", "Play a random episode", context.callback(|()| DetailsMsg::Shuffle)).tooltip("Play a random episode"));
        }
        let room = (look.width - 72.0 - 32.0 - f64::from(width_for(item.shape))).clamp(200.0, 620.0);
        Border::new().margin(Thickness::new(0.0, 4.0, 0.0, 0.0)).content(wrap(all, room, 8.0)).into()
    }

    /// Trailers play on YouTube's own page, because YouTube does not let other apps play them directly.
    fn trailers(&self) -> Vec<Trailer> {
        let own = &self.known.details.trailers;
        if own.is_empty() { self.known.more.as_ref().map(|m| m.trailers.clone()).unwrap_or_default() } else { own.clone() }
    }

    fn mark_menu(&self, library_item: &MediaItem, item: &MediaItem, context: &ViewContext<Self>) -> Choices {
        let mut menu = Choices::new();
        actions::add_lists(&mut menu, library_item);
        menu.line();
        let episodes = &self.known.details.episodes;
        if episodes.is_empty() {
            let watched = progress_of(&self.target(item, None)).is_some_and(|p| p.completed);
            let mark = context.callback(move |()| DetailsMsg::MarkFilm(!watched));
            menu.add(if watched { "Mark as not watched" } else { "Mark as watched" }, move || mark.call(()));
            return menu;
        }
        let present = self.known.season;
        let season: Vec<Episode> = episodes.iter().filter(|e| Some(e.season.unwrap_or(1)) == present).cloned().collect();
        let name = if present == Some(0) { "specials".to_owned() } else { format!("season {}", present.unwrap_or(1)) };
        let usual: Vec<Episode> = episodes.iter().filter(|e| e.season != Some(0)).cloned().collect();
        for (text, which, watched) in [
            (format!("Mark {name} as watched"), season.clone(), true),
            (format!("Mark {name} as not watched"), season, false),
            ("Mark all episodes as watched".into(), usual, true),
            ("Mark all episodes as not watched".into(), episodes.clone(), false),
        ] {
            let mark = context.callback(move |()| DetailsMsg::Mark(which.clone(), watched));
            menu.add(&text, move || mark.call(()));
        }
        menu
    }

    fn episodes(&self, item: &MediaItem, look: &Look, context: &ViewContext<Self>) -> View {
        let present = self.known.season;
        let round = |button: Button| button.resource_overrides(ResourceOverrides::new().set("ControlCornerRadius", CornerRadius::uniform(18.0)));
        let seasons = self.known.details.seasons().into_iter().map(|season| {
            let text = if season == 0 { "Specials".to_owned() } else { format!("Season {season}") };
            let on = Some(season) == present;
            let choose = round(button(&text, context.callback(move |()| DetailsMsg::Season(season))))
                .padding(Thickness::xy(18.0, 8.0))
                .style(if on { ButtonStyle::Accent } else { ButtonStyle::Default })
                .automation_name(if on { format!("{text}, shown") } else { text.clone() });
            keyed(season.to_string(), hand(choose))
        });
        let seasons = ScrollViewer::new()
            .horizontal_scroll_bar_visibility(ScrollBarVisibility::Hidden)
            .vertical_scroll_bar_visibility(ScrollBarVisibility::Disabled)
            .content(
                StackPanel::new().orientation(Orientation::Horizontal).spacing(8.0).margin(Thickness::xy(36.0, 2.0)).automation_name("Seasons").keyed_children(seasons),
            );
        let shown: Vec<EpisodeCard> = self
            .known
            .details
            .episodes
            .iter()
            .filter(|e| Some(e.season.unwrap_or(1)) == present)
            .map(|episode| {
                let target = self.target(item, Some(episode.clone()));
                EpisodeCard { episode: episode.clone(), progress: progress_of(&target), download: download_of(&target).map(|d| d.state) }
            })
            .collect();
        let keys = shown.iter().enumerate().map(|(at, c)| format!("{at} {}", c.episode.id)).collect();
        let all = Rc::new(self.known.details.episodes.clone());
        let (shown, sender, cards_look) = (Rc::new(shown), context.sender(), look.clone());
        let grid = stretched_grid(keys, 300.0, 12.0, look.width - 60.0, move |at, width| shown[at].view(width, &all, &sender, &cards_look));
        let mut parts = Parts::new();
        parts.add("seasons", seasons).add("list", Border::new().margin(Thickness::xy(30.0, 0.0)).content(grid)).with(self.known.upcoming.as_ref(), "source", |found| {
            let text = format!("Coming episodes from {}", found.source);
            match &found.page {
                Some(page) => Border::new().margin(Thickness::xy(25.0, 0.0)).content(link(&text, page)).into(),
                None => quiet(&text).margin(Thickness::xy(36.0, 0.0)).into(),
            }
        });
        parts.stack(16.0).into()
    }

    /// Takes over from the large poster and title once they have scrolled away.
    fn pinned(&self, item: &MediaItem, look: &Look, context: &ViewContext<Self>) -> View {
        let play = Button::new()
            .style(ButtonStyle::Accent)
            .on_click(context.callback(|()| DetailsMsg::Play(None, false)))
            .is_enabled(self.can_play(item))
            .automation_name("Play")
            .grid_column(2)
            .vertical_alignment(VerticalAlignment::Center)
            .content(glyph("\u{F5B0}", 14.0));
        let line = Grid::new().column_spacing(14.0).columns([GridLength::Auto, GridLength::Star(1.0), GridLength::Auto]).children((
            self.poster(item, 32.0, 48.0, 4.0),
            one_line(strong(&self.known.details.item.name)).grid_column(1).vertical_alignment(VerticalAlignment::Center),
            play,
        ));
        let bar = Border::new()
            .height(PINNED_HEIGHT)
            .padding(Thickness::xy(36.0, 8.0))
            .vertical_alignment(VerticalAlignment::Top)
            .background(ThemeBrush::SolidBackground)
            .border_brush(look.stroke())
            .border_thickness(Thickness::new(0.0, 0.0, 0.0, 1.0))
            // An invisible bar must not take clicks.
            .is_hit_test_visible(self.past)
            .opacity(if self.past { 1.0 } else { 0.0 })
            .translation(0.0, if self.past { 0.0 } else { -16.0 });
        if animates() {
            let quick = std::time::Duration::from_millis(180);
            return bar.opacity_transition(quick).translation_transition(quick).content(line).into();
        }
        bar.content(line).into()
    }
}

fn about(details: &MediaDetails) -> Option<View> {
    let item = &details.item;
    let facts = [
        ("Director", details.directors.join(", ")),
        ("Cast", details.cast.iter().take(20).cloned().collect::<Vec<_>>().join(", ")),
        ("Genres", details.genres.join(", ")),
        ("Released", item.release_info.clone().unwrap_or_default()),
        ("Running time", details.runtime.clone().unwrap_or_default()),
        ("Rating", item.rating.as_ref().map(|r| format!("{r} out of 10")).unwrap_or_default()),
    ];
    let facts: Vec<_> = facts.into_iter().filter(|(_, value)| !value.is_empty()).collect();
    if facts.is_empty() {
        return None;
    }
    let mut grid = Parts::new();
    for (row, (name, value)) in facts.iter().enumerate() {
        grid.add(*name, TextBlock::new().text(name).opacity(0.7).grid_row(row as i32))
            .add(format!("{name} value"), body(value).is_text_selection_enabled(true).grid_row(row as i32).grid_column(1));
    }
    let grid = grid
        .grid()
        .max_width(1000.0)
        .horizontal_alignment(HorizontalAlignment::Left)
        .column_spacing(24.0)
        .row_spacing(8.0)
        .columns([GridLength::Auto, GridLength::Star(1.0)])
        .rows(vec![GridLength::Auto; facts.len()]);
    Some(StackPanel::new().spacing(12.0).margin(Thickness::xy(36.0, 0.0)).children((section("About"), grid)).into())
}

struct EpisodeCard {
    episode: Episode,
    progress: Option<ProgressEntry>,
    download: Option<DownloadState>,
}

impl EpisodeCard {
    fn view(&self, width: f64, all: &Rc<Vec<Episode>>, sender: &LocalSender<DetailsMsg>, look: &Look) -> View {
        let episode = &self.episode;
        let released = episode.is_released(now());
        let watched = self.progress.as_ref().is_some_and(|p| p.completed);
        let name = join([Some(episode.label()), Some(episode.title.clone())]);
        let day = episode.released.map(|at| native::short_date(at.with_timezone(&chrono::Local).date_naive()));
        let date = day.map(|day| if released { day } else { format!("Available {day}") }).unwrap_or_default();
        // The pictures of episodes that were not watched may give something away.
        let hides = settings().hide_unwatched && !watched;
        let still = PictureInput { url: episode.thumbnail.clone(), width: if hides { HIDDEN_WIDTH } else { 300 }, ..Default::default() };
        let picture_width = width - 12.0;
        let mut layers = Parts::new();
        layers
            .add("still", View::component::<Picture>(still))
            .when(watched, "watched", || watched_badge(look))
            .when(self.download == Some(DownloadState::Done), "saved", || {
                Border::new()
                    .width(28.0)
                    .height(28.0)
                    .margin(8.0)
                    .corner_radius(14.0)
                    .horizontal_alignment(HorizontalAlignment::Left)
                    .vertical_alignment(VerticalAlignment::Top)
                    .background(ThemeBrush::Accent)
                    .automation_name("Saved on this PC")
                    .content(glyph("\u{E896}", 14.0).foreground(if look.dark { Color::rgb(0, 0, 0) } else { Color::rgb(255, 255, 255) }))
                    .into()
            })
            .with(self.progress.as_ref().filter(|p| !p.completed), "progress", |p| {
                ProgressBar::new().maximum(1.0).value(p.fraction()).vertical_alignment(VerticalAlignment::Bottom).into()
            });
        let art = Border::new().width(picture_width).height(picture_width * 9.0 / 16.0).corner_radius(8.0).background(look.card()).content(layers.grid());
        let overview = episode.overview.clone().unwrap_or_default();
        let words = StackPanel::new().spacing(2.0).children((
            one_line(strong(&name)),
            quiet(&date),
            quiet(&overview).max_lines(3).text_wrapping(TextWrapping::Wrap).text_trimming(TextTrimming::CharacterEllipsis),
        ));
        let mut menu = Choices::new();
        let send = |message: Box<dyn Fn() -> DetailsMsg>| {
            let sender = sender.clone();
            move || {
                sender.send(message());
            }
        };
        let of = |make: fn(Episode) -> DetailsMsg| {
            let episode = episode.clone();
            send(Box::new(move || make(episode.clone())))
        };
        menu.add("Choose a source", of(|e| DetailsMsg::Play(Some(e), true)))
            .add(if self.download.is_none() { "Save offline" } else { "Show in Downloads" }, of(|e| DetailsMsg::Save(Some(e))))
            .add(
                if watched { "Mark as not watched" } else { "Mark as watched" },
                if watched { of(|e| DetailsMsg::Mark(vec![e], false)) } else { of(|e| DetailsMsg::Mark(vec![e], true)) },
            )
            .add("Mark this and all before as watched", {
                let (all, episode) = (all.clone(), episode.clone());
                send(Box::new(move || DetailsMsg::Mark(rules::up_to(&all, &episode, now()), true)))
            });
        let card = bare_button(of(|e| DetailsMsg::Play(Some(e), false)))
            .is_enabled(released)
            .automation_name(&name)
            .vertical_alignment(VerticalAlignment::Top)
            .content(StackPanel::new().spacing(10.0).children((art, words)));
        hand(card).height(picture_width * 9.0 / 16.0 + 128.0).menu(menu.menu())
    }
}
