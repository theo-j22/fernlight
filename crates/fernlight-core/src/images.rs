//! Downloads artwork and keeps it on disk, so that a picture is fetched once and not every time it is shown.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use bytes::Bytes;
use futures::FutureExt;
use futures::future::{BoxFuture, Shared};
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;

use crate::util::*;
use crate::youtube;

const MOST_DOWNLOADS: usize = 24;
const MOST_BYTES: usize = 16 * 1024 * 1024;
const MOST_AGE: Duration = Duration::from_secs(30 * 24 * 60 * 60);
const LIMIT: Duration = Duration::from_secs(25);

type Loading = Shared<BoxFuture<'static, Option<Bytes>>>;

pub struct ImageCache {
    folder: PathBuf,
    http: Http,
    /// How much is kept on disk.
    most: u64,
    slots: Arc<Semaphore>,
    downloads: Arc<Mutex<HashMap<PathBuf, Loading>>>,
}

impl ImageCache {
    pub fn new(folder: PathBuf, http: Http) -> Self {
        Self { folder, http, most: 512 * 1024 * 1024, slots: Arc::new(Semaphore::new(MOST_DOWNLOADS)), downloads: Arc::default() }
    }

    /// The file's bytes, or none if it cannot be had.
    pub async fn get(&self, url: &str) -> Option<Bytes> {
        let mut next = Some(url.to_owned());
        while let Some(url) = next {
            if let Some(bytes) = self.find(&url).await {
                return Some(bytes);
            }
            next = youtube::smaller_picture(&url);
        }
        None
    }

    async fn find(&self, url: &str) -> Option<Bytes> {
        // Add-ons choose these addresses, so only the web is allowed: a file path here could reach a network share.
        let url = web(url)?;
        let path = self.folder.join(hex(&Sha256::digest(url.as_str())).to_uppercase());
        let saved = path.clone();
        if let Ok(Some(saved)) = tokio::task::spawn_blocking(move || read_saved(&saved)).await {
            return Some(saved);
        }
        let loading = {
            let mut downloads = self.downloads.hold();
            downloads.entry(path.clone()).or_insert_with(|| {
                let (http, slots, all) = (self.http.clone(), self.slots.clone(), self.downloads.clone());
                spawn(async move {
                    let bytes = match slots.acquire().await {
                        Ok(_slot) => download(&http, url, &path).await,
                        Err(_) => None,
                    };
                    all.hold().remove(&path);
                    bytes
                }).map(|done| done.ok().flatten()).boxed().shared()
            }).clone()
        };
        loading.await
    }

    /// Deletes the pictures that were shown longest ago until the rest fit the limit. What fails now is tried at the next start.
    pub fn trim(&self) {
        let files = std::fs::read_dir(&self.folder).into_iter().flatten().flatten();
        let mut files: Vec<_> = files.filter_map(|f| Some((f.path(), f.metadata().ok().filter(|m| m.is_file())?))).collect();
        files.sort_by_key(|(_, about)| std::cmp::Reverse(about.accessed().ok()));
        let mut total = 0;
        for (path, about) in files {
            total += about.len();
            if total > self.most {
                std::fs::remove_file(path).ok();
            }
        }
    }
}

fn read_saved(path: &Path) -> Option<Bytes> {
    let written = std::fs::metadata(path).ok()?.modified().ok()?;
    if written.elapsed().is_ok_and(|age| age > MOST_AGE) {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let times = std::fs::FileTimes::new().set_accessed(SystemTime::now());
    std::fs::File::options().write(true).open(path).and_then(|f| f.set_times(times)).ok();
    Some(bytes.into())
}

async fn download(http: &Http, url: url::Url, path: &Path) -> Option<Bytes> {
    let bytes = tokio::time::timeout(LIMIT, async {
        let response = http.send(http.get(url.as_str())).await.ok().filter(|r| r.status().is_success())?;
        // Some hosts answer a missing picture with a web page.
        let kind = response.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or_default();
        if kind.starts_with("text/html") || kind.starts_with("application/json") {
            return None;
        }
        read_all(response, MOST_BYTES).await.ok()
    }).await.ok()??;
    if bytes.is_empty() {
        return None;
    }
    let bytes = Bytes::from(bytes);
    // A full disk only costs the saved copy.
    let temporary = path.with_added_extension(random_name());
    if let Some(folder) = path.parent() && std::fs::create_dir_all(folder).is_ok() && tokio::fs::write(&temporary, &bytes).await.is_ok() {
        std::fs::rename(&temporary, path).ok();
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    include!("tests/images.rs");
}
