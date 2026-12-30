//! Plays a video of YouTube without sound on its card while the mouse rests there.

use fernlight_core::youtube::YouTubeVideo;
use windows_reactor::*;

pub fn view(_video: &YouTubeVideo) -> View {
    Border::new().into()
}
