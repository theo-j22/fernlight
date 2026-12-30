//! What YouTube suggests to somebody it does not know: videos like another one, and what is popular.

use futures::future::join_all;

use super::*;

const AT_ONCE: usize = 4;
const AGE: Duration = Duration::from_secs(30 * 60);
/// Without a sign-in, YouTube's own start page is empty. These are its pages of popular games, sports and podcasts.
const POPULAR: [(&str, &str); 3] = [
    ("UCOpNcN46UbXVtpKMrmU4Abg", "Egh0cmVuZGluZ7gBAJIDAPIGBAoCMgA"), ("UCEgdi0XIXXZ-qJOFPf4JSKw", "EglzcG9ydHN0YWK4AQCSAwDyBgQKAjIA"), ("FEpodcasts_destination", "qgcCCAM="),
];

pub struct YouTubeSuggestions {
    http: Http,
    region: String,
    known: Mutex<HashMap<String, (Instant, Vec<YouTubeVideo>)>>,
}

impl YouTubeSuggestions {
    pub fn new(http: Http, region: String) -> Arc<Self> {
        Arc::new(Self { http, region, known: Mutex::default() })
    }

    /// What YouTube shows next to a video, best first.
    pub async fn like(&self, id: &str) -> Result<Vec<YouTubeVideo>> {
        self.get("next", json!({ "videoId": id }), id).await
    }

    /// Videos like those that were watched, newest first, and then what is popular. Leaves out the watched ones.
    pub fn after(self: &Arc<Self>, watched: Vec<YouTubeVideo>) -> YouTubePages {
        let me = self.clone();
        YouTubePages::new(move || {
            let seen: HashSet<_> = watched.iter().map(|v| v.id.clone()).collect();
            let mut parts: Vec<Vec<String>> = watched.iter().take(3 * AT_ONCE).map(|v| v.id.clone()).collect::<Vec<_>>().chunks(AT_ONCE).map(<[_]>::to_vec).collect();
            parts.push(vec![]); // The popular ones.
            let me = me.clone();
            futures::stream::try_unfold((parts.into_iter(), seen), move |(mut parts, mut seen)| {
                let me = me.clone();
                async move {
                    let Some(part) = parts.next() else { return Ok(None) };
                    let lists = if part.is_empty() {
                        join_all(POPULAR.map(|(page, part)| me.get("browse", json!({ "browseId": page, "params": part }), page))).await
                    } else {
                        join_all(part.iter().map(|id| me.like(id))).await
                    };
                    let mixed = mix(lists, &mut seen)?;
                    Ok(Some((mixed.into_iter().map(YouTubeItem::Video).collect(), (parts, seen))))
                }
            }).boxed()
        })
    }

    /// Asks YouTube again, however new the last answers are.
    pub fn forget(&self) {
        self.known.hold().clear();
    }

    async fn get(&self, what: &str, mut question: Value, key: &str) -> Result<Vec<YouTubeVideo>> {
        if let Some((at, videos)) = self.known.hold().get(key) && at.elapsed() < AGE {
            return Ok(videos.clone());
        }
        question["context"] = json!({ "client": { "clientName": "WEB", "clientVersion": "2.20260623.01.00", "hl": "en", "gl": self.region } });
        let response = self.http.send(self.http.post(&format!("{SITE}/youtubei/v1/{what}?prettyPrint=false")).json(&question)).await.map_err(Problem::from)?;
        check_status(response.status().as_u16())?;
        let answer = read_all(response, MOST_BYTES).await.map_err(Problem::from)?;
        let videos = read_suggestions(&serde_json::from_slice(&answer).map_err(|_| unreadable())?);
        // An empty answer may be a passing problem.
        if !videos.is_empty() {
            self.known.hold().insert(key.into(), (Instant::now(), videos.clone()));
        }
        Ok(videos)
    }
}

/// Takes turns between the lists. Fails only if none of them came.
fn mix(asked: Vec<Result<Vec<YouTubeVideo>>>, seen: &mut HashSet<String>) -> Result<Vec<YouTubeVideo>> {
    let problem = asked.iter().find_map(|a| a.as_ref().err().cloned());
    let lists: Vec<_> = asked.into_iter().flatten().collect();
    if let Some(problem) = problem.filter(|_| lists.is_empty()) {
        return Err(problem);
    }
    let longest = lists.iter().map(Vec::len).max().unwrap_or(0);
    Ok((0..longest).flat_map(|i| lists.iter().filter_map(move |l| l.get(i))).filter(|v| seen.insert(v.id.clone())).cloned().collect())
}

/// The first suggestion that was not watched yet and comes to an end.
pub fn next_unwatched<'a>(suggestions: &'a [YouTubeVideo], watched: &HashSet<String>) -> Option<&'a YouTubeVideo> {
    suggestions.iter().find(|v| !v.is_live() && !watched.contains(&v.id))
}

/// All videos in an answer, in their order. YouTube moves them around in it, and describes them in one of two ways.
pub(super) fn read_suggestions(answer: &Value) -> Vec<YouTubeVideo> {
    let mut videos = vec![];
    walk(answer, &mut |name, value| {
        videos.extend(match name {
            "lockupViewModel" => read_lockup(value),
            "compactVideoRenderer" | "videoRenderer" | "gridVideoRenderer" => {
                let live = all_named(value, "thumbnailOverlayTimeStatusRenderer").into_iter().any(|s| s.text("style").as_deref() == Some("LIVE"));
                // Without a length and not live, it has not begun yet.
                read_renderer(value).filter(|v| v.duration.is_some() || live)
            }
            _ => None,
        });
    });
    videos.retain(|v: &YouTubeVideo| is_youtube_id(&v.id) && !v.title.is_empty());
    distinct_by(videos, |v| v.id.clone())
}

fn read_lockup(item: &Value) -> Option<YouTubeVideo> {
    let id = item.text("contentId").filter(|_| item.text("contentType").as_deref() == Some("LOCKUP_CONTENT_TYPE_VIDEO"))?;
    let about = item.at("metadata").at("lockupMetadataViewModel");
    let badges = all_named(item.at("contentImage"), "thumbnailBadgeViewModel");
    let live = badges.iter().any(|b| b.text("badgeStyle").is_some_and(|s| s.ends_with("_LIVE")));
    let duration = badges.iter().find_map(|b| length(&b.text("text")?)).filter(|_| !live);
    if duration.is_none() && !live {
        return None;
    }
    let parts = all_named(about.at("metadata").at("contentMetadataViewModel"), "metadataParts");
    let channel = parts.into_iter().filter_map(Value::as_array).flatten().find_map(|p| p.at("text").text("content"));
    Some(YouTubeVideo {
        title: about.at("title").text("content").unwrap_or_default(), picture: Some(wide_picture(&id)), channel: channel.unwrap_or_default(), channel_id: channel_id(about), duration,
        published: None, id,
    })
}
