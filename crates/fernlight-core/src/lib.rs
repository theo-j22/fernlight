//! The inner workings of Fernlight, without any window. They run and are tested on their own.

pub mod account;
pub mod addons;
pub mod calendar;
pub mod caption;
pub mod collections;
pub mod connections;
pub mod debrid;
pub mod dlna;
pub mod downloads;
pub mod extras;
pub mod home;
pub mod images;
pub mod lists;
pub mod models;
pub mod player;
pub mod plugins;
pub mod progress;
pub mod relay;
pub mod requests;
pub mod servers;
pub mod signin;
pub mod sources;
pub mod storage;
pub mod subsync;
pub mod sync;
pub mod torrents;
pub mod trakt;
pub mod upcoming;
pub mod updates;
pub mod util;
pub mod window;
pub mod youtube;

pub use util::{Error, Result};

#[cfg(test)]
use util::testing;
