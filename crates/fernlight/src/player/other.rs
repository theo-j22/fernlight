//! A video player outside this app that the user has chosen in the settings.

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use fernlight_core::models::StreamSource;
use fernlight_core::player::{OtherPlayer, mpv_arguments, mpv_question, other_player, read_mpv, read_vlc, vlc_arguments};
use fernlight_core::progress::PlaybackTarget;
use fernlight_core::storage::log;
use fernlight_core::util::spawn;
use rand::Rng;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient};

use super::PlayerRequest;
use crate::services::{now, services, settings};
use crate::ui::join;

const ASK_INTERVAL: Duration = Duration::from_secs(2);
const SAVE_INTERVAL: Duration = Duration::from_secs(10);
const START_LIMIT: Duration = Duration::from_secs(60);

pub fn name() -> Option<String> {
    let program = settings().other_player.clone();
    Path::new(&program).file_stem().map(|n| n.to_string_lossy().into_owned())
}

/// Links that need extra headers, and torrents, only play inside the app.
pub fn can_play(url: &str, source: Option<&StreamSource>) -> bool {
    name().is_some()
        && fernlight_core::util::web(url).is_some()
        && source.is_none_or(|s| s.torrent.is_none() && s.server_id.is_none() && s.request_headers.is_empty())
}

/// Plays it there, if the user always wants that and it can be done.
pub fn play(request: &PlayerRequest) -> bool {
    settings().use_other_player
        && can_play(&request.url, request.source.as_ref())
        && start(&request.url, &request.target, services().progress.resume_position(&request.target))
}

/// Opens the video there. VLC and mpv start where the user left off, and tell how far they are.
pub fn start(url: &str, target: &PlaybackTarget, start_ms: i64) -> bool {
    let program = settings().other_player.clone();
    let title = join([Some(target.item.name.clone()), Some(target.subtitle())]);
    let kind = other_player(&program);
    let secret = format!("{:032x}", rand::rng().random::<u128>());
    let port = free_port();
    let arguments = match kind {
        OtherPlayer::Vlc => vlc_arguments(url, &title, start_ms, port, &secret),
        OtherPlayer::Mpv => mpv_arguments(url, &title, start_ms, &format!("fernlight-{secret}")),
        OtherPlayer::Unknown => vec![url.to_owned()],
    };
    let mut command = Command::new(&program);
    // In the app's own folder it would keep that folder in use after the app has closed.
    if let Some(folder) = Path::new(&program).parent() {
        command.current_dir(folder);
    }
    match command.args(arguments).spawn() {
        Ok(process) => {
            let place = match kind {
                OtherPlayer::Vlc => Place::Vlc(port, secret),
                OtherPlayer::Mpv => Place::Mpv(format!(r"\\.\pipe\fernlight-{secret}"), None),
                OtherPlayer::Unknown => return true,
            };
            spawn(follow(process, target.clone(), place));
            true
        }
        Err(error) => {
            log(error);
            false
        }
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind(("127.0.0.1", 0)).and_then(|l| l.local_addr()).map_or(49_160, |a| a.port())
}

/// Notes the position for as long as the other player is open.
async fn follow(mut process: std::process::Child, target: PlaybackTarget, mut place: Place) {
    let (mut last, mut saved): (Option<(i64, i64)>, Option<(i64, i64)>) = (None, None);
    let started = Instant::now();
    let mut saved_at = started;
    let save = |(position, duration): (i64, i64)| services().progress.record(&target, position, duration, false, now());
    while matches!(process.try_wait(), Ok(None)) {
        tokio::time::sleep(ASK_INTERVAL).await;
        if let Ok(Some(answer)) = tokio::time::timeout(ASK_INTERVAL, place.ask()).await {
            last = Some(answer);
        }
        // A player that does not answer at all is left alone.
        if last.is_none() && started.elapsed() > START_LIMIT {
            return;
        }
        if last != saved && saved_at.elapsed() > SAVE_INTERVAL
            && let Some(at) = last
        {
            (saved, saved_at) = (last, Instant::now());
            save(at);
        }
    }
    if last != saved
        && let Some(at) = last
    {
        save(at);
    }
    services().sync.send_soon();
}

/// Where the other player answers.
enum Place {
    Vlc(u16, String),
    Mpv(String, Option<BufReader<NamedPipeClient>>),
}

impl Place {
    /// The position and the duration.
    async fn ask(&mut self) -> Option<(i64, i64)> {
        match self {
            Self::Vlc(port, password) => {
                let http = &services().cast_http;
                let question = http.get(&format!("http://127.0.0.1:{port}/requests/status.json")).basic_auth("", Some(password.as_str()));
                let answer = http.send(question).await.ok()?;
                if !answer.status().is_success() {
                    return None;
                }
                read_vlc(&answer.text().await.ok()?)
            }
            Self::Mpv(name, pipe) => {
                // After a failure, the next question starts afresh.
                let mut open = match pipe.take() {
                    Some(open) => open,
                    None => BufReader::new(ClientOptions::new().open(&*name).ok()?),
                };
                open.write_all(format!("{}{}", mpv_question(1, "time-pos"), mpv_question(2, "duration")).as_bytes()).await.ok()?;
                let (mut time, mut duration) = (None, None);
                while time.is_none() || duration.is_none() {
                    let mut line = String::new();
                    if open.read_line(&mut line).await.ok()? == 0 {
                        return None;
                    }
                    match read_mpv(&line) {
                        Some((1, value)) => time = Some(value),
                        Some((2, value)) => duration = Some(value),
                        _ => {}
                    }
                }
                *pipe = Some(open);
                Some(((time? * 1000.0) as i64, (duration? * 1000.0) as i64))
            }
        }
    }
}
