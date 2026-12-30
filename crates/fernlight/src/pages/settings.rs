//! What the user can change about the app.

use std::rc::Rc;
use std::time::Duration;

use fernlight_core::Result;
use fernlight_core::addons::CatalogRef;
use fernlight_core::extras::rating_sites;
use fernlight_core::home::{HomeRow, arrange};
use fernlight_core::player::{OtherPlayer, other_player};
use fernlight_core::sources::SourceMode;
use fernlight_core::storage::{Settings, Upscaling, log};
use fernlight_core::updates::{self, NewVersion};
use fernlight_core::util::{Watch, contains_ignoring_case};
use windows_reactor::*;

use crate::accent;
use crate::dialogs::TORRENT_NOTICE;
use crate::native::{self, Pick};
use crate::player;
use crate::services::{DATA_FOLDER, VERSION, download_folder, services, settings};
use crate::shell::{self, Msg, tell};
use crate::style_panel::StylePanel;
use crate::ui::*;

const PARTS: [(&str, &str); 7] = [
    ("General", "General"),
    ("Home", "Home and posters"),
    ("Playback", "Playback"),
    ("Sound", "Sound and subtitles"),
    ("Sources", "Sources and downloads"),
    ("Windows", "Windows"),
    ("About", "About"),
];
const REUSE_HOURS: [i32; 5] = [0, 1, 6, 24, 168];
const HOLD_SPEEDS: [f64; 4] = [0.0, 1.5, 2.0, 3.0];
const SYSTEM_COLOR: &str = "From Windows";

struct Site {
    source: &'static str,
    name: &'static str,
    shown: bool,
}

pub struct SettingsPage {
    scroller: Scroller,
    search: String,
    part: usize,
    update: String,
    checking: Option<Job>,
    sites: Vec<Site>,
    rows: Vec<(CatalogRef, HomeRow)>,
    hdr: bool,
    _watch: Watch,
}

pub enum SettingsMsg {
    Changed,
    Search(String),
    Part(usize),
    Check,
    Checked(Option<Result<Option<NewVersion>>>),
    Site(usize, bool),
    MoveSite(usize, bool),
    Row(usize, bool),
    RowName(usize, String),
    MoveRow(usize, bool),
}

fn save(change: impl FnOnce(&mut Settings)) {
    services().settings.update(change);
}

impl Component for SettingsPage {
    type Input = u64;
    type Message = SettingsMsg;

    fn create(visit: &u64, context: &ComponentContext<Self>) -> Self {
        let settings = settings();
        let chosen = &settings.rating_sites;
        let mut sites: Vec<Site> =
            rating_sites().map(|(source, name)| Site { source, name, shown: chosen.is_empty() || chosen.iter().any(|c| c == source) }).collect();
        sites.sort_by_key(|site| chosen.iter().position(|c| c == site.source).unwrap_or(usize::MAX));
        let done = context.completion();
        Self {
            scroller: Scroller::new(*visit),
            search: String::new(),
            part: kept(*visit, "part").unwrap_or(0),
            update: String::new(),
            checking: None,
            sites,
            rows: arrange(services().addons.home_catalogs(), &settings.home_rows),
            hdr: player::hdr::screen_of(shell::window()).is_some(),
            _watch: services().settings.changed.watch(move |()| {
                done.clone().complete(SettingsMsg::Changed);
            }),
        }
    }

    fn update(&mut self, message: SettingsMsg, context: &ComponentContext<Self>) {
        match message {
            SettingsMsg::Changed => {}
            SettingsMsg::Search(text) => self.search = text,
            SettingsMsg::Part(at) => {
                self.part = at;
                keep(*context.input(), "part", at);
            }
            SettingsMsg::Check => {
                self.update = "Asking GitHub…".into();
                self.checking = Some(work(context, async {
                    SettingsMsg::Checked(within(Duration::from_secs(20), updates::find(&services().service_http, VERSION)).await)
                }));
            }
            SettingsMsg::Checked(answer) => {
                self.checking = None;
                self.update = match answer {
                    Some(Ok(None)) => format!("This is {VERSION}, and there is no newer release."),
                    Some(Ok(Some(update))) => {
                        let text = format!("Fernlight {} is ready.", update.version);
                        tell(Msg::Update(update));
                        text
                    }
                    Some(Err(error)) => error.message,
                    None => "GitHub took too long to answer.".into(),
                };
            }
            SettingsMsg::Site(at, shown) => {
                self.sites[at].shown = shown;
                self.save_sites();
            }
            SettingsMsg::MoveSite(at, down) => {
                self.sites.swap(at, if down { at + 1 } else { at - 1 });
                self.save_sites();
            }
            SettingsMsg::Row(at, shown) => {
                self.rows[at].1.hidden = !shown;
                self.save_rows();
            }
            SettingsMsg::RowName(at, name) => {
                self.rows[at].1.name = name;
                self.save_rows();
            }
            SettingsMsg::MoveRow(at, down) => {
                self.rows.swap(at, if down { at + 1 } else { at - 1 });
                self.save_rows();
            }
        }
    }

    fn view(&self, _: &u64, context: &mut ViewContext<Self>) -> View {
        let settings = settings();
        let sections =
            [self.general(&settings, context), self.home(&settings, context), playback(&settings, self.hdr), sound(&settings), sources(&settings), windows(&settings), about()];
        let words: Vec<&str> = self.search.split_whitespace().collect();
        let mut parts = Parts::new();
        parts
            .add("title", title("Settings"))
            .add(
                "search",
                TextBox::new()
                    .width(320.0)
                    .horizontal_alignment(HorizontalAlignment::Left)
                    .automation_name("Search the settings")
                    .placeholder_text("Search the settings")
                    .text(&self.search)
                    .on_text_changed(context.callback(|t: Rc<str>| SettingsMsg::Search(t.to_string()))),
            )
            .when(words.is_empty(), "parts", || tabs(&PARTS.map(|(name, _)| name), self.part, context.callback(SettingsMsg::Part)));
        let mut found = false;
        for (at, (part, (name, heading))) in sections.into_iter().zip(PARTS).enumerate() {
            let fitting = |words: &[&str], about: &str| words.iter().all(|w| contains_ignoring_case(about, w));
            let shown: Vec<_> = part.0.into_iter().filter(|(about, _)| fitting(&words, about)).collect();
            if shown.is_empty() || (words.is_empty() && at != self.part) {
                continue;
            }
            found = true;
            let mut list = Parts::new();
            list.add("heading", section(heading));
            for (about, view) in shown {
                list.add(about, view);
            }
            parts.add(name, list.stack(20.0));
        }
        parts.when(!found, "nothing", || body("No setting fits these words.").into());
        narrow(&self.scroller, 900.0, parts.stack(16.0))
    }
}

/// Settings of one part, each with what a user may type to find it.
struct Group(Vec<(&'static str, View)>);

impl Group {
    fn add(&mut self, about: &'static str, parts: impl IntoViews) -> &mut Self {
        self.0.push((about, StackPanel::new().spacing(8.0).children(parts).into()));
        self
    }
}

fn switch(name: &str, on: bool, set: fn(&mut Settings, bool)) -> ToggleSwitch {
    ToggleSwitch::new().header(name).is_on(on).on_toggled(move |on| save(|s| set(s, on)))
}

fn choice(name: &str, width: f64, names: &[&str], chosen: usize, set: fn(&mut Settings, usize)) -> ComboBox {
    ComboBox::new().header(name).min_width(width).items_source(names.iter().copied()).selected_index(Some(chosen)).on_selection_changed(move |at: Option<usize>| {
        if let Some(at) = at.filter(|at| *at != chosen) {
            save(|s| set(s, at));
        }
    })
}

fn slider(name: &str, value: i32, (least, most, step): (i32, i32, i32), set: fn(&mut Settings, i32)) -> Slider {
    Slider::new()
        .header(name)
        .width(320.0)
        .horizontal_alignment(HorizontalAlignment::Left)
        .minimum(least.into())
        .maximum(most.into())
        .step_frequency(step.into())
        .value(value.into())
        .on_value_changed(move |v: f64| save(|s| set(s, v as i32)))
}

fn field(name: &str, hint: &str, text: &str, set: fn(&mut Settings, String)) -> TextBox {
    TextBox::new()
        .header(name)
        .width(320.0)
        .horizontal_alignment(HorizontalAlignment::Left)
        .placeholder_text(hint)
        .text(text)
        .on_text_changed(move |text: Rc<str>| save(|s| set(s, text.to_string())))
}

fn explain(text: &str) -> TextBlock {
    quiet(text).text_wrapping(TextWrapping::Wrap)
}

fn arrows(at: usize, count: usize, mover: Callback<(usize, bool)>) -> [Button; 2] {
    [false, true].map(|down| {
        let mover = mover.clone();
        Button::new()
            .on_click(move || mover.call((at, down)))
            .automation_name(if down { "Move down" } else { "Move up" })
            .is_enabled(if down { at + 1 < count } else { at > 0 })
            .content(glyph(if down { "\u{E74B}" } else { "\u{E74A}" }, 14.0))
    })
}

impl SettingsPage {
    fn save_sites(&self) {
        let usual = self.sites.iter().all(|s| s.shown) && self.sites.iter().map(|s| s.source).eq(rating_sites().map(|(source, _)| source));
        let mut chosen: Vec<String> = Vec::new();
        if !usual {
            chosen.extend(self.sites.iter().filter(|s| s.shown).map(|s| s.source.to_owned()));
            if chosen.is_empty() {
                // An empty list means all of them, so none needs a name that no site has.
                chosen.push("none".into());
            }
        }
        save(|s| s.rating_sites = chosen);
    }

    /// Keeps what is known about rows of add-ons that are turned off.
    fn save_rows(&self) {
        let mut rows: Vec<HomeRow> = self.rows.iter().map(|(_, row)| HomeRow { name: row.name.trim().to_owned(), ..row.clone() }).collect();
        save(|s| {
            rows.extend(s.home_rows.iter().filter(|old| !self.rows.iter().any(|(_, row)| row.key == old.key)).cloned());
            s.home_rows = rows;
        });
    }

    fn general(&self, settings: &Settings, context: &ViewContext<Self>) -> Group {
        const THEMES: [&str; 4] = ["System", "Light", "Dark", "Black"];
        let mut group = Group(Vec::new());
        let colors: Vec<&str> = std::iter::once(SYSTEM_COLOR).chain(accent::CHOICES.map(|(name, _)| name)).collect();
        let color = accent::CHOICES.iter().position(|(name, _)| *name == settings.accent).map_or(0, |at| at + 1);
        group
            .add(
                "theme dark light black system appearance look",
                [View::from(choice("Theme", 200.0, &THEMES, THEMES.iter().position(|t| *t == settings.theme).unwrap_or(0), |s, at| s.theme = THEMES[at].into()))],
            )
            .add(
                "accent colour color",
                [View::from(choice("Accent colour (from the next start on)", 200.0, &colors, color, |s, at| {
                    s.accent = at.checked_sub(1).map(|at| accent::CHOICES[at].0.to_owned()).unwrap_or_default();
                }))],
            )
            .add(
                "recent searches suggest history",
                (
                    switch("Suggest recent searches", settings.remember_searches, |s, on| s.remember_searches = on),
                    button("Clear recent searches", || save(|s| s.searches.clear())).is_enabled(!settings.searches.is_empty()),
                ),
            )
            .add(
                "new version update check github",
                (
                    switch("Tell me about new versions", settings.check_updates, |s, on| s.check_updates = on),
                    explain("Asks GitHub once a day which version is the newest. Nothing about you is sent."),
                    StackPanel::new().orientation(Orientation::Horizontal).spacing(12.0).children((
                        button("Check now", context.callback(|()| SettingsMsg::Check)).is_enabled(self.checking.is_none()),
                        TextBlock::new().text(&self.update).vertical_alignment(VerticalAlignment::Center),
                    )),
                ),
            );
        let mut data = Parts::new();
        data.add("folder", body(&format!("The app's files on this PC are in {}", DATA_FOLDER.display())).is_text_selection_enabled(true))
            // While signed in this would also erase the history on every other device.
            .when(services().account.session().is_none(), "clear", || {
                button("Clear watch history", || {}).flyout_with(Flyout::rich(
                    StackPanel::new()
                        .spacing(12.0)
                        .children(("This forgets every position and watched mark on this PC.", button("Clear history", || services().progress.clear()))),
                ))
            });
        group.add("your data files folder clear watch history", [View::from(data.stack(8.0))]);
        group
    }

    fn home(&self, settings: &Settings, context: &ViewContext<Self>) -> Group {
        let mut group = Group(Vec::new());
        let rows = self.rows.iter().enumerate().map(|(at, (catalog, row))| {
            let shown = CheckBox::new()
                .min_width(0.0)
                .automation_name(format!("Show {}", catalog.title()))
                .is_checked(Some(!row.hidden))
                .on_is_checked_changed(context.callback(move |on: Option<bool>| SettingsMsg::Row(at, on == Some(true))));
            let name = TextBox::new()
                .placeholder_text(format!("{} ({})", catalog.title(), catalog.addon.display_name()))
                .text(&row.name)
                .grid_column(1)
                .on_text_changed(context.callback(move |t: Rc<str>| SettingsMsg::RowName(at, t.to_string())));
            let [up, down] = arrows(at, self.rows.len(), context.callback(|(at, down)| SettingsMsg::MoveRow(at, down)));
            let line = Grid::new()
                .column_spacing(8.0)
                .columns([GridLength::Auto, GridLength::Star(1.0), GridLength::Auto, GridLength::Auto])
                .children((shown, name, up.grid_column(2), down.grid_column(3)));
            keyed(row.key.clone(), line)
        });
        let mut row_list = Parts::new();
        row_list
            .when(self.rows.is_empty(), "none", || explain("There are no catalogues yet. Install an add-on first.").into())
            .add("rows", StackPanel::new().spacing(8.0).keyed_children(rows));
        let sites = self.sites.iter().enumerate().map(|(at, site)| {
            let shown = CheckBox::new()
                .is_checked(Some(site.shown))
                .on_is_checked_changed(context.callback(move |on: Option<bool>| SettingsMsg::Site(at, on == Some(true))))
                .content(site.name);
            let [up, down] = arrows(at, self.sites.len(), context.callback(|(at, down)| SettingsMsg::MoveSite(at, down)));
            let line = Grid::new()
                .column_spacing(8.0)
                .columns([GridLength::Star(1.0), GridLength::Auto, GridLength::Auto])
                .children((shown, up.grid_column(1), down.grid_column(2)));
            keyed(site.source, line)
        });
        let expander = |name: &str, content: View| {
            Expander::new()
                .header(name)
                .width(560.0)
                .horizontal_alignment(HorizontalAlignment::Left)
                .horizontal_content_alignment(HorizontalAlignment::Stretch)
                .content(content)
        };
        group
            .add("poster size large small", [View::from(slider("Poster size", settings.poster_percent, (70, 150, 10), |s, v| s.poster_percent = v))])
            .add("rounded poster corners", [View::from(slider("Rounded poster corners", settings.poster_corner, (0, 24, 2), |s, v| s.poster_corner = v))])
            .add("titles names text below posters", [View::from(switch("Titles below posters", !settings.hide_poster_text, |s, on| s.hide_poster_text = !on))])
            .add(
                "slideshow slides large pictures top of home",
                [View::from(switch("Slideshow at the top of Home", settings.show_slides, |s, on| s.show_slides = on))],
            )
            .add("continue watching on home", [View::from(switch("Continue watching on Home", settings.show_continue, |s, on| s.show_continue = on))])
            .add(
                "youtube unified together one home search continue watching suggestions",
                (
                    switch("YouTube together with everything else", settings.unify_youtube, |s, on| s.unify_youtube = on),
                    explain("Home shows suggested videos, and Continue watching and the search at the top include YouTube. What you search for then also goes to YouTube."),
                ),
            )
            .add("next episodes in continue watching", [View::from(switch("Next episodes in Continue watching", settings.show_next, |s, on| s.show_next = on))])
            .add(
                "click in continue watching details source resume",
                [View::from(choice(
                    "A click in Continue watching",
                    200.0,
                    &["Shows the details", "Chooses a source"],
                    usize::from(settings.continue_plays),
                    |s, at| s.continue_plays = at == 1,
                ))],
            )
            .add(
                "new titles media servers jellyfin emby plex",
                [View::from(switch("New titles on your media servers", settings.server_rows, |s, on| s.server_rows = on))],
            )
            .add("rows on home order hide rename catalogues catalogs", [View::from(expander("Rows on Home", row_list.stack(8.0).into()))])
            .add(
                "blur hide pictures episodes not watched spoilers",
                [View::from(switch("Blur pictures of episodes you have not watched", settings.hide_unwatched, |s, on| s.hide_unwatched = on))],
            )
            .add(
                "upcoming future episodes dates tvmaze tmdb trakt",
                (
                    switch("Look up episodes that are still to come", settings.show_upcoming, |s, on| s.show_upcoming = on),
                    explain(
                        "Your add-on may not list them yet. Asks TMDB or Trakt if you have connected them, or else TVmaze, which then learns which series you open.",
                    ),
                ),
            )
            .add(
                "ratings rating sites order imdb rotten tomatoes metacritic mdblist",
                [View::from(expander(
                    "Rating sites on the details page",
                    StackPanel::new()
                        .spacing(8.0)
                        .children((
                            explain("These come from MDBList, which you can connect on the Account page."),
                            StackPanel::new().spacing(4.0).keyed_children(sites),
                        ))
                        .into(),
                ))],
            );
        group
    }
}

fn playback(settings: &Settings, hdr: bool) -> Group {
    let mut group = Group(Vec::new());
    let mut engine = Parts::new();
    engine
        .add("engine", choice("Video player", 200.0, &["VLC", "mpv"], usize::from(settings.use_mpv), |s, at| s.use_mpv = at == 1))
        .when(settings.use_mpv && player::mpv::find().is_none(), "missing", || {
            StackPanel::new()
                .spacing(8.0)
                .children((
                    explain("mpv needs its library, libmpv-2.dll, which is not on this PC yet. Until then videos play with VLC."),
                    button("Choose libmpv-2.dll", || {
                        if let Some(file) = native::pick(shell::window(), &Pick::File("libmpv-2.dll", &[".dll"])) {
                            if let Err(error) = player::mpv::install(&file) {
                                log(error);
                            }
                            services().settings.changed.raise(&());
                        }
                    }),
                ))
                .into()
        })
        .add("about", explain("Used from the next video on. Only mpv shows how much of a video is downloaded. Casting to a Chromecast always uses VLC."));
    let hdr_text = format!(
        "Used from the next video on, while HDR is turned on in Windows. {}",
        if hdr { "It is on for this screen." } else { "It is not on for this screen, so HDR videos are shown with ordinary colours." }
    );
    let hold = HOLD_SPEEDS.iter().position(|s| (s - settings.hold_speed).abs() < 0.01).unwrap_or(0);

    let name = player::other::name();
    let other_text = match &name {
        None => "For example VLC or MPC-HC. The player's More menu can then open a video there.".to_owned(),
        Some(name) => format!(
            "{name} is in the player's More menu. {} Torrents and links that need extra headers still play here.",
            if matches!(other_player(&settings.other_player), OtherPlayer::Unknown) {
                "Fernlight only learns how far you watched from VLC and mpv."
            } else {
                "While both are open, Fernlight notes how far you watched there."
            }
        ),
    };
    let mut buttons = Parts::new();
    buttons
        .add(
            "choose",
            button("Choose another video player", || {
                if let Some(file) = native::pick(shell::window(), &Pick::File("Programs", &[".exe"])) {
                    save(|s| s.other_player = file.to_string_lossy().into_owned());
                }
            }),
        )
        .when(name.is_some(), "forget", || {
            button("Forget it", || {
                save(|s| {
                    s.other_player.clear();
                    s.use_other_player = false;
                });
            })
            .into()
        });
    let mut other = Parts::new();
    other
        .add("buttons", buttons.line(8.0))
        .add("about", explain(&other_text))
        .when(name.is_some(), "always", || switch("Always play there", settings.use_other_player, |s, on| s.use_other_player = on).into());

    group
        .add("video player engine vlc mpv libmpv", [View::from(engine.stack(8.0))])
        .add("hardware decoding graphics card", [View::from(switch("Hardware decoding", settings.hardware_decoding, |s, on| s.hardware_decoding = on))])
        .add(
            "sharper small videos upscaling nvidia rtx intel super resolution",
            (
                choice("Sharper small videos (mpv only)", 200.0, &["Off", "NVIDIA RTX", "Intel"], settings.upscaling as usize, |s, at| {
                    s.upscaling = [Upscaling::Off, Upscaling::Nvidia, Upscaling::Intel][at.min(2)];
                }),
                explain(
                    "Lets the graphics card enlarge videos that are smaller than the window. It also has to be turned on in the driver's own app, and uses more power.",
                ),
            ),
        )
        .add("hdr high dynamic range", (switch("Show HDR videos in HDR (mpv only)", settings.hdr, |s, on| s.hdr = on), explain(&hdr_text)))
        .add(
            "refresh rate screen match full screen judder hz",
            (
                switch("Match the screen to the video in full screen", settings.match_refresh_rate, |s, on| s.match_refresh_rate = on),
                explain(
                    "Changes the refresh rate of the screen while a video fills it, so that movement is even. The screen may go black for a moment. \
                     Your usual rate comes back when you leave full screen.",
                ),
            ),
        )
        .add(
            "skip intros credits look up introdb",
            (
                switch("Look up when intros and credits are", settings.skip_times, |s, on| s.skip_times = on),
                explain(
                    "Asks introdb.app for each film and episode you play, so that service learns which one it is. \
                     Without it, the skip button still uses the chapters in the video.",
                ),
            ),
        )
        .add(
            "skip intros recaps automatically by itself",
            (switch("Skip intros and recaps by itself", settings.auto_skip, |s, on| s.auto_skip = on), explain("Each part is skipped once. Go back and it plays.")),
        )
        .add("next episode button credits", [View::from(switch("Offer the next episode during the credits", settings.offer_next, |s, on| s.offer_next = on))])
        .add(
            "play next episode by itself automatic autoplay",
            (
                switch("Play the next episode by itself", settings.auto_next, |s, on| s.auto_next = on),
                explain("Looks for a source like that of the episode before. After three episodes without a sign of you it asks whether you are still watching."),
            ),
        )
        .add(
            "youtube play next video by itself automatic autoplay suggestions",
            (
                switch("Play the next YouTube video by itself", settings.youtube_auto_next, |s, on| s.youtube_auto_next = on),
                explain("Goes on with what YouTube suggests after a video. After 15 videos without a sign of you it asks whether you are still watching."),
            ),
        )
        .add(
            "youtube hover mouse play preview card",
            (
                switch("Play YouTube videos on their cards while the mouse rests there", settings.youtube_hover_play, |s, on| s.youtube_hover_play = on),
                explain("Small and without sound. Asks YouTube for each of these videos, so turn it off if YouTube starts to refuse videos."),
            ),
        )
        .add(
            "previews pictures timeline thumbnails",
            (
                switch("Show pictures while pointing at the timeline", settings.previews, |s, on| s.previews = on),
                explain("Loads small parts of the video a second time, so it uses some more data. Not for torrents."),
            ),
        )
        .add("pause title description", [View::from(switch("Show title and description after 5 seconds on pause", settings.pause_info, |s, on| s.pause_info = on))])
        .add(
            "speed hold mouse button",
            [View::from(choice("Speed while you hold the mouse button on the video", 200.0, &["Off", "1.5×", "2×", "3×"], hold, |s, at| s.hold_speed = HOLD_SPEEDS[at.min(3)]))],
        )
        .add("another other video player external vlc mpv mpc open", [View::from(other.stack(8.0))]);
    group
}

fn sound(settings: &Settings) -> Group {
    let mut group = Group(Vec::new());
    group
        .add(
            "preferred audio languages sound language",
            [View::from(field("Preferred audio languages", "For example: en, ja", &settings.audio_language, |s, t| s.audio_language = t))],
        )
        .add(
            "preferred subtitle languages language",
            [View::from(field("Preferred subtitle languages", "For example: en", &settings.subtitle_language, |s, t| s.subtitle_language = t))],
        )
        .add(
            "subtitle appearance font size colour background",
            [View::from(
                Expander::new()
                    .header("Subtitle appearance")
                    .width(420.0)
                    .horizontal_alignment(HorizontalAlignment::Left)
                    .horizontal_content_alignment(HorizontalAlignment::Stretch)
                    .content(View::component::<StylePanel>(())),
            )],
        )
        .add("mix surround sound down to stereo", [View::from(switch("Mix surround sound down to stereo (mpv only)", settings.stereo, |s, on| s.stereo = on))])
        .add(
            "passthrough surround receiver dolby atmos dts truehd bitstream",
            (
                switch("Pass surround sound on to a receiver (mpv only)", settings.passthrough, |s, on| s.passthrough = on),
                explain(
                    "For a receiver or soundbar that decodes Dolby and DTS itself. Fernlight then cannot change the volume, and other apps stay silent while a video plays. \
                     Turning on stereo above switches this off.",
                ),
            ),
        );
    group
}

fn sources(settings: &Settings) -> Group {
    let mut group = Group(Vec::new());
    let mut play = Parts::new();
    play.add(
        "mode",
        choice(
            "When you press Play",
            320.0,
            &["Let me choose a source", "Play the first source", "Play the first source that matches"],
            settings.source_mode as usize,
            |s, at| s.source_mode = [SourceMode::Ask, SourceMode::First, SourceMode::Match][at.min(2)],
        ),
    );
    if settings.source_mode == SourceMode::Match {
        play.add("words", field("What it has to match", "For example: 4k hevc, 1080p -cam", &settings.source_words, |s, t| s.source_words = t)).add(
            "help",
            explain(
                "Commas separate wishes, best first. All words of a wish have to appear in the source, and words with a minus must not. If nothing matches, you choose.",
            ),
        );
    }
    let reuse = REUSE_HOURS.iter().position(|h| *h == settings.reuse_hours).unwrap_or(0);
    group
        .add("when you press play choose first source automatic match words", [View::from(play.stack(8.0))])
        .add(
            "use source from last time again reuse",
            [View::from(choice(
                "Use the source from last time again",
                320.0,
                &["Never", "For an hour", "For six hours", "For a day", "For a week"],
                reuse,
                |s, at| s.reuse_hours = REUSE_HOURS[at.min(4)],
            ))],
        )
        .add(
            "torrent sources torrents ip address",
            (switch("Torrent sources", settings.allow_torrents, |s, on| s.allow_torrents = on), explain(TORRENT_NOTICE)),
        )
        .add(
            "debrid service torbox premiumize real-debrid",
            (
                switch("Get torrents from your debrid service", settings.use_debrid, |s, on| s.use_debrid = on),
                explain(
                    "Uses TorBox, Premiumize or Real-Debrid if you have connected one on the Account page. This PC then does not join the torrent, \
                     and nobody sees your IP address except the service.",
                ),
            ),
        )
        .add(
            "downloads folder offline save",
            (
                body(&format!("Videos you save offline go to {}. Those already saved stay where they are.", download_folder(settings).display()))
                    .is_text_selection_enabled(true),
                button("Choose another folder", || {
                    if let Some(folder) = native::pick(shell::window(), &Pick::Folder) {
                        save(|s| s.download_folder = folder.to_string_lossy().into_owned());
                    }
                }),
            ),
        );
    group
}

fn windows(settings: &Settings) -> Group {
    let mut group = Group(Vec::new());
    group
        .add(
            "keep running next to the clock tray close window background",
            [View::from(switch("Keep running next to the clock when the window is closed", settings.close_to_tray, |s, on| s.close_to_tray = on))],
        )
        .add(
            "notifications new episodes",
            (
                switch("Tell me about new episodes", settings.notify_episodes, |s, on| s.notify_episodes = on),
                explain("A Windows notification when a series you follow has a new episode. Fernlight has to be running, for example next to the clock."),
            ),
        )
        .add(
            "taskbar jump list right-click menu continue watching",
            (
                ToggleSwitch::new().header("Continue watching in the taskbar menu").is_on(settings.jump_list).on_toggled(|on| {
                    save(|s| s.jump_list = on);
                    native::update_jump_list();
                }),
                explain("Right-click Fernlight on the taskbar to go on with a title. Windows keeps those names on this PC."),
            ),
        )
        .add(
            "game controller gamepad xbox",
            (
                switch("Use a game controller", settings.gamepad, |s, on| s.gamepad = on),
                explain(
                    "The left stick or the pad moves, A chooses and B goes back. In the player, A pauses, left and right jump, up and down change the volume, \
                     X switches subtitles, Y starts the next episode.",
                ),
            ),
        )
        .add(
            "open video files default app explorer file types",
            (
                explain("To open videos from Explorer with Fernlight, use Open with there, or make it the default app."),
                button("Default apps in Windows", || native::open("ms-settings:defaultapps")),
            ),
        );
    group
}

fn about() -> Group {
    let mut group = Group(Vec::new());
    group.add(
        "about version licence license",
        [View::from(body(&format!(
            "Fernlight {VERSION}, written in Rust with windows-rs and its reactor library (MIT or Apache 2.0). It is an independent app that works with the same add-ons as \
             Nuvio, and is not made or endorsed by the Nuvio project. Free software under the GNU GPL, version 3. Playback uses LibVLC by VideoLAN (LGPL 2.1 or later) and, \
             if you choose it, mpv (GPL, or LGPL 2.1 or later, depending on the build). Skip times come from IntroDB (introdb.app). \
             This product uses the TMDB API but is not endorsed or certified by TMDB."
        )))],
    );
    group
}
