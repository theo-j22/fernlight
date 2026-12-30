//! Looks at the app's own releases on GitHub. Nothing about the user is sent.

use std::time::Duration;

use serde_json::Value;

use crate::util::*;

/// A newer version of this app and the page that offers it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewVersion {
    pub version: String,
    pub page: String,
}

pub const INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
const LATEST: &str = "https://api.github.com/repos/theo-j22/fernlight/releases/latest";

/// None if this is the newest one, or if nothing has been released.
pub async fn find(http: &Http, current: &str) -> Result<Option<NewVersion>> {
    let (status, body) = ask(http, "GitHub", http.get(LATEST)).await?;
    if status == 404 {
        return Ok(None);
    }
    check("GitHub", status)?;
    Ok(read_release(&body, current))
}

fn read_release(release: &Value, current: &str) -> Option<NewVersion> {
    let newest = parse(&release.text("tag_name")?).filter(|n| Some(n) > parse(current).as_ref())?;
    // Only GitHub's own page is opened, whatever the answer says.
    let page = web(&release.text("html_url")?).filter(|p| p.scheme() == "https" && p.host_str() == Some("github.com"))?;
    Some(NewVersion { version: newest.map(|n| n.to_string()).join("."), page: page.into() })
}

/// Reads "v0.6.0" and "0.6.0+build".
pub fn parse(text: &str) -> Option<[u32; 3]> {
    let numbers: Vec<u32> = text.trim_start_matches(['v', 'V']).split(['-', '+']).next()?.split('.').map(|n| n.parse().ok()).collect::<Option<_>>()?;
    match numbers[..] {
        [major, minor] => Some([major, minor, 0]),
        [major, minor, patch] | [major, minor, patch, _] => Some([major, minor, patch]),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    include!("tests/updates.rs");
}
