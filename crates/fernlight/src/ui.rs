//! What all pages are built from.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::LazyLock;
use std::time::Duration;

use fernlight_core::models::{ArtworkShape, MediaItem};
use fernlight_core::progress::ProgressEntry;
use fernlight_core::storage::Settings;
use fernlight_core::util::spawn;
use windows_reactor::*;

// Work in the background

/// Work that stops when nobody waits for it any more.
pub struct Job(tokio::task::AbortHandle);

impl Job {
    pub fn run(work: impl Future<Output = ()> + Send + 'static) -> Self {
        Self(spawn(work).abort_handle())
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Runs work in the background, and sends what it answers to a component.
pub fn job<M: Send + 'static>(done: ComponentCompletion<M>, work: impl Future<Output = M> + Send + 'static) -> Job {
    Job(spawn(async move {
        done.complete(work.await);
    })
    .abort_handle())
}

/// The same for work that may take only so long.
pub async fn within<T>(limit: Duration, work: impl Future<Output = T>) -> Option<T> {
    tokio::time::timeout(limit, work).await.ok()
}

/// Runs something on the thread of the windows, where the caller already is, after what is happening now.
pub fn work<M: Send + 'static>(context: &ComponentContext<'_, impl Component<Message = M>>, work: impl Future<Output = M> + Send + 'static) -> Job {
    job(context.completion(), work)
}

// What everything on the screen depends on

/// The room there is, and how the user wants things to look.
#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    /// Of the page.
    pub width: f64,
    pub height: f64,
    pub dark: bool,
    pub black: bool,
    pub percent: i32,
    pub corner: i32,
    pub hide_text: bool,
}

impl Default for Look {
    fn default() -> Self {
        Self { width: 1000.0, height: 700.0, dark: true, black: false, percent: 100, corner: 8, hide_text: false }
    }
}

impl Look {
    pub fn take(&mut self, settings: &Settings) {
        self.black = settings.theme == "Black";
        (self.percent, self.corner, self.hide_text) = (settings.poster_percent, settings.poster_corner, settings.hide_poster_text);
    }

    /// The size of a picture on a card.
    pub fn art(&self, shape: ArtworkShape) -> (f64, f64) {
        let (width, height) = match shape {
            ArtworkShape::Square => (180, 180),
            ArtworkShape::Landscape => (300, 169),
            ArtworkShape::Poster => (150, 225),
        };
        (f64::from(width * self.percent / 100), f64::from(height * self.percent / 100))
    }

    /// What pages keep free at both sides, together.
    pub fn inner(&self) -> f64 {
        (self.width - 72.0).max(200.0)
    }

    /// How many cards of this width fit next to each other.
    pub fn across(&self, width: f64, gap: f64) -> usize {
        (((self.inner() + gap) / (width + gap)) as usize).max(1)
    }

    pub fn soft(&self) -> Color {
        if self.dark { Color::argb(0xC5, 255, 255, 255) } else { Color::argb(0x9E, 0, 0, 0) }
    }

    pub fn card(&self) -> Color {
        if self.dark { Color::argb(0x0D, 255, 255, 255) } else { Color::argb(0xB3, 255, 255, 255) }
    }

    pub fn stroke(&self) -> Color {
        if self.dark { Color::argb(0x19, 0, 0, 0) } else { Color::argb(0x0F, 0, 0, 0) }
    }
}

pub static LOOK: LazyLock<Context<Look>> = LazyLock::new(|| Context::new(Look::default()));

/// Follows the Windows setting for animation effects.
pub fn animates() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW};
    let mut on = windows_core::BOOL(1);
    // SAFETY: Windows writes one BOOL.
    unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some((&raw mut on).cast()), Default::default()) }.ok();
    on.as_bool()
}

// What pages remember while the user is elsewhere

thread_local! {
    static KEPT: RefCell<HashMap<(u64, String), Rc<dyn Any>>> = RefCell::default();
}

/// Remembers something for when the user comes back to this visit of a page.
pub fn keep<T: 'static>(visit: u64, name: &str, value: T) {
    KEPT.with_borrow_mut(|kept| kept.insert((visit, name.to_owned()), Rc::new(value)));
}

pub fn kept<T: Clone + 'static>(visit: u64, name: &str) -> Option<T> {
    KEPT.with_borrow(|kept| kept.get(&(visit, name.to_owned())).and_then(|v| v.downcast_ref::<T>()).cloned())
}

pub fn forget(visit: u64) {
    KEPT.with_borrow_mut(|kept| kept.retain(|(other, _), _| *other != visit));
}

/// A page that scrolls, and is where it was when the user comes back.
pub struct Scroller {
    element: ElementRef<ScrollView>,
    metrics: Rc<Cell<ScrollViewMetrics>>,
    _watch: ElementObservation,
}

impl Scroller {
    pub fn new(visit: u64) -> Self {
        Self::watching(visit, |_| {})
    }

    pub fn watching(visit: u64, changed: impl Fn(ScrollViewMetrics) + 'static) -> Self {
        let element = ElementRef::<ScrollView>::new();
        let metrics = Rc::new(Cell::new(ScrollViewMetrics::default()));
        // The page may still grow, so it goes back as soon as it is long enough.
        let wanted = Cell::new(kept::<f64>(visit, "scroll").filter(|y| *y > 0.0));
        let watch = element.observe_view({
            let (metrics, element) = (metrics.clone(), element.clone());
            move |now: ScrollViewMetrics| {
                metrics.set(now);
                if let Some(y) = wanted.get() {
                    if now.extent_height >= y + now.viewport_height {
                        wanted.set(None);
                        element.request_scroll_to(0.0, y, false, |_| {});
                    }
                } else if visit != 0 {
                    keep(visit, "scroll", now.vertical_offset);
                }
                changed(now);
            }
        });
        Self { element, metrics, _watch: watch }
    }

    pub fn view(&self, content: impl Into<View>) -> ScrollView {
        ScrollView::new().element_ref(&self.element).content(content)
    }

    pub fn metrics(&self) -> ScrollViewMetrics {
        self.metrics.get()
    }

    pub fn to_top(&self) {
        self.element.request_scroll_to(0.0, 0.0, false, |_| {});
    }
}

/// What the end of a list asks for: more, a little before it is reached.
pub fn nears_end(now: &ScrollViewMetrics) -> bool {
    now.extent_height > 0.0 && now.vertical_offset + now.viewport_height * 2.0 >= now.extent_height
}

// Putting views together

/// Views that come and go. Each keeps its name, so that the others stay as they are.
#[derive(Default)]
pub struct Parts(pub Vec<KeyedView>);

impl Parts {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, key: impl Into<Key>, view: impl Into<View>) -> &mut Self {
        self.0.push(keyed(key, view));
        self
    }

    pub fn when(&mut self, shown: bool, key: impl Into<Key>, view: impl FnOnce() -> View) -> &mut Self {
        if shown {
            self.add(key, view());
        }
        self
    }

    pub fn with<T>(&mut self, value: Option<T>, key: impl Into<Key>, view: impl FnOnce(T) -> View) -> &mut Self {
        if let Some(value) = value {
            self.add(key, view(value));
        }
        self
    }

    pub fn stack(self, spacing: f64) -> StackPanel {
        StackPanel::new().spacing(spacing).keyed_children(self.0)
    }

    pub fn line(self, spacing: f64) -> StackPanel {
        self.stack(spacing).orientation(Orientation::Horizontal)
    }

    pub fn grid(self) -> Grid {
        Grid::new().keyed_children(self.0)
    }
}

pub fn weight(value: u16) -> FontWeight {
    FontWeight::new(value).expect("weights are between 1 and 999")
}

pub fn title(text: &str) -> TextBlock {
    TextBlock::new().text(text).font_size(28.0).font_weight(weight(600)).automation_heading_level(AutomationHeadingLevel::Level1)
}

pub fn section(text: &str) -> TextBlock {
    TextBlock::new().text(text).font_size(20.0).font_weight(weight(600)).automation_heading_level(AutomationHeadingLevel::Level2)
}

pub fn strong(text: &str) -> TextBlock {
    TextBlock::new().text(text).font_weight(weight(600))
}

pub fn body(text: &str) -> TextBlock {
    TextBlock::new().text(text).text_wrapping(TextWrapping::Wrap)
}

/// Small and less important.
pub fn quiet(text: &str) -> TextBlock {
    TextBlock::new().text(text).font_size(12.0).opacity(0.72)
}

pub fn one_line(text: TextBlock) -> TextBlock {
    text.text_trimming(TextTrimming::CharacterEllipsis).text_wrapping(TextWrapping::NoWrap)
}

pub fn glyph(code: &str, size: f64) -> FontIcon {
    FontIcon::new().glyph(code).font_size(size)
}

/// Shows the hand pointer over something that can be clicked.
pub fn hand(view: impl Into<View>) -> Border {
    Border::new().pointer_cursor(InputSystemCursorShape::Hand).content(view)
}

pub fn button(text: &str, click: impl IntoUnitCallback) -> Button {
    Button::new().on_click(click).content(text)
}

pub fn accent_button(text: &str, click: impl IntoUnitCallback) -> Button {
    button(text, click).style(ButtonStyle::Accent)
}

/// A button with a picture and a text.
pub fn button_with(code: &str, text: &str, click: impl IntoUnitCallback) -> Button {
    Button::new().on_click(click).automation_name(text).content(glyph_text(code, text))
}

pub fn glyph_text(code: &str, text: &str) -> StackPanel {
    StackPanel::new().orientation(Orientation::Horizontal).spacing(8.0).children((glyph(code, 14.0), TextBlock::new().text(text)))
}

/// A button that is only a picture. Its name shows when the pointer rests on it.
pub fn icon_button(code: &str, name: &str, click: impl IntoUnitCallback) -> View {
    Button::new().on_click(click).automation_name(name).style(ButtonStyle::Subtle).padding(8.0).content(glyph(code, 16.0)).tooltip(name)
}

/// A button without a look of its own, around something that has one.
pub fn bare_button(click: impl IntoUnitCallback) -> Button {
    let clear = Color::transparent();
    Button::new()
        .on_click(click)
        .background(clear)
        .padding(6.0)
        .horizontal_content_alignment(HorizontalAlignment::Stretch)
        .vertical_content_alignment(VerticalAlignment::Stretch)
        .resource_overrides(
            ResourceOverrides::new()
                .set("ButtonBackgroundPointerOver", clear)
                .set("ButtonBackgroundPressed", clear)
                .set("ButtonBorderBrush", clear)
                .set("ButtonBorderBrushPointerOver", clear)
                .set("ButtonBorderBrushPressed", clear),
        )
}

pub fn problem(text: &str) -> InfoBar {
    note(InfoBarSeverity::Error, text)
}

pub fn note(severity: InfoBarSeverity, text: &str) -> InfoBar {
    InfoBar::new().severity(severity).is_open(true).is_closable(false).message(text)
}

/// Says that there is nothing here, in the middle of the page.
pub fn empty(code: &str, heading: &str, text: &str, action: Option<View>) -> View {
    let mut parts = Parts::new();
    parts
        .add("icon", glyph(code, 48.0).opacity(0.6))
        .add("heading", section(heading).horizontal_alignment(HorizontalAlignment::Center).text_alignment(TextAlignment::Center))
        .add("text", body(text).opacity(0.72).text_alignment(TextAlignment::Center).max_width(460.0))
        .with(action, "action", |a| Border::new().horizontal_alignment(HorizontalAlignment::Center).content(a).into());
    parts.stack(12.0).horizontal_alignment(HorizontalAlignment::Center).vertical_alignment(VerticalAlignment::Center).margin(36.0).into()
}

/// A page with a title, as wide as the window.
pub fn page(visit: &Scroller, content: impl Into<View>) -> View {
    visit.view(Border::new().padding(PAGE).content(content)).into()
}

pub const PAGE: Thickness = Thickness { left: 36.0, top: 24.0, right: 36.0, bottom: 36.0 };

/// Puts things next to each other, and goes on below when the width is used up. Each says how wide it is about.
pub fn wrap(items: Vec<(f64, KeyedView)>, width: f64, gap: f64) -> View {
    let mut lines: Vec<(f64, Vec<KeyedView>)> = vec![(0.0, Vec::new())];
    for (wide, item) in items {
        let used = lines.last().map_or(0.0, |l| l.0);
        if used > 0.0 && used + wide > width {
            lines.push((0.0, Vec::new()));
        }
        if let Some(line) = lines.last_mut() {
            line.0 += wide + gap;
            line.1.push(item);
        }
    }
    let lines = lines.into_iter().enumerate().map(|(at, (_, items))| {
        keyed(at, StackPanel::new().orientation(Orientation::Horizontal).spacing(gap).keyed_children(items))
    });
    StackPanel::new().spacing(gap).keyed_children(lines).into()
}

/// Names next to each other, of which one is chosen.
pub fn tabs(names: &[&str], chosen: usize, choose: Callback<usize>) -> View {
    let all: Vec<String> = names.iter().map(|n| (*n).to_owned()).collect();
    let items = names.iter().enumerate().map(|(at, name)| keyed(*name, SelectorBarItem::new().text(name).is_selected(at == chosen)));
    SelectorBar::new()
        .on_selection_changed(move |name: Option<Rc<str>>| {
            if let Some(at) = name.and_then(|n| all.iter().position(|o| **o == *n)).filter(|at| *at != chosen) {
                choose.call(at);
            }
        })
        .keyed_items(items)
        .margin(Thickness::xy(-12.0, 0.0))
        .into()
}

/// Calls this when Enter is pressed inside of it.
pub fn on_enter(view: impl Into<View>, enter: Callback<()>) -> Border {
    Border::new()
        .on_preview_key_down(RoutedCallback::new(move |info: KeyEventInfo| {
            let is_enter = info.key == VirtualKey::ENTER;
            if is_enter {
                enter.call(());
            }
            is_enter
        }))
        .content(view)
}

/// Lines stay readable on a wide window, and start where the other pages do.
pub fn narrow(scroller: &Scroller, most: f64, content: impl Into<View>) -> View {
    let content = Border::new().padding(PAGE).content(content);
    scroller.view(Grid::new().columns([GridLength::Star(1.0).max(most)]).children([View::from(content)])).into()
}

/// A box around something that belongs together.
pub fn card(look: &Look, content: impl Into<View>) -> Border {
    Border::new().padding(16.0).corner_radius(8.0).background(look.card()).border_brush(ThemeBrush::CardStroke).border_thickness(1.0).content(content)
}

/// A switch without words of its own.
pub fn bare_switch(name: &str, on: bool, toggled: impl Fn(bool) + 'static) -> ToggleSwitch {
    ToggleSwitch::new().min_width(0.0).automation_name(name).is_on(on).on_content("").off_content("").vertical_alignment(VerticalAlignment::Center).on_toggled(toggled)
}

// Menus

type Chosen = Rc<dyn Fn()>;

/// A menu whose choices do something themselves.
#[derive(Default)]
pub struct Choices {
    items: Vec<MenuItem>,
    actions: Vec<Chosen>,
}

impl Choices {
    pub fn new() -> Self {
        Self::default()
    }

    fn item(&mut self, text: &str, choose: impl Fn() + 'static) -> MenuItem {
        self.actions.push(Rc::new(choose));
        MenuItem::item((self.actions.len() - 1).to_string(), text)
    }

    pub fn add(&mut self, text: &str, choose: impl Fn() + 'static) -> &mut Self {
        let item = self.item(text, choose);
        self.items.push(item);
        self
    }

    /// One of several of which one is in use. A menu cannot show a mark of its own.
    pub fn pick(&mut self, text: &str, present: bool, choose: impl Fn() + 'static) -> &mut Self {
        self.add(&marked(text, present), choose)
    }

    pub fn line(&mut self) -> &mut Self {
        self.items.push(MenuItem::separator(format!("line {}", self.items.len())));
        self
    }

    pub fn sub(&mut self, text: &str, fill: impl FnOnce(&mut Self)) -> &mut Self {
        let before = std::mem::take(&mut self.items);
        fill(self);
        let inside = std::mem::replace(&mut self.items, before);
        self.items.push(MenuItem::submenu(format!("sub {}", self.items.len()), text, inside));
        self
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn menu(self) -> Menu {
        let actions = self.actions;
        Menu::new(self.items, move |key: Key| {
            if let Some(at) = key.as_str().and_then(|k| k.parse::<usize>().ok())
                && let Some(action) = actions.get(at)
            {
                action();
            }
        })
    }
}

fn marked(text: &str, present: bool) -> String {
    if present { format!("✓  {text}") } else { format!("     {text}") }
}

// Words

pub fn join<S: AsRef<str>>(parts: impl IntoIterator<Item = Option<S>>) -> String {
    let parts: Vec<S> = parts.into_iter().flatten().filter(|p| !p.as_ref().is_empty()).collect();
    parts.iter().map(AsRef::as_ref).collect::<Vec<_>>().join("  ·  ")
}

pub fn clock(milliseconds: i64) -> String {
    let seconds = milliseconds.max(0) / 1000;
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

pub fn size(bytes: i64) -> String {
    let bytes = bytes as f64;
    if bytes >= f64::from(1 << 30) { format!("{:.1} GB", bytes / f64::from(1 << 30)) } else { format!("{:.0} MB", bytes / f64::from(1 << 20)) }
}

pub fn progress_text(entry: &ProgressEntry) -> String {
    match entry.number {
        None => left(entry),
        Some(number) if is_next(entry) => format!("Next: S{} E{number}", entry.season.unwrap_or(1)),
        Some(number) => join([Some(format!("S{} E{number}", entry.season.unwrap_or(1))), Some(left(entry))]),
    }
}

/// An episode that follows one that was watched, and has not been begun.
pub fn is_next(entry: &ProgressEntry) -> bool {
    entry.position_ms == 0 && entry.duration_ms == 0
}

pub fn left(entry: &ProgressEntry) -> String {
    if entry.duration_ms <= 0 {
        return String::new();
    }
    let minutes = ((entry.duration_ms - entry.position_ms) / 60_000).max(1);
    if minutes < 60 { format!("{minutes} min left") } else { format!("{} h {} min left", minutes / 60, minutes % 60) }
}

pub fn facts(item: &MediaItem) -> String {
    join([item.release_info.clone(), item.rating.as_ref().map(|r| format!("★ {r}"))])
}

// Shapes in the place of what is still loading

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shapes {
    /// One row of posters.
    Posters,
    /// Several rows of posters, with their headings.
    Rows,
    /// Several rows of posters without headings.
    Grid,
    /// Facts and a description.
    Text,
    /// A name, facts, a description and a button.
    Title,
    /// One row of episodes.
    Episodes,
    /// Low cards next to each other.
    Cards,
    /// Entries below each other that are as wide as the list.
    List,
}

/// Softly pulsing shapes.
pub struct Skeleton {
    faint: bool,
    animates: bool,
    _next: Option<ComponentTimer>,
}

const BEAT: Duration = Duration::from_millis(900);

impl Component for Skeleton {
    type Input = Shapes;
    type Message = ();

    fn create(_: &Shapes, context: &ComponentContext<Self>) -> Self {
        let animates = animates();
        Self { faint: false, animates, _next: animates.then(|| context.set_timeout(Duration::from_millis(50), ())) }
    }

    fn update(&mut self, (): (), context: &ComponentContext<Self>) {
        self.faint = !self.faint;
        self._next = Some(context.set_timeout(BEAT, ()));
    }

    fn view(&self, kind: &Shapes, context: &mut ViewContext<Self>) -> View {
        let look = context.use_context(&LOOK);
        let shapes = Border::new().is_hit_test_visible(false).automation_name("Loading").content(draw(*kind, &look));
        if self.animates { shapes.opacity_transition(BEAT).opacity(if self.faint { 0.4 } else { 1.0 }).into() } else { shapes.into() }
    }
}

pub fn skeleton(kind: Shapes) -> View {
    View::component::<Skeleton>(kind)
}

fn draw(kind: Shapes, look: &Look) -> View {
    let (width, height) = look.art(ArtworkShape::Poster);
    let stack = |spacing: f64, all: Vec<View>| StackPanel::new().spacing(spacing).children(all);
    let line = |spacing: f64, all: Vec<View>| stack(spacing, all).orientation(Orientation::Horizontal);
    // The same places that the real cards take.
    let poster = || Border::new().padding(Thickness::new(6.0, 6.0, 6.0, 19.0)).content(stack(8.0, vec![block(width, height, 8.0), block(width * 0.67, 12.0, 4.0)])).into();
    let across = look.across(width + 12.0, 4.0);
    let posters = || -> View { line(4.0, (0..across).map(|_| poster()).collect()).into() };
    let several = |of: &dyn Fn() -> View, count: usize| -> Vec<View> { (0..count).map(|_| of()).collect() };
    match kind {
        Shapes::Posters => posters(),
        Shapes::Grid => stack(20.0, several(&posters, 2)).into(),
        Shapes::Rows => stack(
            24.0,
            several(&|| stack(14.0, vec![Border::new().padding(Thickness::new(6.0, 0.0, 0.0, 0.0)).content(block(180.0, 20.0, 4.0)).into(), posters()]).into(), 3),
        )
        .into(),
        Shapes::Text => stack(12.0, vec![block(260.0, 14.0, 4.0), block(480.0, 12.0, 4.0), block(440.0, 12.0, 4.0), block(300.0, 12.0, 4.0)]).into(),
        Shapes::Title => {
            stack(14.0, vec![block(340.0, 72.0, 8.0), block(260.0, 14.0, 4.0), block(480.0, 12.0, 4.0), block(400.0, 12.0, 4.0), block(140.0, 40.0, 4.0)]).into()
        }
        Shapes::Episodes => {
            let episode = || stack(10.0, vec![block(300.0, 169.0, 8.0), block(200.0, 14.0, 4.0), block(120.0, 12.0, 4.0)]).into();
            line(24.0, several(&episode, look.across(300.0, 24.0))).margin(6.0).into()
        }
        Shapes::Cards => {
            let columns = look.across(320.0, 12.0);
            let row = || Grid::new().columns(vec![GridLength::Star(1.0); columns]).column_spacing(12.0).children((0..columns).map(|at| wide(98.0).grid_column(at as i32).into()).collect::<Vec<_>>()).into();
            stack(12.0, several(&row, 3)).into()
        }
        Shapes::List => stack(6.0, several(&|| wide(80.0).into(), 3)).into(),
    }
}

/// This grey is visible on light and on dark.
const GREY: Color = Color { a: 0x38, r: 0x80, g: 0x80, b: 0x80 };

fn wide(height: f64) -> Border {
    Border::new().height(height).corner_radius(4.0).background(GREY)
}

fn block(width: f64, height: f64, corner: f64) -> View {
    Border::new().width(width).height(height).corner_radius(corner).horizontal_alignment(HorizontalAlignment::Left).background(GREY).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_and_sizes_read_well() {
        assert_eq!([clock(-5), clock(65_000), clock(3_725_000)], ["0:00", "1:05", "1:02:05"]);
        assert_eq!([size(5 << 20), size(3 << 29)], ["5 MB", "1.5 GB"]);
        assert_eq!(join([Some("a"), None, Some(""), Some("b")]), "a  ·  b");
    }

    #[test]
    fn says_how_much_is_left() {
        let mut entry = ProgressEntry { item: MediaItem::new("tt1", "movie", "One"), position_ms: 0, duration_ms: 95 * 60_000, ..Default::default() };
        assert_eq!(progress_text(&entry), "1 h 35 min left");
        (entry.season, entry.number, entry.position_ms) = (Some(2), Some(3), 94 * 60_000 + 30_000);
        assert_eq!(progress_text(&entry), "S2 E3  ·  1 min left");
        (entry.position_ms, entry.duration_ms) = (0, 0);
        assert_eq!(progress_text(&entry), "Next: S2 E3");
    }
}
