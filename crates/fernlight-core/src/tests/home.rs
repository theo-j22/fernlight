use super::*;
use crate::addons::{AddonCatalog, AddonManifest, InstalledAddon};
use crate::models::Episode;
use crate::testing::Folder;
use rand::SeedableRng;
use std::collections::HashSet;
use std::sync::Arc;

fn title(id: &str) -> MediaItem {
    MediaItem { poster: Some("https://a.example/small".into()), ..MediaItem::new(id, "movie", id) }
}

#[test]
fn the_slideshow_mixes_the_rows_and_needs_large_pictures() {
    let mut random = rand::rngs::StdRng::seed_from_u64(1);
    let many: Vec<_> = (0..40).map(|n| title(&format!("m{n}"))).collect();
    let chosen = slides::pick(vec![many.clone(), vec![title("few"), many[0].clone()], vec![]], &mut random);
    assert_eq!(chosen.len(), 12);
    assert_eq!(chosen.iter().map(MediaItem::key).collect::<HashSet<_>>().len(), 12);
    assert!(chosen.iter().any(|i| i.id == "few"));
    assert!(slides::pick(vec![], &mut random).is_empty());

    assert_eq!(slides::complete(&many[0], None), None);
    let found = MediaItem { background: Some("https://a.example/large".into()), description: Some("Text".into()), ..title("other") };
    let slide = slides::complete(&many[0], Some(MediaDetails { item: found, logo: Some("https://a.example/logo".into()), ..MediaDetails::default() })).unwrap();
    assert_eq!((slide.item.id.as_str(), slide.item.background.as_deref(), slide.item.description.as_deref()), ("m0", Some("https://a.example/large"), Some("Text")));
    assert!(slide.logo.is_some());

    let folder = Folder::new();
    let file = RememberedSlides::file(&folder);
    assert!(file.load().slides.is_empty());
    let full = MediaDetails { episodes: vec![Episode::default()], genres: vec!["Drama".into()], ..slide.clone() };
    file.save(&RememberedSlides::of("me", "rows", &[full])).unwrap();
    let stored = file.load();
    assert_eq!((stored.owner.as_str(), stored.rows.as_str(), stored.slides.len()), ("me", "rows", 1));
    assert_eq!((&stored.slides[0].item, &stored.slides[0].genres[..], stored.slides[0].episodes.len()), (&slide.item, &["Drama".to_owned()][..], 0));
}

#[test]
fn home_rows_keep_the_users_order_and_new_ones_come_last() {
    let manifest = AddonManifest { id: "a".into(), name: "A".into(), version: "1".into(), description: String::new(), resources: vec![], catalogs: vec![], configuration_required: false };
    let addon = InstalledAddon { manifest: Some(Arc::new(manifest)), ..InstalledAddon::new("https://a.example/manifest.json") };
    let catalogs: Vec<_> = ["x", "y", "z"].iter().map(|id| CatalogRef {
        addon: addon.clone(), catalog: AddonCatalog { kind: "movie".into(), id: (*id).into(), name: (*id).into(), extra: vec![], show_in_home: None },
    }).collect();
    let row = |key: String, name: &str, hidden| HomeRow { key, name: name.into(), hidden };
    let rows = [row("gone".into(), "", false), row(catalogs[2].key(), "Mine", false), row(catalogs[0].key(), "", true)];
    let arranged = arrange(catalogs, &rows);
    assert_eq!(arranged.iter().map(|(c, _)| c.catalog.id.as_str()).collect::<Vec<_>>(), ["z", "x", "y"]);
    assert_eq!((arranged[1].1.hidden, arranged[0].1.name.as_str()), (true, "Mine"));
}
