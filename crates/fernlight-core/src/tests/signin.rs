use super::*;
use crate::testing::Web;

#[tokio::test]
async fn checks_a_key_before_it_is_kept() {
    let web = Web::default();
    let check = async |id: &str, key: &str| KeyService::ALL.iter().find(|s| s.id == id).unwrap().check(&web.http(), key).await;
    web.set("GET /v1/api/user/me", "{}");
    check("debrid:torbox", "secret").await.unwrap();
    web.set("GET /api/account/info", r#"{"status":"error","message":"Not logged in."}"#);
    assert!(check("debrid:premiumize", "secret").await.unwrap_err().message.contains("did not accept"));
    web.set_status("GET /3/configuration", 401, "");
    assert!(check("tmdb", "secret").await.unwrap_err().message.contains("did not accept"));
    let asked = web.asked().len();
    for bad in ["", "two words", "eyJabc"] {
        assert!(check("tmdb", bad).await.is_err());
    }
    assert_eq!(web.asked().len(), asked);
}

fn kinds(server: &MediaServer) -> Vec<&str> {
    server.libraries.iter().map(|l| l.kind.as_str()).collect()
}

#[tokio::test]
async fn signs_in_to_a_media_server() {
    for (emby, root, views) in [(false, "", "GET /UserViews"), (true, "/emby", "GET /emby/Users/u1/Views")] {
        let (web, sign) = (Web::default(), format!("POST {root}/Users/AuthenticateByName"));
        web.set(&format!("GET {root}/System/Info/Public"), r#"{"Id":"s1","ServerName":"Den"}"#);
        web.set(&sign, r#"{"AccessToken":"secret","User":{"Id":"u1"}}"#);
        web.set(views, r#"{"Items":[{"Id":"1","Name":"Films","CollectionType":"movies"},{"Id":"2","Name":"Shows","CollectionType":"tvshows"},{"Id":"3","Name":"Songs","CollectionType":"music"},{"Id":"4","Name":"All","Type":"CollectionFolder"}]}"#);
        let server = sign_in(&web.http(), emby, &format!(" 192.168.1.2:8096{root}/ "), "me", "pw").await.unwrap();
        assert_eq!((server.name.as_str(), server.address.as_str(), server.user_id.as_str(), server.token.as_str()), ("Den", "http://192.168.1.2:8096", "u1", "secret"));
        assert_eq!(kinds(&server), ["movie", "series", "mixed"]);

        web.set_status(&sign, 401, "");
        assert!(sign_in(&web.http(), emby, "http://192.168.1.2:8096", "me", "pw").await.unwrap_err().message.contains("password"));
        let asked = web.asked().len();
        assert!(sign_in(&web.http(), emby, "http://media.example", "me", "pw").await.is_err());
        assert_eq!(web.asked().len(), asked);
    }
}

#[tokio::test]
async fn signs_in_to_plex_in_the_browser() {
    let web = Web::default();
    web.set("POST /api/v2/pins", r#"{"id":5,"code":"abc","expiresIn":900}"#);
    web.set("GET /api/v2/pins/5", r#"{"authToken":"account"}"#);
    web.set("GET /api/v2/user", r#"{"id":9}"#);
    web.set("GET /api/v2/resources", r#"
        [{"name":"Phone","provides":"player"},
         {"name":"Attic","provides":"server","owned":true,"clientIdentifier":"m1","accessToken":"secret","connections":[
            {"address":"10.0.0.3","port":32400,"uri":"https://home.plex.direct:32400","local":true,"relay":false},
            {"address":"1.2.3.4","port":1,"uri":"http://1.2.3.4:1","local":false,"relay":false},
            {"address":"1.2.3.4","port":2,"uri":"https://out.plex.direct:2","local":false,"relay":false}]},
         {"name":"Other","provides":"server","owned":true,"clientIdentifier":"m2","connections":[{"address":"10.0.0.4","port":32400,"local":true}]}]"#);
    web.set("GET /identity", r#"{"MediaContainer":{"machineIdentifier":"m1"}}"#);
    web.set("GET /library/sections", r#"{"MediaContainer":{"Directory":[{"key":"1","title":"Films","type":"movie"},{"key":"2","title":"Shows","type":"show"},{"key":"3","type":"artist"}]}}"#);
    let code = start_plex(&web.http()).await.unwrap();
    assert!(code.url.contains("code=abc"));
    let servers = finish_plex(&web.http(), &code).await.unwrap();
    assert_eq!(servers.len(), 1);
    assert_eq!((servers[0].id.as_str(), servers[0].address.as_str(), servers[0].token.as_str()), ("plex-m1", "https://out.plex.direct:2", "secret"));
    assert_eq!(kinds(&servers[0]), ["movie", "series"]);
}
