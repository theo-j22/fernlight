//! Changes the saved subtitle style. A running player picks it up when the panel closes.

use fernlight_core::storage::SubtitleStyle;
use fernlight_core::util::Watch;
use windows_reactor::*;

use crate::services::{services, settings};
use crate::ui::*;

const FONTS: [(&str, &str); 6] =
    [("Default", ""), ("Sans serif", "Segoe UI"), ("Serif", "Georgia"), ("Monospace", "Consolas"), ("Verdana", "Verdana"), ("Trebuchet", "Trebuchet MS")];

const COLORS: [(&str, i32); 8] = [
    ("White", 0xFF_FFFF),
    ("Yellow", 0xFF_D700),
    ("Cyan", 0x00_E5FF),
    ("Green", 0x00_FF88),
    ("Orange", 0xF9_7316),
    ("Red", 0xFF_5C5C),
    ("Blue", 0x3B_82F6),
    ("Black", 0),
];

fn change(change: impl FnOnce(&mut SubtitleStyle)) {
    let mut style = settings().subtitles.clone();
    change(&mut style);
    if style != settings().subtitles {
        services().settings.update(|s| s.subtitles = style);
    }
}

fn paint(color: i32, percent: i32) -> Color {
    Color::argb((percent.clamp(0, 100) * 255 / 100) as u8, (color >> 16) as u8, (color >> 8) as u8, color as u8)
}

pub struct StylePanel {
    _watch: Watch,
}

impl Component for StylePanel {
    type Input = ();
    type Message = ();

    fn create((): &(), context: &ComponentContext<Self>) -> Self {
        let done = context.completion();
        Self {
            _watch: services().settings.changed.watch(move |()| {
                done.clone().complete(());
            }),
        }
    }

    fn update(&mut self, (): (), _: &ComponentContext<Self>) {}

    fn view(&self, (): &(), _: &mut ViewContext<Self>) -> View {
        let style = settings().subtitles.clone();
        let slider = |name: &str, value: i32, (least, most, step): (i32, i32, i32), set: fn(&mut SubtitleStyle, i32)| {
            Slider::new()
                .header(name)
                .minimum(least.into())
                .maximum(most.into())
                .step_frequency(step.into())
                .value(value.into())
                .on_value_changed(move |v: f64| change(|s| set(s, v as i32)))
        };
        let check = |name: &str, on: bool, set: fn(&mut SubtitleStyle, bool)| {
            CheckBox::new().is_checked(Some(on)).on_is_checked_changed(move |on: Option<bool>| change(|s| set(s, on == Some(true)))).content(name)
        };
        let colors = |name: &str, chosen: i32, set: fn(&mut SubtitleStyle, i32)| -> View {
            let dots = COLORS.iter().map(|&(name, color)| {
                let on = color == chosen;
                let stroke: Brush = if on { ThemeBrush::Accent.into() } else { Color::argb(0x8B, 0x80, 0x80, 0x80).into() };
                let dot = Ellipse::new().width(26.0).height(26.0).fill(paint(color, 100)).stroke(stroke).stroke_thickness(if on { 4.0 } else { 1.0 });
                keyed(name, hand(bare_button(move || change(|s| set(s, color))).automation_name(name).content(dot).tooltip(name)))
            });
            StackPanel::new().spacing(4.0).children((TextBlock::new().text(name), StackPanel::new().orientation(Orientation::Horizontal).keyed_children(dots))).into()
        };
        // The outline and shadow cannot be previewed with ordinary text.
        let size = (18.0 * f64::from(style.size_percent) / 100.0).min(40.0);
        let preview = Border::new()
            .padding(Thickness::xy(8.0, 2.0))
            .horizontal_alignment(HorizontalAlignment::Center)
            .vertical_alignment(VerticalAlignment::Center)
            .background(paint(style.background_color, style.background_percent))
            .corner_radius(size * f64::from(style.corner_percent) / 100.0)
            .content(
                TextBlock::new()
                    .text("This is how subtitles look.")
                    .font_size(size)
                    .font_family(if style.font.is_empty() { "Arial" } else { &style.font })
                    .font_weight(weight(if style.bold { 700 } else { 400 }))
                    .foreground(paint(style.color, style.opacity_percent)),
            );
        let font = ComboBox::new()
            .header("Font")
            .horizontal_alignment(HorizontalAlignment::Stretch)
            .items_source(FONTS.map(|(name, _)| name))
            .selected_index(Some(FONTS.iter().position(|(_, family)| *family == style.font).unwrap_or(0)))
            .on_selection_changed(|at: Option<usize>| {
                if let Some((_, family)) = at.and_then(|at| FONTS.get(at)) {
                    change(|s| s.font = (*family).to_owned());
                }
            });
        let mut parts = Parts::new();
        parts
            .add("preview", Border::new().height(96.0).corner_radius(4.0).background(Color::rgb(0x64, 0x6B, 0x6E)).content(preview))
            .add("size", slider("Size", style.size_percent, (50, 250, 10), |s, v| s.size_percent = v))
            .add("font", font)
            .add("color", colors("Text colour", style.color, |s, v| s.color = v))
            .add("opacity", slider("Text opacity", style.opacity_percent, (20, 100, 10), |s, v| s.opacity_percent = v))
            .add("bold", check("Bold", style.bold, |s, on| s.bold = on))
            .add("outline", slider("Outline", style.outline_percent, (0, 20, 1), |s, v| s.outline_percent = v))
            .add("outline color", colors("Outline colour", style.outline_color, |s, v| s.outline_color = v))
            .add("background", slider("Background", style.background_percent, (0, 100, 10), |s, v| s.background_percent = v))
            .add("background color", colors("Background colour", style.background_color, |s, v| s.background_color = v))
            .add(
                "corners",
                slider("Rounded background corners (mpv only)", style.corner_percent, (0, 60, 10), |s, v| s.corner_percent = v).is_enabled(style.background_percent > 0),
            )
            .add("shadow", check("Drop shadow", style.shadow, |s, on| s.shadow = on))
            .add("strength", slider("Shadow strength", style.shadow_percent, (10, 100, 10), |s, v| s.shadow_percent = v).is_enabled(style.shadow))
            .add("raise", slider("Distance from the bottom", style.raise, (0, 300, 10), |s, v| s.raise = v))
            .add("sounds", check("Hide sound descriptions and speaker names (mpv only)", style.hide_descriptions, |s, on| s.hide_descriptions = on))
            .add("about", quiet("Applies to text subtitles. Styled (ASS) and picture subtitles keep their own look.").text_wrapping(TextWrapping::Wrap))
            .add("reset", button("Reset", || change(|s| *s = SubtitleStyle::default())));
        parts.stack(14.0).into()
    }
}
