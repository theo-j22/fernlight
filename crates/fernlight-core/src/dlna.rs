//! TVs and speakers on the home network that play what they are told to over UPnP (also called DLNA).

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use futures::future::join_all;
use futures::stream::{FuturesUnordered, StreamExt};
use roxmltree::{Document, Node};
use tokio::net::UdpSocket;
use url::Url;

use crate::fail;
use crate::relay::{Relay, RelaySource};
use crate::util::*;

pub const FEATURES: &str = "DLNA.ORG_OP=01;DLNA.ORG_CI=0;DLNA.ORG_FLAGS=01700000000000000000000000000000";
const RENDERER: &str = "urn:schemas-upnp-org:device:MediaRenderer:1";
const TRANSPORT: &str = "urn:schemas-upnp-org:service:AVTransport:";
const RENDERING: &str = "urn:schemas-upnp-org:service:RenderingControl:";
const MULTICAST: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(239, 255, 255, 250)), 1900);

/// What a TV says it is doing.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CastStatus {
    pub state: String,
    pub position: Duration,
    pub duration: Duration,
}

impl CastStatus {
    pub fn is_playing(&self) -> bool {
        self.state == "PLAYING"
    }

    pub fn is_stopped(&self) -> bool {
        matches!(self.state.as_str(), "STOPPED" | "NO_MEDIA_PRESENT")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Service {
    kind: String,
    url: Url,
}

#[derive(Clone)]
pub struct DlnaDevice {
    http: Http,
    pub id: String,
    pub name: String,
    pub address: IpAddr,
    transport: Service,
    rendering: Option<Service>,
}

/// Asks the network for devices and reports each one once, until dropped.
pub async fn discover(http: &Http, found: impl Fn(DlnaDevice) + Sync) {
    let seen = Mutex::new(HashSet::new());
    let addresses = if_addrs::get_if_addrs().unwrap_or_default().into_iter().filter(|a| !a.is_loopback()).map(|a| a.ip()).filter(IpAddr::is_ipv4);
    join_all(addresses.map(|address| search(http, address, &seen, &found))).await;
}

async fn search(http: &Http, local: IpAddr, seen: &Mutex<HashSet<Url>>, found: &(impl Fn(DlnaDevice) + Sync)) {
    // An adapter may be unable to search. The others still can.
    let Ok(socket) = UdpSocket::bind((local, 0)).await else { return };
    let question = format!("M-SEARCH * HTTP/1.1\r\nHOST: {MULTICAST}\r\nMAN: \"ssdp:discover\"\r\nMX: 2\r\nST: {RENDERER}\r\n\r\n");
    // Answers can get lost, so the question is repeated.
    let mut again = tokio::time::interval(Duration::from_secs(4));
    let mut describing = FuturesUnordered::new();
    let mut buffer = [0; 4096];
    loop {
        tokio::select! {
            _ = again.tick() => if socket.send_to(question.as_bytes(), MULTICAST).await.is_err() { return },
            Some(device) = describing.next(), if !describing.is_empty() => if let Ok(Some(device)) = device { found(device) },
            answer = socket.recv_from(&mut buffer) => {
                let Ok((length, from)) = answer else { continue };
                let text = String::from_utf8_lossy(&buffer[..length]).into_owned();
                let location = text.lines().find_map(|l| l.get(..9).filter(|n| n.eq_ignore_ascii_case("location:")).map(|_| l[9..].trim()));
                // A device may only describe itself, not send the app to another address.
                let Some(url) = location.and_then(web).filter(|u| u.host_str() == Some(&from.ip().to_string())) else { continue };
                if seen.hold().insert(url.clone()) {
                    describing.push(describe(http, url));
                }
            }
        }
    }
}

/// Reads a device's description, or returns none if it cannot play video on request.
pub async fn describe(http: &Http, url: Url) -> Result<Option<DlnaDevice>> {
    const SILENT: &str = "The device did not describe itself.";
    let response = http.send(http.get(url.as_str())).await.map_err(|_| Error::new(SILENT))?;
    if !response.status().is_success() {
        fail!("{SILENT}");
    }
    let text = text_of(read_all(response, 1 << 20).await.map_err(|_| Error::new(SILENT))?);
    // Document type definitions, which could load files or exhaust memory, are refused.
    let xml = Document::parse(&text).map_err(|_| Error::new(SILENT))?;
    let root = value(xml.root(), "URLBase").and_then(|b| Url::parse(&b).ok()).filter(|b| b.host_str() == url.host_str()).unwrap_or_else(|| url.clone());
    let service = |kind: &str| {
        let service = xml.descendants().find(|n| n.tag_name().name() == "service" && value(*n, "serviceType").is_some_and(|t| t.starts_with(kind)))?;
        let control = root.join(&value(service, "controlURL")?).ok().filter(|c| c.host_str() == url.host_str())?;
        Some(Service { kind: value(service, "serviceType")?, url: control })
    };
    let (Some(transport), Some(Ok(address))) = (service(TRANSPORT), url.host_str().map(str::parse)) else { return Ok(None) };
    let device = xml.descendants().find(|n| n.tag_name().name() == "device");
    let about = |name| device.and_then(|d| value(d, name));
    Ok(Some(DlnaDevice {
        http: http.clone(), id: about("UDN").unwrap_or_else(|| url.to_string()), name: about("friendlyName").unwrap_or_else(|| address_text(&url)),
        address, transport, rendering: service(RENDERING),
    }))
}

fn address_text(url: &Url) -> String {
    url.host_str().unwrap_or_default().into()
}

impl DlnaDevice {
    pub async fn load(&self, url: &str, content_type: &str, title: &str) -> Result<()> {
        let about = format!(
            "<DIDL-Lite xmlns=\"urn:schemas-upnp-org:metadata-1-0/DIDL-Lite/\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\" \
             xmlns:upnp=\"urn:schemas-upnp-org:metadata-1-0/upnp/\"><item id=\"0\" parentID=\"-1\" restricted=\"1\"><dc:title>{}</dc:title>\
             <upnp:class>object.item.videoItem.movie</upnp:class><res protocolInfo=\"http-get:*:{}:{FEATURES}\">{}</res></item></DIDL-Lite>",
            escape_xml(title), escape_xml(content_type), escape_xml(url));
        self.call(&self.transport, "SetAVTransportURI", &[("CurrentURI", url), ("CurrentURIMetaData", &about)]).await.map(drop)
    }

    pub async fn play(&self) -> Result<()> {
        self.call(&self.transport, "Play", &[("Speed", "1")]).await.map(drop)
    }

    pub async fn pause(&self) -> Result<()> {
        self.call(&self.transport, "Pause", &[]).await.map(drop)
    }

    pub async fn stop(&self) -> Result<()> {
        self.call(&self.transport, "Stop", &[]).await.map(drop)
    }

    pub async fn seek(&self, position: Duration) -> Result<()> {
        let seconds = position.as_secs();
        let target = format!("{}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60);
        self.call(&self.transport, "Seek", &[("Unit", "REL_TIME"), ("Target", &target)]).await.map(drop)
    }

    pub async fn set_volume(&self, percent: i32) -> Result<()> {
        let Some(rendering) = &self.rendering else { return Ok(()) };
        self.call(rendering, "SetVolume", &[("Channel", "Master"), ("DesiredVolume", &percent.clamp(0, 100).to_string())]).await.map(drop)
    }

    pub async fn status(&self) -> Result<CastStatus> {
        let state = self.call(&self.transport, "GetTransportInfo", &[]).await?;
        let position = self.call(&self.transport, "GetPositionInfo", &[]).await?;
        let time = |name| find(&position, name).and_then(|t| read_time(&t)).unwrap_or_default();
        Ok(CastStatus { state: find(&state, "CurrentTransportState").unwrap_or_default(), position: time("RelTime"), duration: time("TrackDuration") })
    }

    async fn call(&self, service: &Service, action: &str, arguments: &[(&str, &str)]) -> Result<String> {
        let arguments: String = arguments.iter().map(|(name, value)| format!("<{name}>{}</{name}>", escape_xml(value))).collect();
        let body = format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?><s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" \
             s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\"><s:Body><u:{action} xmlns:u=\"{}\"><InstanceID>0</InstanceID>{arguments}</u:{action}></s:Body></s:Envelope>",
            escape_xml(&service.kind));
        let request = self.http.post(service.url.as_str()).header("Content-Type", "text/xml; charset=utf-8")
            .header("SOAPACTION", format!("\"{}#{action}\"", service.kind)).body(body);
        let silent = || Error::new(format!("{} did not answer.", self.name));
        let response = self.http.send(request).await.map_err(|_| silent())?;
        if !response.status().is_success() {
            fail!("{} refused. It may not support this kind of video.", self.name);
        }
        let text = text_of(read_all(response, 1 << 20).await.map_err(|_| silent())?);
        Document::parse(&text).map_err(|_| silent())?;
        Ok(text)
    }
}

fn find(xml: &str, name: &str) -> Option<String> {
    value(Document::parse(xml).ok()?.root(), name)
}

fn value(parent: Node, name: &str) -> Option<String> {
    let text: String = parent.descendants().find(|n| n.is_element() && n.tag_name().name() == name)?.descendants().filter(|n| n.is_text()).filter_map(|n| n.text()).collect();
    Some(text.trim().to_owned()).filter(|t| !t.is_empty())
}

fn escape_xml(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Hours, minutes and seconds, as in "1:02:03.5".
fn read_time(text: &str) -> Option<Duration> {
    let seconds = text.split(':').try_fold(0.0, |all, part| Some(all * 60.0 + part.parse::<f64>().ok()?))?;
    Duration::try_from_secs_f64(seconds).ok()
}

/// One video playing on a TV.
pub struct CastSession {
    pub device: DlnaDevice,
    _relay: Relay,
}

impl CastSession {
    pub async fn start(device: DlnaDevice, source: RelaySource, file_name: &str, title: &str, from: Duration) -> Result<Self> {
        const CLOSED: &str = "This PC could not open a connection for the TV.";
        let here = address_towards(device.address).map_err(|_| Error::new(CLOSED))?;
        let relay = Relay::new(here, device.address, source, content_type_for(file_name)).map_err(|_| Error::new(CLOSED))?;
        device.load(&relay.url, &relay.content_type, title).await?;
        device.play().await?;
        if !from.is_zero() {
            seek_when_ready(&device, from).await?;
        }
        Ok(Self { device, _relay: relay })
    }
}

/// A TV only accepts a seek once it has started playing.
async fn seek_when_ready(device: &DlnaDevice, to: Duration) -> Result<()> {
    for _ in 0..20 {
        if device.status().await?.is_playing() {
            device.seek(to).await.ok(); // Otherwise it plays, but from the start.
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    Ok(())
}

fn address_towards(device: IpAddr) -> std::io::Result<IpAddr> {
    let socket = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    socket.connect((device, 9))?;
    Ok(socket.local_addr()?.ip())
}

pub fn content_type_for(name: &str) -> &'static str {
    match Path::new(name).extension().map(|e| e.to_string_lossy().to_lowercase()).as_deref() {
        Some("mkv") => "video/x-matroska",
        Some("webm") => "video/webm",
        Some("avi") => "video/x-msvideo",
        Some("mov") => "video/quicktime",
        Some("ts" | "m2ts") => "video/mp2t",
        Some("m3u8") => "application/vnd.apple.mpegurl",
        _ => "video/mp4",
    }
}

#[cfg(test)]
mod tests {
    include!("tests/dlna.rs");
}
