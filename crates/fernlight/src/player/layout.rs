//! What the player looks like.

use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Instant;

use fernlight_core::models::Episode;
use fernlight_core::progress::PlaybackTarget;
use fernlight_core::youtube::YouTubeItem;
use windows_reactor::*;

use super::engine::{OFF, PictureFit};
use super::frame::{HEADER, Mode};
use super::view::*;
use super::{other, say};
use crate::picture::{Picture, PictureInput, shade};
use crate::services::{now, services, settings};
use crate::style_panel::StylePanel;
use crate::ui::*;
use crate::{actions, cards};

const CLEAR: Color = Color { a: 0, r: 0, g: 0, b: 0 };
const WHITE: Color = Color { a: 255, r: 255, g: 255, b: 255 };
const FADE: std::time::Duration = std::time::Duration::from_millis(200);
const MOST_CARDS: usize = 3;
const JUMP_FORWARD: &str = "F1 M 37.44,12.56 A 19,19 0 1 1 24,7 L 24,11 A 15,15 0 1 0 34.61,15.39 Z M 23,2.5 L 33,9 L 23,15.5 Z";
const JUMP_BACK: &str = "F1 M 10.56,12.56 A 19,19 0 1 0 24,7 L 24,11 A 15,15 0 1 1 13.39,15.39 Z M 25,2.5 L 15,9 L 25,15.5 Z";
/// How high the controls at the bottom are, with the shade behind them.
const BAR: f64 = 168.0;
/// How far the middle of the slider is from the lower edge.
const SLIDER_MIDDLE: f64 = 16.0 + 19.0 + 16.0;

type Vc<'a> = ViewContext<PlayerView>;

fn black(alpha: u8) -> Color {
    Color::argb(alpha, 0, 0, 0)
}

fn grey(alpha: u8) -> Color {
    Color::argb(alpha, 0x20, 0x20, 0x20)
}

/// Always with an hour or two digits of minutes, so that the text does not jump.
fn time(milliseconds: i64) -> String {
    if milliseconds < 600_000 { format!("0{}", clock(milliseconds)) } else { clock(milliseconds) }
}

fn delay_text(milliseconds: i32) -> String {
    let seconds = f64::from(milliseconds.abs()) / 1000.0;
    let sign = match milliseconds.signum() {
        1 => "+",
        -1 => "−",
        _ => "",
    };
    format!("{sign}{seconds:.1} s")
}

fn round_button(content: impl Into<View>, size: f64) -> Button {
    Button::new().style(ButtonStyle::Subtle).width(size).height(size).padding(0.0).content(content)
}

fn icon(code: &str, name: &str) -> Button {
    round_button(glyph(code, 22.0), 44.0).automation_name(name)
}

/// One line of a list, of which one is chosen.
fn row(name: &str, detail: &str, selected: bool, click: impl IntoUnitCallback) -> View {
    let mut words = Parts::new();
    words.add("name", one_line(TextBlock::new().text(name))).when(!detail.is_empty(), "detail", || one_line(quiet(detail)).into());
    let mark = Border::new().width(3.0).corner_radius(1.5).margin(Thickness::new(0.0, 8.0, 0.0, 8.0)).background(if selected { ThemeBrush::Accent.into() } else { Brush::from(CLEAR) });
    Button::new()
        .style(ButtonStyle::Subtle)
        .background(if selected { Color::argb(0x18, 255, 255, 255) } else { CLEAR })
        .padding(Thickness::new(4.0, 0.0, 8.0, 0.0))
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .horizontal_content_alignment(HorizontalAlignment::Stretch)
        .automation_name(&if selected { format!("{name}, selected") } else { name.to_owned() })
        .on_click(click)
        .content(
            Grid::new()
                .columns([GridLength::Auto, GridLength::Star(1.0)])
                .column_spacing(9.0)
                .children((mark, words.stack(0.0).grid_column(1).margin(Thickness::new(0.0, 8.0, 0.0, 8.0)).vertical_alignment(VerticalAlignment::Center))),
        )
        .into()
}

fn list(rows: Vec<View>, height: f64) -> View {
    let rows = rows.into_iter().enumerate().map(|(at, row)| keyed(at, row));
    ScrollViewer::new()
        .max_height(height)
        .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
        .content(StackPanel::new().spacing(2.0).margin(Thickness::new(0.0, 0.0, 12.0, 0.0)).keyed_children(rows))
        .into()
}

fn delay_box(delay: i32, changed: impl Fn(i32) + Clone + 'static) -> View {
    let step = |by: i32| {
        let changed = changed.clone();
        move || changed(delay + by)
    };
    let reset = changed.clone();
    Grid::new()
        .columns([GridLength::Star(1.0), GridLength::Auto, GridLength::Auto, GridLength::Auto])
        .column_spacing(4.0)
        .children((
            TextBlock::new().text("Delay").vertical_alignment(VerticalAlignment::Center),
            button("−", step(-100)).automation_name("Earlier").grid_column(1).tooltip("Earlier"),
            button(&delay_text(delay), move || reset(0)).width(84.0).grid_column(2).tooltip("Reset"),
            button("+", step(100)).automation_name("Later").grid_column(3).tooltip("Later"),
        ))
        .into()
}

impl PlayerView {
    pub fn draw(&self, context: &mut Vc) -> View {
        let (full, run) = (self.mode == Mode::Full, &self.run);
        let small = !full;
        let mut parts = Parts::new();
        parts.add("video", SwapChainPanel::new().element_ref(&self.surface.panel));
        parts.when(!run.started() || run.elsewhere().is_some(), "cover", || self.cover());
        parts.add("picture", self.picture(context));
        parts.when(full, "pause", || self.pause_text());
        parts.with(self.badge.as_ref(), "badge", |text| {
            Border::new()
                .margin(Thickness::new(0.0, 64.0, 0.0, 0.0))
                .padding(Thickness::xy(16.0, 6.0))
                .horizontal_alignment(HorizontalAlignment::Center)
                .vertical_alignment(VerticalAlignment::Top)
                .background(black(0xB3))
                .corner_radius(16.0)
                .is_hit_test_visible(false)
                .content(strong(text).automation_live_setting(AutomationLiveSetting::Polite))
                .into()
        });
        let ring = if full { 72.0 } else { 36.0 };
        parts.when(run.waiting, "ring", || {
            ProgressRing::new()
                .is_active(true)
                .width(ring)
                .height(ring)
                .horizontal_alignment(HorizontalAlignment::Center)
                .vertical_alignment(VerticalAlignment::Center)
                .is_hit_test_visible(false)
                .into()
        });
        parts.with(run.torrent_status().filter(|_| full), "torrent", |text| {
            TextBlock::new()
                .text(&text)
                .margin(Thickness::new(0.0, 130.0, 0.0, 0.0))
                .horizontal_alignment(HorizontalAlignment::Center)
                .vertical_alignment(VerticalAlignment::Center)
                .is_hit_test_visible(false)
                .into()
        });
        parts.with(run.elsewhere().filter(|_| full), "casting", |name| {
            StackPanel::new()
                .margin(Thickness::new(0.0, 0.0, 0.0, 280.0))
                .horizontal_alignment(HorizontalAlignment::Center)
                .vertical_alignment(VerticalAlignment::Center)
                .spacing(12.0)
                .children((
                    glyph("\u{EC15}", 56.0),
                    section(&format!("Playing on {name}")).text_alignment(TextAlignment::Center),
                    button("Play on this PC", context.callback(|()| PlayerMsg::CastHere)).horizontal_alignment(HorizontalAlignment::Center),
                ))
                .into()
        });
        // Another key makes them again, with the right brushes.
        parts.when(full && self.ready, if self.known { "controls" } else { "early controls" }, || self.controls(context));
        if full && (run.skip.is_some() || run.offers_next) {
            parts.add("skips", self.skips(context));
        }
        parts.when(full && run.hovered.is_some(), "hover", || self.hover_box());
        parts.when(small, "small", || self.small_controls(context));
        parts.when(small, "small progress", || {
            let (position, duration) = (run.position(), run.duration());
            let part = if duration > 0 { position as f64 / duration as f64 } else { 0.0 };
            ProgressBar::new().vertical_alignment(VerticalAlignment::Bottom).maximum(1.0).value(part).into()
        });
        parts.with(run.finished.as_ref().filter(|f| full && !f.hidden), "finished", |finished| self.finished(finished, context));
        parts.when(full && self.cast_panel, "cast", || self.cast_list(context));

        let mut look = Look { width: self.size.0, height: self.size.1, ..Look::default() };
        look.take(&settings());
        let sender = context.sender();
        let (hot, moved) = (self.hot.clone(), context.sender());
        let wheel_hot = self.hot.clone();
        let root = Border::new()
            .element_ref(&self.root)
            .is_tab_stop(true)
            .automation_name("Player")
            .background(black(255))
            .on_preview_key_down(self.keys(context.sender()))
            .on_pointer_moved(move |at: PointerEventInfo| {
                // WinUI also reports a move when something changes under a pointer that is standing still.
                let before = hot.pointer.get();
                if before.is_some_and(|(x, y)| (x - at.window_x).abs() + (y - at.window_y).abs() < 2.0) {
                    return;
                }
                // The first one only says where the pointer was when the window opened.
                if before.is_some() {
                    hot.attended.set(true);
                }
                hot.pointer.set(Some((at.window_x, at.window_y)));
                hot.active.set(Instant::now());
                if !hot.awake.get() {
                    moved.send(PlayerMsg::Woken);
                }
            })
            .on_pointer_entered(context.callback(|_: PointerEventInfo| PlayerMsg::PointerIn(true)))
            .on_pointer_exited(context.callback(|_: PointerEventInfo| PlayerMsg::PointerIn(false)))
            .on_pointer_wheel_changed(move |at: PointerEventInfo| {
                if wheel_hot.over.get() || wheel_hot.panel.get() || at.wheel_delta == 0 || at.is_horizontal_mouse_wheel {
                    return;
                }
                // Fine wheels and touchpads send many small steps.
                sender.send(PlayerMsg::Wheel(if at.wheel_delta.abs() >= 120 { 5 * at.wheel_delta.signum() } else { at.wheel_delta.signum() }));
            })
            .drop_policy(DragDropPolicy::new().storage_items(DragDropAction::new(DragDropOperation::Copy)))
            .on_drop({
                let sender = context.sender();
                move |data: DroppedData| {
                    if let DroppedData::StorageItems(items) = data
                        && let Some(first) = items.into_iter().find(|i| !i.path.is_empty())
                    {
                        sender.send(PlayerMsg::Dropped(first.path));
                    }
                }
            })
            .content(parts.grid());
        provide(&LOOK, look, root)
    }

    /// Covers the picture until it starts, and while the video plays on another screen.
    fn cover(&self) -> View {
        let item = &self.run.request.target.item;
        let url = item.background.clone().or_else(|| item.poster.clone());
        let art = View::component::<Picture>(PictureInput { url, width: 1280, keep: true, ..Default::default() });
        Border::new().background(black(255)).is_hit_test_visible(false).content(Border::new().opacity(0.35).content(art)).into()
    }

    /// Catches clicks on the picture without also catching them on the controls.
    fn picture(&self, context: &Vc) -> View {
        let sender = context.sender();
        Border::new()
            .background(CLEAR)
            .capture_pointer_on_press(true)
            .on_pointer_pressed(move |at: PointerEventInfo| {
                if at.is_left_button_pressed {
                    sender.send(PlayerMsg::Pressed);
                }
            })
            .on_pointer_released(context.callback(|_: PointerEventInfo| PlayerMsg::Released))
            .on_double_tapped(context.callback(|()| PlayerMsg::DoubleTapped))
            .into()
    }

    /// What this was again, after a while on pause.
    fn pause_text(&self) -> View {
        let target = &self.run.request.target;
        let about = target.episode.as_ref().and_then(|e| e.overview.clone()).or_else(|| target.item.description.clone()).unwrap_or_default();
        let subtitle = target.subtitle();
        let mut words = Parts::new();
        words
            .add("title", title(&target.item.name).max_lines(2).text_wrapping(TextWrapping::Wrap).text_trimming(TextTrimming::CharacterEllipsis))
            .when(!subtitle.is_empty(), "episode", || one_line(strong(&subtitle)).into())
            .add("text", body(&about).max_lines(6).text_trimming(TextTrimming::CharacterEllipsis));
        Border::new()
            .background(black(0x99))
            .is_hit_test_visible(false)
            .opacity_transition(std::time::Duration::from_millis(300))
            .opacity(if self.pause_info { 1.0 } else { 0.0 })
            .content(
                words.stack(8.0).max_width(640.0).margin(48.0).horizontal_alignment(HorizontalAlignment::Left).vertical_alignment(VerticalAlignment::Center),
            )
            .into()
    }

    fn controls(&self, context: &Vc) -> View {
        let run = &self.run;
        let over = |view: View| -> Border {
            Border::new()
                .on_pointer_entered(context.callback(|_: PointerEventInfo| PlayerMsg::Over(true)))
                .on_pointer_exited(context.callback(|_: PointerEventInfo| PlayerMsg::Over(false)))
                .background(CLEAR)
                .content(view)
        };
        let mut parts = Parts::new();
        // Moves the window. Windows draws its buttons on the right end.
        parts.add(
            "header",
            Border::new().height(HEADER).background(grey(0x99)).content(
                one_line(strong(&run.request.target.item.name))
                    .margin(Thickness::xy(150.0, 0.0))
                    .horizontal_alignment(HorizontalAlignment::Center)
                    .vertical_alignment(VerticalAlignment::Center),
            ),
        );
        parts.add(
            "volume",
            over(self.volume(context)).grid_row(1).margin(Thickness::new(24.0, 16.0, 0.0, 0.0)).horizontal_alignment(HorizontalAlignment::Left).vertical_alignment(VerticalAlignment::Top),
        );
        parts.with(self.notice.as_ref(), "notice", |text| {
            Border::new()
                .grid_row(1)
                .max_width(560.0)
                .margin(Thickness::new(0.0, 12.0, 0.0, 0.0))
                .horizontal_alignment(HorizontalAlignment::Center)
                .vertical_alignment(VerticalAlignment::Top)
                .background(ThemeBrush::SolidBackground)
                .corner_radius(4.0)
                .content(InfoBar::new().severity(InfoBarSeverity::Warning).message(text).is_open(true).on_closed(context.callback(|()| PlayerMsg::Unsay)))
                .into()
        });
        parts.add("bar", over(self.bar(context)).grid_row(2));
        // The ring takes the place of the large play button.
        parts.when(!run.waiting && !run.over(), "center", || {
            Border::new()
                .grid_row_span(3)
                .horizontal_alignment(HorizontalAlignment::Center)
                .vertical_alignment(VerticalAlignment::Center)
                .content(over(self.center(context)))
                .into()
        });
        Border::new()
            .opacity_transition(FADE)
            .opacity(if self.awake { 1.0 } else { 0.0 })
            .is_hit_test_visible(self.awake)
            .content(parts.grid().rows([GridLength::Auto, GridLength::Star(1.0), GridLength::Auto]))
            .into()
    }

    fn volume(&self, context: &Vc) -> View {
        let (got, lost) = (self.hot.clone(), self.hot.clone());
        let slider = Slider::new().width(140.0).automation_name("Volume").maximum(100.0).value(self.volume).on_value_changed(context.callback(PlayerMsg::Volume));
        StackPanel::new()
            .orientation(Orientation::Horizontal)
            .spacing(8.0)
            .children((
                Border::new()
                    .vertical_alignment(VerticalAlignment::Center)
                    .on_got_focus(move |_: FocusEventInfo| got.on_volume.set(true))
                    .on_lost_focus(move |_: FocusEventInfo| lost.on_volume.set(false))
                    .content(slider),
                icon(if self.volume > 0.0 { "\u{E767}" } else { "\u{E74F}" }, "Mute").on_click(context.callback(|()| PlayerMsg::Do(Command::Mute))).tooltip("Mute (M)"),
            ))
            .into()
    }

    fn center(&self, context: &Vc) -> View {
        let jump = |data: &str, name: &str, tip: &str, command: Command| {
            let face = Grid::new().width(48.0).height(48.0).children((
                PathIcon::new().data(data),
                TextBlock::new()
                    .text("10")
                    .font_size(15.0)
                    .font_weight(weight(700))
                    .margin(Thickness::new(0.0, 4.0, 0.0, 0.0))
                    .horizontal_alignment(HorizontalAlignment::Center)
                    .vertical_alignment(VerticalAlignment::Center),
            ));
            round_button(face, 72.0).automation_name(name).on_click(context.callback(move |()| PlayerMsg::Do(command))).tooltip(tip)
        };
        StackPanel::new()
            .orientation(Orientation::Horizontal)
            .spacing(16.0)
            .children((
                jump(JUMP_BACK, "Back 10 seconds", "Back 10 seconds (Left)", Command::Back),
                round_button(glyph(self.play_glyph(), 56.0), 96.0)
                    .automation_name("Play or pause")
                    .on_click(context.callback(|()| PlayerMsg::Do(Command::TogglePlay)))
                    .tooltip("Play or pause (Space)"),
                jump(JUMP_FORWARD, "Forward 10 seconds", "Forward 10 seconds (Right)", Command::Forward),
            ))
            .into()
    }

    fn play_glyph(&self) -> &'static str {
        if self.run.playing { "\u{F8AE}" } else { "\u{F5B0}" }
    }

    fn bar(&self, context: &Vc) -> View {
        let run = &self.run;
        let target = &run.request.target;
        let heading = join([Some(target.item.name.clone()), Some(target.subtitle()), run.shows_hdr.then(|| "HDR".to_owned())]);
        let top = Grid::new().columns([GridLength::Star(1.0), GridLength::Auto]).column_spacing(16.0).children((
            one_line(TextBlock::new().text(&heading)).font_size(18.0).vertical_alignment(VerticalAlignment::Center),
            self.buttons(context).grid_column(1).margin(Thickness::new(0.0, 0.0, -10.0, 0.0)),
        ));
        let (duration, shown) = (run.duration(), self.drag.unwrap_or(run.position()));
        let left = if duration > 0 { format!("-{}", time((duration - shown).max(0))) } else { String::new() };
        let sender = context.sender();
        let slider = Border::new()
            .background(CLEAR)
            .on_pointer_moved(move |at: PointerEventInfo| {
                sender.send(PlayerMsg::Hover(Some(at.x)));
            })
            .on_pointer_exited(context.callback(|_: PointerEventInfo| PlayerMsg::Hover(None)))
            .content(
                Slider::new()
                    .automation_name("Position")
                    .is_enabled(duration > 0)
                    .step_frequency(SLIDER_STEP)
                    .maximum(duration.max(1) as f64)
                    .value(shown.min(duration.max(1)) as f64)
                    .on_value_changed(context.callback(PlayerMsg::Slid)),
            );
        let mut line = Parts::new();
        // How far the video has been downloaded, behind the slider.
        line.when(run.buffered > 0.0, "buffered", || {
            Border::new()
                .width(self.place_of((run.buffered * duration as f64) as i64).max(0.0))
                .height(4.0)
                .corner_radius(2.0)
                .horizontal_alignment(HorizontalAlignment::Left)
                .vertical_alignment(VerticalAlignment::Center)
                .background(Color::argb(0x80, 255, 255, 255))
                .into()
        });
        line.add("slider", slider);
        // A line where each chapter begins, except the first.
        let marks: Vec<View> = run
            .chapters
            .iter()
            .filter(|c| c.start_ms > 0 && c.start_ms < duration && run.tv.is_none())
            .map(|c| Rectangle::new().width(2.0).height(10.0).fill(WHITE).opacity(0.8).canvas_left(self.place_of(c.start_ms) - 1.0).into())
            .collect();
        line.when(!marks.is_empty(), "marks", || Canvas::new().height(10.0).vertical_alignment(VerticalAlignment::Center).is_hit_test_visible(false).children(marks).into());
        let times = Grid::new().children((strong(&time(shown)).horizontal_alignment(HorizontalAlignment::Left), strong(&left).horizontal_alignment(HorizontalAlignment::Right)));
        let content = StackPanel::new().margin(Thickness::new(28.0, 56.0, 28.0, 16.0)).children((top, line.grid().height(32.0), times));
        Grid::new().children((Image::new().source_data(shade()).height(BAR).stretch(Stretch::Fill).is_hit_test_visible(false), content)).into()
    }

    fn buttons(&self, context: &Vc) -> StackPanel {
        let run = &self.run;
        let here = run.tv.is_none();
        let above = |view: View| Flyout::rich(view).placement(FlyoutPlacement::Top);
        let mut parts = Parts::new();
        parts.when(run.request.target.episode.is_some() && run.request.episodes.len() > 1, "episodes", || {
            icon("\u{E8FD}", "Episodes").tooltip("Episodes").flyout_with(above(self.episodes(context)))
        });
        parts.when(run.request.video.is_some(), "suggestions", || {
            icon("\u{E8FD}", "Suggested videos").tooltip("Suggested videos").flyout_with(above(self.suggestions(context)))
        });
        parts.add("subtitles", icon("\u{ED1E}", "Subtitles").is_enabled(here).tooltip("Subtitles").flyout_with(above(self.subtitle_panel(context))));
        parts.add("audio", icon("\u{E9E9}", "Audio").is_enabled(here).tooltip("Audio").flyout_with(above(self.audio_panel(context))));
        parts.add(
            "small",
            icon("\u{EE49}", "Picture in picture")
                .is_enabled(run.elsewhere().is_none())
                .on_click(context.callback(|()| PlayerMsg::SetMode(Mode::PictureInPicture)))
                .tooltip("Picture in picture (P)"),
        );
        parts.add("more", icon("\u{E712}", "More").tooltip("More").menu(self.more(context)));
        parts.line(0.0)
    }

    fn episodes(&self, context: &Vc) -> View {
        let run = &self.run;
        let target = &run.request.target;
        let mut seasons: Vec<i32> = run.request.episodes.iter().map(|e| e.season.unwrap_or(1)).collect();
        seasons.sort_by_key(|s| if *s == 0 { i32::MAX } else { *s });
        seasons.dedup();
        let present = seasons.iter().position(|s| *s == target.season().unwrap_or(1)).unwrap_or(0);
        let at = run.season.filter(|s| *s < seasons.len()).unwrap_or(present);
        let season = seasons.get(at).copied().unwrap_or(1);
        let names: Vec<String> = seasons.iter().map(|s| if *s == 0 { "Specials".into() } else { format!("Season {s}") }).collect();
        let shown = run.request.episodes.iter().filter(|e| e.season.unwrap_or(1) == season && e.is_released(now()));
        let rows = shown.map(|episode| {
            let here = episode.id == target.video_id;
            let progress = services().progress.find(&PlaybackTarget::episode(target.item.clone(), episode.clone()));
            let detail = match progress {
                _ if here => "Playing now".into(),
                Some(p) if p.completed => "Watched".into(),
                Some(p) => left(&p),
                None => String::new(),
            };
            let chosen: Rc<Episode> = Rc::new(episode.clone());
            row(&UpNext::Episode(episode.clone()).name(), &detail, here, context.callback(move |()| PlayerMsg::Episode(Box::new((*chosen).clone()))))
        });
        let rows = rows.collect();
        let choose = context.sender();
        StackPanel::new()
            .width(360.0)
            .spacing(12.0)
            .children((
                ComboBox::new()
                    .automation_name("Season")
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .items_source(names.iter().map(String::as_str))
                    .selected_index(at)
                    .on_selection_changed(move |to: Option<usize>| {
                        if let Some(to) = to.filter(|to| *to != at) {
                            choose.send(PlayerMsg::Season(to));
                        }
                    }),
                list(rows, 360.0),
            ))
            .into()
    }

    fn suggestions(&self, context: &Vc) -> View {
        let run = &self.run;
        let mut parts = Parts::new();
        parts.add(
            "switch",
            ToggleSwitch::new().header("Play the next video by itself").is_on(settings().youtube_auto_next).on_toggled(context.callback(PlayerMsg::PlaysNext)),
        );
        parts.when(run.suggestions.is_empty(), "none", || body("YouTube has no suggestions for this video.").max_width(300.0).into());
        parts.when(!run.suggestions.is_empty(), "cards", || {
            let cards = run.suggestions.iter().map(|v| keyed(v.id.as_str(), cards::youtube(YouTubeItem::Video(v.clone()), true)));
            ScrollViewer::new()
                .max_height(420.0)
                .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
                .content(StackPanel::new().spacing(8.0).margin(Thickness::new(0.0, 0.0, 12.0, 0.0)).keyed_children(cards))
                .into()
        });
        parts.stack(12.0).into()
    }

    fn subtitle_panel(&self, context: &Vc) -> View {
        let run = &self.run;
        let mut parts = Parts::new();
        parts.add("tabs", tabs(&["Subtitles", "Appearance"], self.subtitle_tab, context.callback(PlayerMsg::SubtitleTab)));
        if self.subtitle_tab == 1 {
            parts.add(
                "style",
                ScrollViewer::new()
                    .max_height(380.0)
                    .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
                    .content(Border::new().padding(Thickness::new(0.0, 0.0, 16.0, 0.0)).content(View::component::<StylePanel>(()))),
            );
            return parts.stack(12.0).width(340.0).into();
        }
        // An add-on's file becomes one more track once it is loaded. It is listed under its own name below.
        let mut rows = Vec::new();
        let mut any = false;
        for track in &run.subtitles {
            let selected = track.selected && run.chosen_subtitle.is_none();
            let id = track.id;
            any |= selected;
            rows.push(row(&track.name, "In the video", selected, context.callback(move |()| PlayerMsg::Subtitle(id))));
        }
        let mut groups: BTreeMap<String, Vec<_>> = BTreeMap::new();
        for track in run.other_subtitles() {
            groups.entry(track.language.clone()).or_default().push(track);
        }
        for (language, tracks) in groups {
            for (at, track) in tracks.into_iter().enumerate() {
                let selected = run.chosen_subtitle.as_ref().is_some_and(|c| c.url == track.url);
                any |= selected;
                let name = track.name.clone().unwrap_or_else(|| format!("{language} {}", at + 1));
                rows.push(row(&name, &format!("{language}, a separate file"), selected, context.callback(move |()| PlayerMsg::SubtitleFile(track.clone()))));
            }
        }
        rows.insert(0, row("Off", "", !any, context.callback(|()| PlayerMsg::Subtitle(OFF))));
        parts.add("tracks", list(rows, 300.0));
        let sender = context.sender();
        parts.add("delay", delay_box(run.subtitle_delay, move |delay| _ = sender.send(PlayerMsg::SubtitleDelay(delay))));
        // Subtitles inside the video fit it already.
        parts.when(run.chosen_subtitle.is_some(), "match", || {
            button("Match these subtitles to the sound", context.callback(|()| PlayerMsg::Match))
                .is_enabled(!run.syncing)
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .into()
        });
        parts.with(run.sync_text.filter(|_| run.chosen_subtitle.is_some()), "matched", |text| quiet(text).text_wrapping(TextWrapping::Wrap).into());
        parts.stack(12.0).width(340.0).into()
    }

    fn audio_panel(&self, context: &Vc) -> View {
        let run = &self.run;
        let mut rows = vec![row("Off", "", !run.audio.iter().any(|t| t.selected), context.callback(|()| PlayerMsg::Audio(OFF)))];
        rows.extend(run.audio.iter().map(|track| {
            let id = track.id;
            row(&track.name, "", track.selected, context.callback(move |()| PlayerMsg::Audio(id)))
        }));
        let sender = context.sender();
        StackPanel::new()
            .width(320.0)
            .spacing(12.0)
            .children((
                strong("Audio"),
                list(rows, 260.0),
                delay_box(run.audio_delay, move |delay| _ = sender.send(PlayerMsg::AudioDelay(delay))),
                Slider::new()
                    .header("Boost quiet sound")
                    .maximum(200.0)
                    .minimum(100.0)
                    .step_frequency(10.0)
                    .value(self.boost)
                    .on_value_changed(context.callback(PlayerMsg::Boost)),
            ))
            .into()
    }

    /// Everything that has no button of its own.
    fn more(&self, context: &Vc) -> Menu {
        let run = &self.run;
        let here = run.tv.is_none();
        let send = |message: fn() -> PlayerMsg| {
            let sender = context.sender();
            move || _ = sender.send(message())
        };
        let mut menu = Choices::new();
        if let Some(next) = &run.next {
            menu.add(&format!("Next episode: {}", next.label()), send(|| PlayerMsg::ChooseNext));
        }
        if run.next_video.is_some() {
            menu.add("Next video", send(|| PlayerMsg::Do(Command::Next)));
        }
        if run.request.source.is_some() {
            menu.add("Choose another source", send(|| PlayerMsg::ChooseSource));
        }
        if here && run.chapters.len() > 1 {
            menu.sub("Chapters", |list| {
                let ends = run.chapters.iter().skip(1).map(|c| c.start_ms).chain([i64::MAX]);
                for (chapter, end) in run.chapters.iter().zip(ends) {
                    let (sender, start) = (context.sender(), chapter.start_ms);
                    let present = run.position() >= start && run.position() < end;
                    list.pick(&format!("{}  {}", time(start), chapter.name), present, move || _ = sender.send(PlayerMsg::SeekTo(start)));
                }
            });
        }
        if run.torrent.is_none()
            && run.request.video.is_none()
            && let Some(name) = other::name()
            && other::can_play(&run.url(), run.source.as_ref())
        {
            menu.add(&format!("Open in {name}"), send(|| PlayerMsg::OpenElsewhere));
        }
        if let Some(youtube) = run.youtube.as_ref().filter(|y| here && y.heights.len() > 1) {
            menu.sub("Quality", |list| {
                for height in youtube.heights.iter().copied() {
                    let sender = context.sender();
                    list.pick(&format!("{height}p"), height == youtube.height, move || _ = sender.send(PlayerMsg::Quality(height)));
                }
            });
        }
        if let Some(video) = &run.request.video {
            actions::add_channel(&mut menu, video, say, true);
        }
        if here {
            menu.sub("Speed", |list| {
                for speed in SPEEDS {
                    let sender = context.sender();
                    list.pick(&format!("{speed}×"), speed == run.speed, move || _ = sender.send(PlayerMsg::Speed(speed)));
                }
            });
            menu.sub("Picture", |list| {
                for (fit, about) in
                    [(PictureFit::Fit, "Show all of it"), (PictureFit::Fill, "Fill the window and crop"), (PictureFit::Stretch, "Stretch to the window")]
                {
                    let sender = context.sender();
                    list.pick(about, fit == run.fit, move || _ = sender.send(PlayerMsg::Fit(fit)));
                }
            });
        }
        menu.line();
        // The picture and the sound come apart, which TVs cannot put together.
        if run.request.video.is_none() {
            menu.add("Cast to a TV…", send(|| PlayerMsg::CastPanel(true)));
        }
        if run.elsewhere().is_none() {
            menu.add("Mini player in the app", send(|| PlayerMsg::SetMode(Mode::Mini)));
        }
        menu.add(if self.hot.full_screen.get() { "Leave full screen" } else { "Full screen" }, send(|| PlayerMsg::Do(Command::FullScreen)));
        menu.menu()
    }

    /// Also there while the other controls rest.
    fn skips(&self, context: &Vc) -> View {
        let run = &self.run;
        let mut parts = Parts::new();
        parts.with(run.skip, "skip", |(label, _)| {
            button(label, context.callback(|()| PlayerMsg::Skip)).padding(Thickness::xy(20.0, 10.0)).background(grey(0xB3)).into()
        });
        parts.when(run.offers_next, "next", || {
            let (name, tip) = if run.request.video.is_some() { ("Next video", "Next video (N)") } else { ("Next episode", "Next episode (N)") };
            Button::new()
                .style(ButtonStyle::Accent)
                .padding(Thickness::xy(20.0, 10.0))
                .automation_name(name)
                .on_click(context.callback(|()| PlayerMsg::Do(Command::Next)))
                .content(StackPanel::new().orientation(Orientation::Horizontal).spacing(10.0).children((glyph("\u{E893}", 16.0), TextBlock::new().text(name))))
                .tooltip(tip)
        });
        parts
            .line(8.0)
            .margin(Thickness::new(0.0, 0.0, 28.0, 150.0))
            .horizontal_alignment(HorizontalAlignment::Right)
            .vertical_alignment(VerticalAlignment::Bottom)
            .into()
    }

    /// What is at the place under the pointer.
    fn hover_box(&self) -> View {
        let run = &self.run;
        let at = run.hovered.unwrap_or_default();
        let chapter = run.chapters.iter().rfind(|c| c.start_ms <= at && run.tv.is_none()).map(|c| c.name.as_str()).filter(|n| !n.is_empty());
        let width = if run.preview.is_some() || chapter.is_some() { 248.0 } else { 80.0 };
        let mut parts = Parts::new();
        parts.with(run.preview.clone(), "preview", |picture| {
            Border::new().corner_radius(4.0).content(Image::new().source_data(picture).width(240.0).height(136.0).stretch(Stretch::Uniform)).into()
        });
        parts.with(chapter, "chapter", |name| {
            one_line(TextBlock::new().text(name)).font_size(12.0).margin(Thickness::new(8.0, 4.0, 8.0, 0.0)).horizontal_alignment(HorizontalAlignment::Center).into()
        });
        parts.add("time", strong(&time(at)).margin(Thickness::new(8.0, 2.0, 8.0, 4.0)).horizontal_alignment(HorizontalAlignment::Center));
        let left = (28.0 + self.place_of(at) - width / 2.0).clamp(8.0, (self.size.0 - width - 8.0).max(8.0));
        Border::new()
            .width(width)
            .padding(4.0)
            .margin(Thickness::new(left, 0.0, 0.0, SLIDER_MIDDLE + 24.0))
            .horizontal_alignment(HorizontalAlignment::Left)
            .vertical_alignment(VerticalAlignment::Bottom)
            .background(grey(0xE6))
            .corner_radius(8.0)
            .is_hit_test_visible(false)
            .content(parts.stack(0.0))
            .into()
    }

    /// The few controls that fit when the player is small.
    fn small_controls(&self, context: &Vc) -> View {
        let target = &self.run.request.target;
        let heading = join([Some(target.item.name.clone()), target.episode.as_ref().map(Episode::label)]);
        let corner = |code: &str, name: &str, message: fn() -> PlayerMsg| round_button(glyph(code, 16.0), 44.0).automation_name(name).on_click(context.callback(move |()| message()));
        let content = Grid::new().children((
            Border::new().background(CLEAR).on_pointer_released(context.callback(|_: PointerEventInfo| PlayerMsg::SetMode(Mode::Full))),
            corner("\u{EE47}", "Back to the player", || PlayerMsg::SetMode(Mode::Full))
                .margin(4.0)
                .horizontal_alignment(HorizontalAlignment::Left)
                .vertical_alignment(VerticalAlignment::Top)
                .tooltip("Back to the player"),
            corner("\u{E711}", "Stop", || PlayerMsg::Close)
                .margin(4.0)
                .horizontal_alignment(HorizontalAlignment::Right)
                .vertical_alignment(VerticalAlignment::Top)
                .tooltip("Stop"),
            round_button(glyph(self.play_glyph(), 28.0), 44.0)
                .automation_name("Play or pause")
                .on_click(context.callback(|()| PlayerMsg::Do(Command::TogglePlay)))
                .horizontal_alignment(HorizontalAlignment::Center)
                .vertical_alignment(VerticalAlignment::Center),
            one_line(quiet(&heading)).margin(12.0).horizontal_alignment(HorizontalAlignment::Left).vertical_alignment(VerticalAlignment::Bottom).is_hit_test_visible(false),
        ));
        Border::new()
            .background(black(0x80))
            .opacity_transition(std::time::Duration::from_millis(150))
            .opacity(if self.pointer_in { 1.0 } else { 0.0 })
            .content(content)
            .into()
    }

    fn finished(&self, finished: &Finished, context: &Vc) -> View {
        let run = &self.run;
        let mut buttons = Parts::new();
        buttons.when(!finished.action.is_empty(), "action", || accent_button(finished.action, context.callback(|()| PlayerMsg::FinishedAction)).into());
        buttons.when(finished.stops, "stop", || button("Cancel", context.callback(|()| PlayerMsg::FinishedStop)).into());
        buttons.add("close", button("Close", context.callback(|()| PlayerMsg::Close)));
        let mut parts = Parts::new();
        parts
            .add("text", body(&finished.text).font_weight(weight(600)).max_width(460.0).text_alignment(TextAlignment::Center).horizontal_alignment(HorizontalAlignment::Center))
            .add("buttons", buttons.line(8.0).horizontal_alignment(HorizontalAlignment::Center));
        // As many as there is room for.
        let width = 300.0 * f64::from(settings().poster_percent) / 100.0 + 16.0;
        let count = if self.size.1 < 520.0 { 0 } else { (((self.size.0 - 160.0) / width).max(0.0) as usize).min(MOST_CARDS) };
        if finished.cards && count > 0 && !run.suggestions.is_empty() {
            let cards = run.suggestions.iter().take(count).map(|v| keyed(v.id.as_str(), cards::youtube(YouTubeItem::Video(v.clone()), true)));
            parts.add("cards", StackPanel::new().orientation(Orientation::Horizontal).spacing(4.0).horizontal_alignment(HorizontalAlignment::Center).keyed_children(cards));
        }
        Border::new()
            .padding(32.0)
            .horizontal_alignment(HorizontalAlignment::Center)
            .vertical_alignment(VerticalAlignment::Center)
            .background(ThemeBrush::SolidBackground)
            .border_brush(ThemeBrush::CardStroke)
            .border_thickness(1.0)
            .corner_radius(8.0)
            .content(parts.stack(20.0))
            .into()
    }

    /// Where the video can play. Reactor cannot open a menu by itself, so this is a panel over the picture.
    fn cast_list(&self, context: &Vc) -> View {
        let run = &self.run;
        let mut rows = vec![row("This PC", "", run.elsewhere().is_none(), context.callback(|()| PlayerMsg::CastHere))];
        for device in &self.chromecasts {
            let chosen = device.clone();
            let selected = run.chromecast.as_ref().is_some_and(|c| std::sync::Arc::ptr_eq(c, device));
            rows.push(row(&device.name, "Chromecast", selected, context.callback(move |()| PlayerMsg::CastTo(chosen.clone()))));
        }
        for device in &self.tvs {
            let chosen = device.clone();
            let selected = run.tv.as_ref().is_some_and(|tv| tv.device.id == device.id);
            rows.push(row(&device.name, "UPnP", selected, context.callback(move |()| PlayerMsg::CastToTv(Box::new(chosen.clone())))));
        }
        let text = match (self.searching_tvs, rows.len() > 1) {
            (true, false) => "Looking for TVs on your network…",
            (true, true) => "Still looking for more…",
            (false, false) => "No TVs found. Open this menu again to look again",
            (false, true) => "Open this menu again to look for more",
        };
        let panel = Border::new()
            .width(340.0)
            .padding(20.0)
            .horizontal_alignment(HorizontalAlignment::Center)
            .vertical_alignment(VerticalAlignment::Center)
            .background(ThemeBrush::SolidBackground)
            .border_brush(ThemeBrush::CardStroke)
            .border_thickness(1.0)
            .corner_radius(8.0)
            .content(StackPanel::new().spacing(12.0).children((
                strong("Cast to a TV"),
                list(rows, 300.0),
                quiet(text).text_wrapping(TextWrapping::Wrap),
                button("Close", context.callback(|()| PlayerMsg::CastPanel(false))).horizontal_alignment(HorizontalAlignment::Right),
            )));
        Grid::new()
            .children((Border::new().background(black(0x66)).on_pointer_released(context.callback(|_: PointerEventInfo| PlayerMsg::CastPanel(false))), panel))
            .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_keep_their_width() {
        assert_eq!([time(0), time(65_000), time(600_000), time(3_725_000)], ["00:00", "01:05", "10:00", "1:02:05"]);
    }

    #[test]
    fn delays_have_a_sign() {
        assert_eq!([delay_text(0), delay_text(1_500), delay_text(-200)], ["0.0 s", "+1.5 s", "−0.2 s"]);
    }
}
