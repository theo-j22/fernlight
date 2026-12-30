//! Large pictures of some titles, one after the other.

use std::rc::Rc;
use std::time::Duration;

use fernlight_core::models::MediaDetails;
use fernlight_core::util::spawn;
use windows_reactor::*;

use crate::native;
use crate::picture::{Fade, Picture, PictureInput};
use crate::services::services;
use crate::shell::show_details;
use crate::ui::*;

const PICTURE_WIDTH: u32 = 1600;
const LOGO_WIDTH: u32 = 380;
const INTERVAL: Duration = Duration::from_secs(8);
const FADE: Duration = Duration::from_millis(600);

/// Leaves the first row below it partly in view.
pub fn height(look: &Look) -> f64 {
    (look.width / 2.2).min(look.height * 0.72).clamp(360.0, 640.0)
}

/// Fetches the pictures, so that they are here when they are needed.
pub fn prepare(slide: &MediaDetails) {
    for url in [slide.item.background.clone(), slide.logo.clone()].into_iter().flatten() {
        spawn(async move { services().images.get(&url).await });
    }
}

pub struct Slideshow {
    at: usize,
    /// The one before, which goes away while the new one appears.
    before: Option<usize>,
    faded: bool,
    hovered: bool,
    by_keyboard: bool,
    next: Option<ComponentTimer>,
    fade: Option<ComponentTimer>,
}

pub enum SlideMsg {
    Next,
    Go(usize),
    Faded,
    Hover(bool),
    Focus(bool),
}

impl Slideshow {
    fn go(&mut self, at: usize, slides: &[MediaDetails], context: &ComponentContext<Self>) {
        if at != self.at && at < slides.len() {
            self.before = Some(self.at);
            self.at = at;
            self.faded = false;
            self.fade = Some(context.set_timeout(Duration::from_millis(30), SlideMsg::Faded));
        }
        if slides.len() > 1 {
            prepare(&slides[(self.at + 1) % slides.len()]);
        }
        self.next = Some(context.set_timeout(INTERVAL, SlideMsg::Next));
    }
}

impl Component for Slideshow {
    type Input = Rc<Vec<MediaDetails>>;
    type Message = SlideMsg;

    fn create(slides: &Self::Input, context: &ComponentContext<Self>) -> Self {
        let mut show = Self { at: 0, before: None, faded: true, hovered: false, by_keyboard: false, next: None, fade: None };
        show.go(0, slides, context);
        show
    }

    fn input_changed(&mut self, old: &Self::Input, context: &ComponentContext<Self>) {
        let slides = context.input().clone();
        // More titles can join while it runs.
        if !(slides.len() > old.len() && slides[..old.len()] == old[..]) {
            (self.at, self.before) = (0, None);
            self.go(0, &slides, context);
        }
    }

    fn update(&mut self, message: SlideMsg, context: &ComponentContext<Self>) {
        let slides = context.input().clone();
        match message {
            // Nothing moves away from someone who is reading or about to click, who has turned animations off in Windows, or who is saving energy.
            SlideMsg::Next if self.hovered || self.by_keyboard || slides.len() < 2 || !animates() || native::saves_energy() || !crate::shell::is_in_view() => {
                self.next = Some(context.set_timeout(INTERVAL, SlideMsg::Next));
            }
            SlideMsg::Next => self.go((self.at + 1) % slides.len(), &slides, context),
            SlideMsg::Go(at) => self.go(at, &slides, context),
            SlideMsg::Faded => self.faded = true,
            SlideMsg::Hover(on) => self.hovered = on,
            SlideMsg::Focus(on) => self.by_keyboard = on,
        }
    }

    fn view(&self, slides: &Self::Input, context: &mut ViewContext<Self>) -> View {
        let look = context.use_context(&LOOK);
        let (width, height) = (look.width, height(&look));
        // Only the top is ever cut off, because the picture fades out at the bottom.
        let across = (height * 16.0 / 9.0).max(width * 0.8);
        let text_width = (width * 0.55).clamp(320.0, 560.0);
        // Only the left part of a picture is dimmed, so the picture moves right until the text ends inside that part.
        let past = (36.0 + text_width - (width - across * 0.55)).max(0.0);
        let mut parts = Parts::new();
        // In a narrow window the text reaches further across the picture, so both give way a little.
        let strength = ((width + 200.0) / 1150.0).clamp(0.7, 1.0);
        for at in [self.before, Some(self.at)].into_iter().flatten().filter(|at| *at < slides.len()) {
            let shown = if at == self.at { self.faded || self.before.is_none() } else { !self.faded };
            let input = PictureInput { url: slides[at].item.background.clone(), width: PICTURE_WIDTH, fade: Fade::Clear, ..Default::default() };
            parts.add(
                format!("picture {at}"),
                Border::new()
                    .width(across)
                    .height(across * 9.0 / 16.0)
                    .margin(Thickness::new(0.0, 0.0, -past, 0.0))
                    .horizontal_alignment(HorizontalAlignment::Right)
                    .vertical_alignment(VerticalAlignment::Bottom)
                    .is_hit_test_visible(false)
                    .opacity(if shown { strength } else { 0.0 })
                    .opacity_transition(FADE)
                    .content(View::component::<Picture>(input)),
            );
        }
        match slides.get(self.at) {
            None => {
                parts.add("waiting", Border::new().margin(Thickness::xy(36.0, 24.0)).vertical_alignment(VerticalAlignment::Bottom).content(skeleton(Shapes::Title)));
            }
            Some(slide) => {
                parts.add("words", Border::new().padding(Thickness::xy(36.0, 24.0)).vertical_alignment(VerticalAlignment::Bottom).content(words(slide, text_width, &look)));
                if slides.len() > 1 {
                    parts.add("dots", self.dots(slides, context));
                }
            }
        }
        let focus = |on: bool| move |info: FocusEventInfo| SlideMsg::Focus(on && info.state == ElementFocusState::Keyboard);
        Border::new()
            .height(height)
            // The brush makes the whole area notice the mouse.
            .background(Color::transparent())
            .automation_name("Slideshow")
            .on_pointer_entered(context.callback(|_: PointerEventInfo| SlideMsg::Hover(true)))
            .on_pointer_exited(context.callback(|_: PointerEventInfo| SlideMsg::Hover(false)))
            .on_got_focus(context.callback(focus(true)))
            .on_lost_focus(context.callback(focus(false)))
            .content(parts.grid())
            .into()
    }
}

impl Slideshow {
    fn dots(&self, slides: &[MediaDetails], context: &ViewContext<Self>) -> View {
        let dots = slides.iter().enumerate().map(|(at, slide)| {
            let size = if at == self.at { 7.0 } else { 5.0 };
            let dot = Border::new().width(size).height(size).corner_radius(size / 2.0).background(ThemeBrush::PrimaryText).opacity(if at == self.at { 1.0 } else { 0.6 });
            let name = if at == self.at { format!("{}, shown", slide.item.name) } else { slide.item.name.clone() };
            keyed(at, bare_button(context.callback(move |()| SlideMsg::Go(at))).width(18.0).height(24.0).padding(0.0).automation_name(name).content(dot))
        });
        StackPanel::new()
            .orientation(Orientation::Horizontal)
            .margin(Thickness::new(0.0, 0.0, 36.0, 30.0))
            .horizontal_alignment(HorizontalAlignment::Right)
            .vertical_alignment(VerticalAlignment::Bottom)
            .automation_name("Titles in the slideshow")
            .keyed_children(dots)
            .into()
    }
}

fn words(slide: &MediaDetails, width: f64, look: &Look) -> View {
    let item = &slide.item;
    let kind = match item.kind.as_str() {
        "movie" => Some("Film".to_owned()),
        "series" => Some("Series".to_owned()),
        _ => None,
    };
    let rating = item.rating.as_ref().map(|r| format!("★ {r}"));
    let facts = join([kind, slide.genres.first().cloned(), slide.runtime.clone(), item.release_info.clone(), rating]);
    let mut parts = Parts::new();
    parts
        .add("name", logo_or_name(slide.logo.clone(), &item.name, look))
        .add("facts", strong(&facts).text_wrapping(TextWrapping::Wrap))
        .with(item.description.as_ref().filter(|d| !d.is_empty()), "about", |text| {
            body(text).max_lines(3).text_trimming(TextTrimming::CharacterEllipsis).into()
        })
        .add("open", {
            let item = item.clone();
            hand(accent_button("View details", move || show_details(&item)).padding(Thickness::xy(20.0, 10.0))).margin(Thickness::new(0.0, 6.0, 0.0, 0.0)).horizontal_alignment(HorizontalAlignment::Left)
        });
    parts.stack(10.0).max_width(width).horizontal_alignment(HorizontalAlignment::Left).into()
}

/// Logos are mostly white, so a light window shows the name as text.
pub fn logo_or_name(logo: Option<String>, name: &str, look: &Look) -> View {
    let text = TextBlock::new()
        .text(name)
        .font_size(40.0)
        .font_weight(weight(600))
        .max_lines(2)
        .text_wrapping(TextWrapping::Wrap)
        .text_trimming(TextTrimming::CharacterEllipsis)
        .automation_heading_level(AutomationHeadingLevel::Level2);
    match logo.filter(|_| look.dark) {
        Some(url) => View::component::<Logo>((url, name.to_owned())),
        None => text.into(),
    }
}

/// The name as text until its logo is here.
struct Logo {
    bytes: Option<EncodedImage>,
    loading: Option<Job>,
}

impl Component for Logo {
    type Input = (String, String);
    type Message = Option<std::sync::Arc<[u8]>>;

    fn create((url, _): &Self::Input, context: &ComponentContext<Self>) -> Self {
        Self { bytes: None, loading: Some(load_logo(url.clone(), context)) }
    }

    fn input_changed(&mut self, _: &Self::Input, context: &ComponentContext<Self>) {
        self.bytes = None;
        self.loading = Some(load_logo(context.input().0.clone(), context));
    }

    fn update(&mut self, bytes: Self::Message, _: &ComponentContext<Self>) {
        self.bytes = bytes.map(EncodedImage::new);
    }

    fn view(&self, (_, name): &Self::Input, context: &mut ViewContext<Self>) -> View {
        let look = context.use_context(&LOOK);
        match &self.bytes {
            Some(bytes) => Image::new()
                .source_data(bytes.clone())
                .max_width(f64::from(LOGO_WIDTH))
                .max_height(120.0)
                .stretch(Stretch::Uniform)
                .horizontal_alignment(HorizontalAlignment::Left)
                .automation_name(name)
                .into(),
            None => logo_or_name(None, name, &look),
        }
    }
}

fn load_logo(url: String, context: &ComponentContext<Logo>) -> Job {
    work(context, async move { crate::picture::load(&(url, LOGO_WIDTH, Fade::None)).await })
}
