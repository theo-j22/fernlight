//! What is being saved on this PC, and what can be watched without internet.

use std::time::Duration;

use fernlight_core::downloads::{Download, DownloadState};
use fernlight_core::util::Watch;
use windows_reactor::*;

use crate::dialogs::confirm;
use crate::native;
use crate::picture::{picture, width_for};
use crate::services::{download_folder, services, settings};
use crate::shell::{Msg, show_details, tell};
use crate::ui::*;

const SECOND: Duration = Duration::from_secs(1);

pub struct Downloads {
    scroller: Scroller,
    all: Vec<Download>,
    free: Option<i64>,
    _clock: ComponentTimer,
    _watches: Vec<Watch>,
}

pub enum DownloadsMsg {
    Changed,
    Clock,
}

impl Component for Downloads {
    type Input = u64;
    type Message = DownloadsMsg;

    fn create(visit: &u64, context: &ComponentContext<Self>) -> Self {
        let watches = [&services().downloads.changed, &services().progress.changed].map(|event| {
            let done = context.completion();
            event.watch(move |()| {
                done.clone().complete(DownloadsMsg::Changed);
            })
        });
        let clock = context.set_timeout(SECOND, DownloadsMsg::Clock);
        let mut page = Self { scroller: Scroller::new(*visit), all: Vec::new(), free: None, _clock: clock, _watches: watches.into() };
        page.show();
        page
    }

    fn update(&mut self, message: DownloadsMsg, context: &ComponentContext<Self>) {
        if matches!(message, DownloadsMsg::Clock) {
            self._clock = context.set_timeout(SECOND, DownloadsMsg::Clock);
            if !services().downloads.has_active() {
                return;
            }
        }
        self.show();
    }

    fn view(&self, _: &u64, context: &mut ViewContext<Self>) -> View {
        let look = context.use_context(&LOOK);
        let owner = services().owner();
        let mine: Vec<&Download> = self.all.iter().filter(|d| d.owner == owner).collect();
        let active: Vec<_> = mine.iter().copied().filter(|d| d.state != DownloadState::Done).rev().collect();
        // The title saved last comes first, with its episodes in order.
        let mut titles: Vec<(&str, Vec<&Download>)> = Vec::new();
        for download in mine.iter().copied().filter(|d| d.state == DownloadState::Done) {
            match titles.iter_mut().find(|(id, _)| *id == download.item.id) {
                Some((_, saved)) => saved.push(download),
                None => titles.push((&download.item.id, vec![download])),
            }
        }
        for (_, saved) in &mut titles {
            saved.sort_by_key(|d| (d.episode.as_ref().and_then(|e| e.season), d.episode.as_ref().and_then(|e| e.number)));
        }
        let ready: Vec<_> = titles.into_iter().flat_map(|(_, saved)| saved).collect();

        let others = self.all.len() - mine.len();
        let space = join([
            Some(format!("In {}", download_folder(&settings()).display())),
            Some(format!("{} used", size(self.all.iter().map(|d| d.bytes).sum()))),
            self.free.map(|free| format!("{} free", size(free))),
            (others > 0).then(|| format!("{others} saved with other profiles")),
        ]);
        let mut parts = Parts::new();
        parts.add("title", title("Downloads")).add("space", quiet(&space).text_wrapping(TextWrapping::Wrap)).when(mine.is_empty(), "empty", || {
            body("Nothing saved yet. Open a film or series and choose Save offline. Saved videos play here without internet.").into()
        });
        for (name, downloads) in [("In progress", active), ("Ready to watch", ready)] {
            if !downloads.is_empty() {
                parts.add(name, section(name));
                parts.add(format!("{name} list"), StackPanel::new().spacing(8.0).keyed_children(downloads.into_iter().map(|d| keyed(d.id.clone(), row(d, &look)))));
            }
        }
        narrow(&self.scroller, 1100.0, parts.stack(16.0))
    }
}

impl Downloads {
    fn show(&mut self) {
        self.all = services().downloads.all();
        self.free = native::free_space(&download_folder(&settings()));
    }
}

fn row(download: &Download, look: &Look) -> View {
    use DownloadState::{Done, Failed, Paused, Running, Waiting};
    let (item, state) = (&download.item, download.state);
    let missing = state == Done && !download.is_playable();
    let watched = if state == Done { services().progress.find(&download.target()) } else { None };
    let weight = match download.total {
        Some(total) if state != Done => format!("{} of {}", size(download.bytes), size(total)),
        _ => size(download.bytes),
    };
    let status = match state {
        Waiting => join([Some("Waiting".to_owned()), (download.bytes > 0).then_some(weight)]),
        Running if download.problem.is_some() => join([Some(weight), download.problem.clone()]),
        Running => join([
            Some(weight),
            (download.bytes_per_second > 0).then(|| format!("{:.1} MB/s", download.bytes_per_second as f64 / 1e6)),
            time_left(download),
            download.peers.map(|peers| if peers == 0 { "Looking for people who share this torrent".into() } else { format!("{peers} connected") }),
        ]),
        Paused => join([Some("Paused".to_owned()), Some(weight)]),
        Failed => download.problem.clone().unwrap_or_else(|| "This download failed.".into()),
        Done if missing => "The file is no longer there.".into(),
        Done => join([
            Some(weight),
            (!download.subtitles.is_empty()).then(|| format!("{} subtitle files", download.subtitles.len())),
            watched.as_ref().map(|p| if p.completed { "Watched".into() } else { left(p) }),
        ]),
    };
    let source = download.source.name.as_ref().map(|n| n.lines().collect::<Vec<_>>().join(" "));
    let about = join([Some(download.target().subtitle()), Some(download.source.addon_name.clone()), source]);
    let mut words = Parts::new();
    words.add("name", one_line(strong(&item.name))).add("about", one_line(quiet(&about))).when(
        state != Done || watched.as_ref().is_some_and(|p| !p.completed),
        "bar",
        || {
            ProgressBar::new()
                .maximum(1.0)
                .value(watched.as_ref().map_or_else(|| download.fraction(), |p| p.fraction()))
                .is_indeterminate(state == Running && (download.total.is_none() || (download.bytes == 0 && download.bytes_per_second == 0)))
                .show_paused(state == Paused)
                .show_error(state == Failed)
                .into()
        },
    );
    words.add("status", quiet(&status).text_wrapping(TextWrapping::Wrap));

    let main = match state {
        Waiting | Running => "Pause",
        Paused => "Resume",
        Failed => "Try again",
        Done => "Play",
    };
    let click = {
        let download = download.clone();
        move || match state {
            Done => tell(Msg::PlayDownload(download.clone())),
            Waiting | Running => services().downloads.pause(&download.id),
            Paused | Failed => services().downloads.resume(&download.id),
        }
    };
    let mut more = Choices::new();
    more.add("Show details", {
        let item = item.clone();
        move || show_details(&item)
    });
    if download.is_playable() {
        let file = download.file.clone();
        more.add("Show in folder", move || native::reveal(&file));
    }
    more.line().add(if state == Done { "Delete from this PC" } else { "Cancel and delete" }, {
        let download = download.clone();
        move || remove(&download)
    });
    let buttons = StackPanel::new().orientation(Orientation::Horizontal).spacing(8.0).grid_column(2).vertical_alignment(VerticalAlignment::Center).children((
        button(main, click).min_width(104.0).is_enabled(!missing),
        Button::new().automation_name("More").content(glyph("\u{E712}", 16.0)).menu(more.menu()),
    ));
    let poster = Border::new().width(48.0).height(72.0).corner_radius(4.0).background(look.card()).content(picture(item.poster.clone(), width_for(item.shape)));
    let line = Grid::new().column_spacing(16.0).columns([GridLength::Auto, GridLength::Star(1.0), GridLength::Auto]).children((
        poster,
        words.stack(4.0).grid_column(1).vertical_alignment(VerticalAlignment::Center),
        buttons,
    ));
    card(look, line).padding(12.0).into()
}

fn time_left(download: &Download) -> Option<String> {
    let total = download.total.filter(|_| download.bytes_per_second > 0)?;
    let minutes = (total - download.bytes) / download.bytes_per_second / 60;
    Some(match minutes {
        60.. => format!("{} h {} min left", minutes / 60, minutes % 60),
        1.. => format!("{minutes} min left"),
        _ => "less than a minute left".into(),
    })
}

fn remove(download: &Download) {
    let id = download.id.clone();
    if !download.is_playable() {
        return services().downloads.remove(&id);
    }
    let text = format!("{} will be deleted from this PC. You can save it again later.", join([Some(download.item.name.clone()), Some(download.target().subtitle())]));
    let download = download.clone();
    confirm("Delete this video?", &text, "Delete", move || {
        tell(Msg::StopPlaying(download.clone())); // Windows does not delete a file that is open.
        let id = id.clone();
        fernlight_core::util::spawn(async move {
            tokio::time::sleep(Duration::from_millis(800)).await;
            services().downloads.remove(&id);
        });
    });
}
