//! What the main window shows next to its menu.

mod account;
mod addons;
mod calendar;
mod catalog;
mod details;
mod downloads;
mod home;
mod library;
mod search;
mod settings;
pub mod youtube;

use windows_reactor::View;

use crate::shell::{Route, Visit};

pub fn view(visit: &Visit) -> View {
    let id = visit.id;
    match &visit.route {
        Route::Home => View::component::<home::Home>(()),
        Route::Library => View::component::<library::Library>(id),
        Route::Calendar => View::component::<calendar::Calendar>(id),
        Route::YouTube => View::component::<youtube::YouTubePage>(()),
        Route::YouTubeList(list) => View::component::<youtube::YouTubeList>((id, (**list).clone())),
        Route::Downloads => View::component::<downloads::Downloads>(id),
        Route::Addons => View::component::<addons::Addons>(id),
        Route::Account => View::component::<account::Account>(id),
        Route::Settings => View::component::<settings::SettingsPage>(id),
        Route::Search(query) => View::component::<search::Search>((id, query.clone())),
        Route::Details(item) => View::component::<details::Details>((id, (**item).clone())),
        Route::Catalog(listing) => View::component::<catalog::CatalogPage>((id, (**listing).clone())),
    }
}
