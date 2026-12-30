//! What the user can do with a title or a video without opening its page.

use std::time::Duration;

use fernlight_core::Result;
use fernlight_core::lists::WatchStatus;
use fernlight_core::models::{Episode, MediaDetails, MediaItem};
use fernlight_core::progress::{PlaybackTarget, ProgressEntry, rules};
use fernlight_core::util::spawn;
use fernlight_core::youtube::{YouTubeChannel, YouTubeItem, YouTubeVideo};

use crate::native;
use crate::services::{now, services};
use crate::shell::{Msg, Route, SourcesRequest, go, play_youtube, say, show_details, show_sources, tell};
use crate::ui::{Choices, is_next, within};

const LIMIT: Duration = Duration::from_secs(15);

/// Nothing if no add-on knows the title, or none answers.
pub async fn find(item: &MediaItem) -> Option<MediaDetails> {
    within(LIMIT, async {
        services().addons.ensure_loaded().await;
        services().addons.details(item).await
    })
    .await?
    .ok()?
}

/// The film, or the episode to go on with. Nothing if a series has none.
///
/// Progress is filed under the item that was opened, so it matches however an add-on spells the id.
pub fn next(item: &MediaItem, details: Option<&MediaDetails>) -> Option<PlaybackTarget> {
    let episode = details.filter(|d| !d.episodes.is_empty()).and_then(|d| rules::next_episode(&d.episodes, &services().progress.of(item), now()));
    if episode.is_none() && item.is_series() {
        return None;
    }
    let mut known = item.clone();
    if let Some(details) = details {
        known.poster = known.poster.or_else(|| details.item.poster.clone());
        known.background = details.item.background.clone().or(known.background);
    }
    let video = episode.as_ref().map(|e| e.id.clone()).or_else(|| details.and_then(|d| d.default_video_id.clone())).unwrap_or_else(|| item.id.clone());
    Some(PlaybackTarget { item: known, video_id: video, episode })
}

/// Plays a film, or the episode of a series to go on with.
pub fn play_title(item: MediaItem, ask: bool) {
    spawn(async move {
        let details = find(&item).await;
        match next(&item, details.as_ref()) {
            Some(target) => show_sources(SourcesRequest::new(target, details.map(|d| d.episodes).unwrap_or_default(), ask)),
            None if details.is_none() => say("None of your add-ons could say which episodes this series has."),
            None => say("No episode of this series is out yet."),
        }
    });
}

/// Asks for a source of something in Continue watching.
pub fn resume(entry: ProgressEntry, ask: bool) {
    if entry.item.is_youtube() {
        return play_youtube(&YouTubeVideo::from_progress(&entry));
    }
    spawn(async move {
        let mut target = entry.target();
        let mut episodes = Vec::new();
        if entry.number.is_some() {
            // Without the list of episodes it still plays, but does not know what comes next.
            if let Some(Ok(Some(details))) = within(Duration::from_secs(5), services().addons.details(&entry.item)).await {
                episodes = details.episodes;
            }
            if let Some(episode) = episodes.iter().find(|e| entry.is_for(e)) {
                target = PlaybackTarget::episode(entry.item.clone(), episode.clone());
            }
        }
        show_sources(SourcesRequest::new(target, episodes, ask));
    });
}

/// Marks a film, or these episodes, here and at Trakt.
pub fn mark(targets: &[PlaybackTarget], watched: bool) {
    let services = services();
    let fresh: Vec<_> = targets.iter().filter(|t| watched && !services.progress.find(t).is_some_and(|p| p.completed)).collect();
    services.progress.set_all_watched(targets, watched, now());
    for target in fresh {
        services.trakt.add_to_history(target);
    }
    // Watching more moves a title to the right list by itself, but this does not.
    if !watched
        && let Some(first) = targets.first()
        && let Some(entry) = services.library.find(&first.item).filter(|e| e.list() == WatchStatus::Completed)
    {
        let begun = services.progress.of(&entry.item).iter().any(|p| p.completed);
        services.library.set_status(&entry.item, if begun { WatchStatus::Watching } else { WatchStatus::Planned }, now());
    }
    services.marked.raise(&());
}

/// Marks a film, or every episode of a series that is out. Returns false if the episodes are not known.
pub async fn mark_all(item: &MediaItem, watched: bool) -> bool {
    if !item.is_series() {
        mark(&[PlaybackTarget::movie(item.clone(), &item.id)], watched);
        return true;
    }
    let episodes: Vec<Episode> =
        find(item).await.map(|d| d.episodes).unwrap_or_default().into_iter().filter(|e| e.season != Some(0) && e.is_released(now())).collect();
    if episodes.is_empty() {
        return false;
    }
    mark(&episodes.into_iter().map(|e| PlaybackTarget::episode(item.clone(), e)).collect::<Vec<_>>(), watched);
    true
}

pub fn is_watched(item: &MediaItem) -> bool {
    let services = services();
    if item.is_series() {
        services.library.find(item).is_some_and(|e| e.list() == WatchStatus::Completed)
    } else {
        services.progress.of(item).iter().any(|p| p.completed)
    }
}

/// The lists of the library, with the present one marked.
pub fn add_lists(menu: &mut Choices, item: &MediaItem) {
    let present = services().library.find(item).map(|e| e.list());
    for status in WatchStatus::ALL {
        let item = item.clone();
        menu.pick(status.name(), present == Some(status), move || services().library.set_status(&item, status, now()));
    }
}

/// Everything that a right click on the card of a title offers.
pub fn title_menu(item: &MediaItem, progress: Option<&ProgressEntry>) -> Choices {
    let mut menu = Choices::new();
    let play = |ask: bool| {
        let (item, progress) = (item.clone(), progress.cloned());
        move || match &progress {
            Some(entry) => resume(entry.clone(), ask),
            None => play_title(item.clone(), ask),
        }
    };
    menu.add(if progress.is_none_or(is_next) { "Play" } else { "Resume" }, play(false));
    menu.add("Choose a source", play(true));
    menu.add("Show details", {
        let item = item.clone();
        move || show_details(&item)
    });
    if item.is_movie() || item.is_series() {
        menu.line();
        let saved = services().library.contains(item);
        menu.add(if saved { "Remove from library" } else { "Add to library" }, {
            let item = item.clone();
            move || {
                services().library.toggle(&item, now());
            }
        });
        menu.sub(if saved { "Move to list" } else { "Add to list" }, |menu| add_lists(menu, item));
        menu.line();
        let series = item.is_series();
        if let Some(entry) = progress.filter(|p| p.number.is_some()) {
            let target = entry.target();
            menu.add("Mark this episode as watched", move || mark(std::slice::from_ref(&target), true));
        }
        let mark_item = |watched: bool| {
            let item = item.clone();
            move || {
                let item = item.clone();
                spawn(async move {
                    if !mark_all(&item, watched).await {
                        say("The episodes could not be looked up, so nothing was marked.");
                    }
                });
            }
        };
        let watched = is_watched(item);
        if !watched {
            menu.add(if series { "Mark all episodes as watched" } else { "Mark as watched" }, mark_item(true));
        }
        if watched || (series && services().progress.of(item).iter().any(|p| p.completed)) {
            menu.add(if series { "Mark all episodes as not watched" } else { "Mark as not watched" }, mark_item(false));
        }
    }
    if let Some(entry) = progress.cloned() {
        menu.add("Remove from Continue watching", move || {
            if is_next(&entry) {
                services().hide_next(&entry);
            } else {
                services().progress.forget(&entry.item);
            }
        });
    }
    menu
}

// YouTube

/// Opens what an address at YouTube points to.
pub fn open_youtube(address: String) {
    spawn(async move {
        match within(Duration::from_secs(30), services().youtube.find(&address)).await {
            Some(Ok(Some(YouTubeItem::Video(video)))) => play_youtube(&video),
            Some(Ok(Some(found))) => show_youtube(found),
            Some(Ok(None)) => {}
            Some(Err(error)) => say(error.message),
            None => say("YouTube took too long to answer."),
        }
    });
}

/// The videos of a channel or a playlist.
pub fn show_youtube(list: YouTubeItem) {
    go(Route::YouTubeList(Box::new(list)));
}

pub fn open_item(item: &YouTubeItem) {
    match item {
        YouTubeItem::Video(video) => play_youtube(video),
        list => show_youtube(list.clone()),
    }
}

/// What the user can do with something at YouTube.
pub fn youtube_menu(item: &YouTubeItem) -> Choices {
    let mut menu = Choices::new();
    let open = item.clone();
    menu.add(if matches!(item, YouTubeItem::Video(_)) { "Play" } else { "Open" }, move || open_item(&open));
    match item {
        YouTubeItem::Video(video) => {
            add_channel(&mut menu, video, say_here, false);
            let target = video.target();
            if services().progress.find(&target).is_some() {
                menu.add("Remove from history", move || services().progress.set_watched(&target, false, now()));
            }
        }
        YouTubeItem::Channel(channel) => {
            let channel = channel.clone();
            menu.add(if services().youtube_follows.contains(&channel.id) { "Stop following" } else { "Follow in Fernlight" }, move || {
                services().youtube_follows.toggle(&channel);
            });
        }
        YouTubeItem::Playlist(_) => {}
    }
    menu.line();
    let page = item.page();
    menu.add("Copy link", {
        let page = page.clone();
        move || native::copy(&page)
    });
    menu.add("Open in your browser", move || native::browse(&page));
    menu
}

pub fn say_here(text: String) {
    say(text);
}

/// Follow its channel, and go there.
pub fn add_channel(menu: &mut Choices, video: &YouTubeVideo, tell_user: fn(String), in_player: bool) {
    if video.channel.is_empty() {
        return;
    }
    menu.add(&follow_text(video), {
        let video = video.clone();
        move || toggle_follow(video.clone(), tell_user)
    });
    let video = video.clone();
    menu.add("Go to channel", move || {
        let video = video.clone();
        spawn(async move {
            let Some(channel) = find_channel(&video, tell_user).await else { return };
            show_youtube(YouTubeItem::Channel(channel));
            if in_player {
                tell(Msg::ComeForward);
            }
        });
    });
}

pub fn follow_text(video: &YouTubeVideo) -> String {
    if services().youtube_follows.contains_channel_of(video) { format!("Stop following {}", video.channel) } else { format!("Follow {}", video.channel) }
}

pub fn toggle_follow(video: YouTubeVideo, tell_user: fn(String)) {
    spawn(async move {
        let follows = &services().youtube_follows;
        if follows.contains_channel_of(&video) {
            let channels = follows.channels();
            if let Some(channel) = channels.iter().find(|c| video.channel_id.as_ref().map_or(c.title == video.channel, |id| c.id == *id)) {
                follows.toggle(channel);
            }
            return tell_user(format!("You no longer follow {}", video.channel));
        }
        let Some(channel) = find_channel(&video, tell_user).await else { return };
        if !follows.contains(&channel.id) {
            follows.toggle(&channel);
        }
        tell_user(format!("You follow {}. Its new videos are on the YouTube page.", channel.title));
    });
}

async fn find_channel(video: &YouTubeVideo, tell_user: fn(String)) -> Option<YouTubeChannel> {
    let found: Option<Result<YouTubeChannel>> = within(Duration::from_secs(20), services().youtube.channel_of(video)).await;
    match found {
        Some(Ok(channel)) => Some(channel),
        Some(Err(error)) => {
            tell_user(error.message);
            None
        }
        None => {
            tell_user("YouTube took too long to answer.".into());
            None
        }
    }
}
