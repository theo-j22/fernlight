use super::*;
use crate::testing::*;
use std::collections::BTreeMap;
use std::sync::Arc;

const LOCAL: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

fn relay(folder: &Folder, device: IpAddr) -> Relay {
    let file = folder.join("a.mp4");
    std::fs::write(&file, "0123456789").unwrap();
    Relay::new(LOCAL, device, RelaySource::File(file), "video/mp4").unwrap()
}

async fn get(url: &str, range: Option<&str>) -> reqwest::Result<reqwest::Response> {
    let request = reqwest::Client::builder().no_proxy().build()?.get(url);
    match range {
        Some(range) => request.header("Range", format!("bytes={range}")),
        None => request,
    }.send().await
}

#[tokio::test]
async fn the_relay_serves_a_file_whole_and_in_parts() {
    let folder = Folder::new();
    let relay = relay(&folder, LOCAL);
    assert_eq!(get(&relay.url, None).await.unwrap().text().await.unwrap(), "0123456789");
    for (range, expected) in [("2-4", "234"), ("7-", "789"), ("-2", "89")] {
        let answer = get(&relay.url, Some(range)).await.unwrap();
        assert_eq!(answer.status(), 206);
        assert_eq!(answer.text().await.unwrap(), expected);
    }
}

#[tokio::test]
async fn the_relay_passes_on_headers_and_ranges_to_a_web_source() {
    let seen = Arc::new(Mutex::new(None));
    let there = seen.clone();
    let http = Http::fake(move |request| {
        let header = |name| request.headers().get(name).map(|v| v.to_str().unwrap().to_owned());
        *there.hold() = Some((header("referer"), header("range")));
        async { reply_with(206, "video", &[("content-range", "bytes 5-9/10")]) }
    });
    let headers = BTreeMap::from([("Referer".to_owned(), "https://site.test/".to_owned())]);
    let source = RelaySource::Web { http, url: "https://cdn.test/film.mkv".into(), headers };
    let relay = Relay::new(LOCAL, LOCAL, source, "video/x-matroska").unwrap();
    let answer = get(&relay.url, Some("5-")).await.unwrap();
    assert_eq!((answer.headers()["content-type"].to_str().unwrap(), answer.headers()["content-range"].to_str().unwrap()), ("video/x-matroska", "bytes 5-9/10"));
    assert_eq!(answer.text().await.unwrap(), "video");
    assert_eq!(seen.hold().clone(), Some((Some("https://site.test/".into()), Some("bytes=5-".into()))));
}

#[tokio::test]
async fn the_relay_answers_only_the_chosen_device_at_the_secret_address() {
    let folder = Folder::new();
    let open = relay(&folder, LOCAL);
    let wrong = Url::parse(&open.url).unwrap().join("/video").unwrap();
    assert_eq!(get(wrong.as_str(), None).await.unwrap().status(), 404);
    let other = relay(&folder, "192.0.2.1".parse().unwrap());
    assert!(get(&other.url, None).await.is_err());
}

const TV: &str = r#"<root xmlns="urn:schemas-upnp-org:device-1-0"><device><friendlyName>Living room &amp; more</friendlyName><UDN>uuid:1</UDN>
    <serviceList><service><serviceType>urn:schemas-upnp-org:service:AVTransport:1</serviceType><controlURL>/av</controlURL></service></serviceList>
    </device></root>"#;

#[tokio::test]
async fn a_tv_is_told_what_to_play_and_from_where() {
    let calls = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let refuse = Arc::new(Mutex::new(false));
    let (heard, refusing) = (calls.clone(), refuse.clone());
    let http = Http::fake(move |request| {
        let answer = if request.method() == "GET" {
            reply(200, TV)
        } else if *refusing.hold() {
            reply(500, "<a/>")
        } else {
            let action = request.headers()["soapaction"].to_str().unwrap().trim_matches('"').split_once('#').unwrap().1.to_owned();
            heard.hold().push((action.clone(), body(&request)));
            reply(200, match action.as_str() {
                "GetTransportInfo" => "<r><CurrentTransportState>PLAYING</CurrentTransportState></r>",
                "GetPositionInfo" => "<r><RelTime>0:10:00</RelTime><TrackDuration>1:30:00</TrackDuration></r>",
                _ => "<r/>",
            })
        };
        async { answer }
    });
    let device = describe(&http, Url::parse("http://127.0.0.1:9/desc.xml").unwrap()).await.unwrap().unwrap();
    assert_eq!(device.name, "Living room & more");

    let folder = Folder::new();
    std::fs::write(folder.join("a.mkv"), "x").unwrap();
    let _session = CastSession::start(device.clone(), RelaySource::File(folder.join("a.mkv")), "a.mkv", "Tom & <Jerry>", Duration::from_secs(3725)).await.unwrap();
    let calls = calls.hold().clone();
    assert_eq!(calls.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["SetAVTransportURI", "Play", "GetTransportInfo", "GetPositionInfo", "Seek"]);
    assert!(find(&calls[0].1, "CurrentURI").unwrap().starts_with("http://127.0.0.1:"));
    let about = find(&calls[0].1, "CurrentURIMetaData").unwrap();
    assert_eq!(find(&about, "title").unwrap(), "Tom & <Jerry>");
    assert!(about.contains("video/x-matroska"), "{about}");
    assert_eq!(find(&calls[4].1, "Target").unwrap(), "1:02:05");

    let status = device.status().await.unwrap();
    assert!(status.is_playing());
    assert_eq!(status.duration, Duration::from_secs(90 * 60));
    *refuse.hold() = true;
    assert!(device.pause().await.is_err());
}

#[tokio::test]
async fn a_bad_description_is_refused() {
    for text in ["<!DOCTYPE a [<!ENTITY x \"y\">]><root>&x;</root>", "not xml"] {
        let http = Http::fake(move |_| async move { reply(200, text) });
        assert!(describe(&http, Url::parse("http://127.0.0.1:9/d").unwrap()).await.is_err(), "{text}");
    }
}
