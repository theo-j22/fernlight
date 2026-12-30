//! Hands one video to one device on the home network. Many TVs cannot open https addresses, send the headers a source asks
//! for, or read files on this PC. Only the chosen device, using an address nobody can guess, gets an answer.

use std::collections::BTreeMap;
use std::io::SeekFrom;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use futures::future::BoxFuture;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeek, AsyncSeekExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_util::sync::CancellationToken;

use crate::dlna;
use crate::util::*;

pub trait ReadSeek: AsyncRead + AsyncSeek + Send + Unpin {}
impl<T: AsyncRead + AsyncSeek + Send + Unpin> ReadSeek for T {}

type Opening = BoxFuture<'static, Result<(Box<dyn ReadSeek>, u64)>>;

#[derive(Clone)]
pub enum RelaySource {
    Web { url: String, headers: BTreeMap<String, String>, http: Http },
    File(PathBuf),
    /// Opened once for every request, with its length.
    Stream(Arc<dyn Fn() -> Opening + Send + Sync>),
}

pub struct Relay {
    pub url: String,
    pub content_type: String,
    closing: CancellationToken,
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.closing.cancel();
    }
}

struct Server {
    source: RelaySource,
    device: IpAddr,
    path: String,
    content_type: String,
}

const MOST: usize = 16 * 1024;

impl Relay {
    pub fn new(here: IpAddr, device: IpAddr, source: RelaySource, content_type: &str) -> Result<Self> {
        let listener = std::net::TcpListener::bind((here, 0))?;
        listener.set_nonblocking(true)?;
        let path = format!("/{}/video", random_name());
        let url = format!("http://{}{path}", listener.local_addr()?);
        let closing = CancellationToken::new();
        let (server, closed) = (Arc::new(Server { source, device, path, content_type: content_type.into() }), closing.clone());
        spawn(async move {
            let Ok(listener) = tokio::net::TcpListener::from_std(listener) else { return };
            while let Some(Ok((client, from))) = closed.run_until_cancelled(listener.accept()).await {
                if from.ip().to_canonical() != server.device {
                    continue;
                }
                let (server, closed) = (server.clone(), closed.clone());
                // An error means that the device closed the connection, which it does on every seek, or that the source did.
                spawn(async move { closed.run_until_cancelled(server.serve(client)).await });
            }
        });
        Ok(Self { url, content_type: content_type.into(), closing })
    }
}

impl Server {
    async fn serve(&self, mut client: TcpStream) -> Result<()> {
        let Ok(Some(request)) = tokio::time::timeout(Duration::from_secs(10), read_request(&mut client)).await else { return Ok(()) };
        let mut lines = request.split("\r\n");
        let mut first = lines.next().unwrap_or_default().split(' ');
        let (method, path) = (first.next().unwrap_or_default(), first.next().unwrap_or_default());
        if !matches!(method, "GET" | "HEAD") || path != self.path {
            return self.head(&mut client, "404 Not Found", Some(0), None).await;
        }
        let range = lines.find_map(|l| l.get(..6).filter(|n| n.eq_ignore_ascii_case("range:")).map(|_| l[6..].trim()));
        let head = method == "HEAD";
        match &self.source {
            RelaySource::Web { url, headers, http } => self.send_web(&mut client, head, range, url, headers, http).await,
            RelaySource::File(path) => {
                let file = tokio::fs::File::open(path).await?;
                let length = file.metadata().await?.len();
                self.send_file(&mut client, head, range, Box::new(file), length).await
            }
            RelaySource::Stream(open) => {
                let (file, length) = open().await?;
                self.send_file(&mut client, head, range, file, length).await
            }
        }
    }

    async fn send_web(&self, client: &mut TcpStream, head: bool, range: Option<&str>, url: &str, headers: &BTreeMap<String, String>, http: &Http) -> Result<()> {
        let lost = |_| Error::temporary("The source closed the connection.");
        // Some sources refuse HEAD, so the headers always come from a GET.
        let mut request = headers.iter().fold(http.get(url), |r, (name, value)| r.header(name, value));
        if let Some(range) = range {
            request = request.header("Range", range);
        }
        let mut response = http.send(request).await.map_err(lost)?;
        let content_range = response.headers().get("content-range").and_then(|v| v.to_str().ok()).map(str::to_owned);
        self.head(client, &response.status().to_string(), response.content_length(), content_range.as_deref()).await?;
        if !head {
            while let Some(part) = response.chunk().await.map_err(|e| lost(e.into()))? {
                client.write_all(&part).await?;
            }
        }
        Ok(client.shutdown().await?)
    }

    async fn send_file(&self, client: &mut TcpStream, head: bool, range: Option<&str>, mut file: Box<dyn ReadSeek>, length: u64) -> Result<()> {
        let (mut from, mut to) = (0, length);
        match range.and_then(|r| read_range(r, length)) {
            Some((start, end)) if start >= end => return self.head(client, "416 Range Not Satisfiable", Some(0), Some(&format!("bytes */{length}"))).await,
            Some((start, end)) => {
                (from, to) = (start, end);
                self.head(client, "206 Partial Content", Some(to - from), Some(&format!("bytes {from}-{}/{length}", to - 1))).await?;
            }
            None => self.head(client, "200 OK", Some(length), None).await?,
        }
        if head {
            return Ok(());
        }
        file.seek(SeekFrom::Start(from)).await?;
        let mut buffer = vec![0; 1 << 16];
        let mut left = to - from;
        while left > 0 {
            let most = left.min(buffer.len() as u64) as usize;
            let read = file.read(&mut buffer[..most]).await?;
            if read == 0 {
                break;
            }
            client.write_all(&buffer[..read]).await?;
            left -= read as u64;
        }
        Ok(client.shutdown().await?)
    }

    async fn head(&self, client: &mut TcpStream, status: &str, length: Option<u64>, content_range: Option<&str>) -> Result<()> {
        let mut text = format!("HTTP/1.1 {status}\r\nContent-Type: {}\r\nAccept-Ranges: bytes\r\nConnection: close\r\n", self.content_type);
        if let Some(length) = length {
            text += &format!("Content-Length: {length}\r\n");
        }
        if let Some(range) = content_range {
            text += &format!("Content-Range: {range}\r\n");
        }
        text += &format!("transferMode.dlna.org: Streaming\r\ncontentFeatures.dlna.org: {}\r\n\r\n", dlna::FEATURES);
        Ok(client.write_all(text.as_bytes()).await?)
    }
}

async fn read_request(client: &mut TcpStream) -> Option<String> {
    let mut bytes = vec![];
    let mut buffer = [0; 2048];
    while bytes.len() < MOST {
        let read = client.read(&mut buffer).await.ok().filter(|&r| r > 0)?;
        bytes.extend_from_slice(&buffer[..read]);
        if let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
            return Some(String::from_utf8_lossy(&bytes[..end]).into_owned());
        }
    }
    None
}

/// The first byte and the one after the last. None if it cannot be understood, which means everything.
fn read_range(text: &str, length: u64) -> Option<(u64, u64)> {
    let (from, to) = text.strip_prefix("bytes=")?.trim().split_once('-')?;
    if to.contains(',') {
        return None;
    }
    match (from.trim(), to.trim()) {
        ("", "") => None,
        ("", last) => Some((length.saturating_sub(last.parse().ok()?), length)),
        (from, "") => Some((from.parse().ok()?, length)),
        (from, to) => Some((from.parse().ok()?, to.parse::<u64>().ok()?.saturating_add(1).min(length))),
    }
}
