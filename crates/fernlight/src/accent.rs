//! The colour of buttons, switches and progress. Without a choice it is the one from Windows.

use windows::Foundation::PropertyValue;
use windows::UI::Color;
use windows_collections::IMap;
use windows_core::{HSTRING, IInspectable, Interface, Result};
use windows_reference::IReference;

use crate::winui::Application;

pub const CHOICES: [(&str, u32); 7] =
    [("Red", 0xD1_3438), ("Orange", 0xCA_5010), ("Green", 0x10_893E), ("Teal", 0x03_8387), ("Blue", 0x00_78D4), ("Violet", 0x74_4DA9), ("Pink", 0xC2_39B3)];

/// WinUI reads these when it creates its brushes, so this has to run before the first window.
pub fn apply(name: &str) -> Result<()> {
    let resources: IMap<IInspectable, IInspectable> = Application::Current()?.Resources()?.cast()?;
    // The list of sources needs more room than dialogs usually have.
    resources.Insert(&PropertyValue::CreateString(&HSTRING::from("ContentDialogMaxWidth"))?, &PropertyValue::CreateDouble(720.0)?)?;
    let Some((_, color)) = CHOICES.iter().find(|(n, _)| *n == name) else { return Ok(()) };
    let set = |name: &str, color: Color| -> Result<()> {
        resources.Insert(&PropertyValue::CreateString(&HSTRING::from(name))?, &IReference::from(color).cast::<IInspectable>()?)?;
        Ok(())
    };
    set("SystemAccentColor", mix(*color, 0, 0.0))?;
    for step in 1..=3 {
        let share = f64::from(step) * 0.2;
        set(&format!("SystemAccentColorLight{step}"), mix(*color, 255, share))?;
        set(&format!("SystemAccentColorDark{step}"), mix(*color, 0, share))?;
    }
    Ok(())
}

fn mix(color: u32, with: u8, share: f64) -> Color {
    let part = |value: u32| (f64::from(value & 255) * (1.0 - share) + f64::from(with) * share) as u8;
    Color { A: 255, R: part(color >> 16), G: part(color >> 8), B: part(color) }
}
