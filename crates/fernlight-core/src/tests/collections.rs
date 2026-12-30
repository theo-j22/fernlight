use super::*;
use serde_json::json;

#[test]
fn reads_collections_and_keeps_them_when_stored() {
    let collections = MediaCollection::read(&json!([{"collections_json":[
        {"id":"a","title":"Mine","pinToTop":true,"folders":[
            {"id":"f","title":"Action","tileShape":"LANDSCAPE","coverEmoji":"*","sources":[
                {"provider":"addon","addonId":"x","type":"movie","catalogId":"top","genre":"None"},
                {"provider":"tmdb","tmdbSourceType":"NETWORK","tmdbId":213,"mediaType":"MOVIE","filters":{"year":2020,"withWatchProviders":"8"}}]},
            {"id":"old","title":"Old","catalogSources":[{"addonId":"x","type":"series","catalogId":"top","genre":"Drama"}]}]},
        {"id":"empty","title":"Nothing","folders":[]}, 5]}]));
    let stored: Vec<MediaCollection> = serde_json::from_str(&serde_json::to_string(&collections).unwrap()).unwrap();
    assert_eq!(stored, collections);
    let [one] = &stored[..] else { panic!("{stored:?}") };
    assert!(one.pin_to_top);
    assert_eq!((one.folders[0].shape, one.folders[0].sources[0].genre.as_deref()), (ArtworkShape::Landscape, None));
    let network = &one.folders[0].sources[1];
    assert!(network.is_series);
    assert_eq!(network.tmdb_id.as_deref(), Some("213"));
    assert_eq!((network.filters["first_air_date_year"].as_str(), network.filters["watch_region"].len()), ("2020", 2));
    assert_eq!(one.folders[1].sources[0].genre.as_deref(), Some("Drama"));
    assert!(MediaCollection::read(&Value::Null).is_empty());
    assert!(MediaCollection::read(&json!([{"collections_json":null}])).is_empty());
}
