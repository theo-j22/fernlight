//! Plays with mpv, whose library comes with the app or from the user.

use std::path::{Path, PathBuf};

use crate::native::program_folder;
use crate::services::DATA_FOLDER;

fn places() -> [PathBuf; 2] {
    [program_folder(), DATA_FOLDER.clone()].map(|f| f.join("mpv").join("libmpv-2.dll"))
}

pub fn find() -> Option<PathBuf> {
    places().into_iter().find(|p| p.is_file())
}

/// Copies a library the user has chosen to where the app looks for it.
pub fn install(library: &Path) -> std::io::Result<()> {
    let [_, to] = places();
    std::fs::create_dir_all(to.parent().unwrap_or(&to))?;
    std::fs::copy(library, to).map(drop)
}
