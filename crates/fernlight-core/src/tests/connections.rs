use super::*;
use crate::storage::Memory;
use crate::testing::Web;
use serde_json::json;

#[test]
fn reads_what_the_account_holds() {
    let keys = read_keys(&json!([
        {"provider":"debrid:torbox","credential_json":{"api_key":" k1 "}},{"provider":"animeskip","credential_json":{"client_id":"c"}},
        {"provider":"tmdb","credential_json":{"api_key":""}},{"provider":"odd","credential_json":null}]));
    assert_eq!(keys, BTreeMap::from([("animeskip".into(), "c".into()), ("debrid:torbox".into(), "k1".into())]));

    let servers = read_servers(&json!([{"servers_json":[
        {"id":"a","provider_id":"jellyfin","name":"Home","address":"http://10.0.0.2:8096/","remote_user_id":"u","token":"t",
         "libraries":[{"id":"1","name":"Films","kind":"movie","selected":true},{"id":"2","name":"Shows","kind":"series","selected":false}]},
        {"id":"b","provider_id":"plex","address":"https://b.example","token":"t","enabled":false},
        {"id":"c","provider_id":"plex","address":"file:///c:/","token":"t"}]}]));
    assert_eq!(servers.len(), 1);
    assert_eq!((servers[0].address.as_str(), &servers[0].libraries[..]), ("http://10.0.0.2:8096", &[ServerLibrary::new("1", "Films", "movie")][..]));
    assert!(!format!("{:?}", servers[0]).to_lowercase().contains("token"));
    assert!(read_servers(&Value::Null).is_empty());
}

#[test]
fn keeps_own_services_apart_from_the_account() {
    let own: SharedVault<BTreeMap<String, Connections>> = Arc::new(Memory::default());
    let create = || ConnectionService::new(Arc::new(AccountClient::new(Web::default().http(), Arc::new(Memory::default()))), Arc::new(Memory::default()), own.clone());
    let service = create();
    let changes = Arc::new(Mutex::new(0));
    let count = changes.clone();
    service.changed.listen(move |()| *count.hold() += 1);
    service.set_key("tmdb", Some("secret")).unwrap();
    let server = |id: &str, name: &str| MediaServer { id: id.into(), kind: id.into(), name: name.into(), ..MediaServer::default() };
    service.add_servers(vec![server("1", "Home"), server("2", "Home")]).unwrap();
    service.add_servers(vec![server("1", "New")]).unwrap();
    assert_eq!(*changes.hold(), 3);

    let service = create();
    assert_eq!(service.current().key("tmdb"), Some("secret"));
    assert_eq!(service.current().servers.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["Home", "New"]);
    assert!(service.from_account().keys.is_empty());
    service.set_key("tmdb", None).unwrap();
    service.remove_server("1").unwrap();
    assert_eq!(create().current().key("tmdb"), None);
    assert_eq!(create().current().servers, [server("2", "Home")]);
}
