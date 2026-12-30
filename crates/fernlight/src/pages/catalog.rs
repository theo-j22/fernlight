//! One whole catalogue, a folder of several, or what someone has been in.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use fernlight_core::addons::CatalogResult;
use fernlight_core::collections::FolderSource;
use fernlight_core::extras::{Biography, Person};
use fernlight_core::models::MediaItem;
use fernlight_core::util::Locked;
use fernlight_core::{Error, Result};
use futures::future::BoxFuture;
use windows_reactor::*;

use crate::cards::title_grid;
use crate::native::short_date;
use crate::paged::{Answer, Loader, Paged};
use crate::picture::{Picture, PictureInput};
use crate::services::services;
use crate::shell::Listing;
use crate::ui::*;

type Pages = Arc<dyn Fn(usize) -> BoxFuture<'static, Result<CatalogResult>> + Send + Sync>;

#[derive(Clone, Default)]
struct Data {
    titles: Paged<MediaItem>,
    /// Nothing before the add-ons are read.
    parts: Option<Vec<String>>,
    chosen: usize,
    about: Option<std::result::Result<Biography, String>>,
    whole_text: bool,
}

pub struct CatalogPage {
    scroller: Scroller,
    data: Rc<RefCell<Data>>,
    pages: Vec<Pages>,
    _jobs: Vec<Job>,
}

pub enum CatalogMsg {
    Ready,
    About(Result<Biography>),
    WholeText,
    Choose(usize),
    Found(Answer<MediaItem>),
    Near,
    Again,
}

impl Component for CatalogPage {
    type Input = (u64, Listing);
    type Message = CatalogMsg;

    fn create((visit, listing): &Self::Input, context: &ComponentContext<Self>) -> Self {
        let scroller = Scroller::watching(*visit, {
            let sender = context.sender();
            move |now| {
                if nears_end(&now) {
                    sender.send(CatalogMsg::Near);
                }
            }
        });
        let data: Rc<RefCell<Data>> = kept(*visit, "data").unwrap_or_default();
        keep(*visit, "data", data.clone());
        let mut jobs = vec![work(context, async {
            services().addons.ensure_loaded().await;
            CatalogMsg::Ready
        })];
        if let Listing::Person(Person { id: Some(id), .. }) = listing
            && data.borrow().about.is_none()
        {
            let id = id.clone();
            jobs.push(work(context, async move { CatalogMsg::About(services().tmdb.person(&id).await) }));
        }
        Self { scroller, data, pages: Vec::new(), _jobs: jobs }
    }

    fn update(&mut self, message: CatalogMsg, context: &ComponentContext<Self>) {
        let mut data = self.data.borrow_mut();
        match message {
            CatalogMsg::Ready => {
                let (names, pages) = describe(&context.input().1).into_iter().unzip();
                self.pages = pages;
                if data.parts.is_none() {
                    data.parts = Some(names);
                    if let Some(first) = self.pages.first() {
                        data.titles.open(Some(loader(first.clone())));
                    }
                }
                data.titles.near(&self.scroller.metrics(), context, CatalogMsg::Found);
                if data.titles.items.is_empty() {
                    data.titles.load(context, CatalogMsg::Found);
                }
            }
            CatalogMsg::About(found) => data.about = Some(found.map_err(|e| e.message)),
            CatalogMsg::WholeText => data.whole_text = true,
            CatalogMsg::Choose(at) => {
                if at != data.chosen && let Some(pages) = self.pages.get(at) {
                    data.chosen = at;
                    data.titles.open(Some(loader(pages.clone())));
                    data.titles.load(context, CatalogMsg::Found);
                }
            }
            CatalogMsg::Found(answer) => {
                data.titles.take(answer);
                data.titles.near(&self.scroller.metrics(), context, CatalogMsg::Found);
            }
            CatalogMsg::Near => data.titles.near(&self.scroller.metrics(), context, CatalogMsg::Found),
            CatalogMsg::Again => data.titles.load(context, CatalogMsg::Found),
        }
    }

    fn view(&self, (_, listing): &Self::Input, context: &mut ViewContext<Self>) -> View {
        let look = context.use_context(&LOOK);
        let data = self.data.borrow();
        let heading = match listing {
            Listing::Catalog(catalog) => catalog.title(),
            Listing::Folder(folder) => folder.title.clone(),
            Listing::Person(person) => person.name.clone(),
        };
        let mut parts = Parts::new();
        parts.add("title", title(&heading));
        if let Listing::Person(person) = listing {
            parts.add("about", about(person, &data, context));
        }
        if let Some(names) = &data.parts {
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            parts
                .when(names.len() > 1, "parts", || tabs(&names, data.chosen, context.callback(CatalogMsg::Choose)))
                .when(names.is_empty(), "nothing", || body("This folder is empty. You can fill it in Nuvio.").into());
        }
        parts
            .when(data.parts.is_none(), "reading", || skeleton(Shapes::Grid))
            .when(!data.titles.items.is_empty(), "grid", || title_grid(&data.titles.items, false, &look));
        data.titles.add_state(&mut parts, "Nothing here right now.", context.callback(|()| CatalogMsg::Again));
        page(&self.scroller, parts.stack(16.0))
    }
}

fn about(person: &Person, data: &Data, context: &ViewContext<CatalogPage>) -> View {
    /// Longer texts are cut to some lines at first.
    const LONG: usize = 900;
    let found = data.about.as_ref().and_then(|a| a.as_ref().ok());
    let portrait = PictureInput { url: found.and_then(|f| f.picture.clone()).or_else(|| person.picture.clone()), width: 160, keep: true, ..Default::default() };
    let mut words = Parts::new();
    match &data.about {
        None => {}
        Some(Err(problem)) => {
            words.add("problem", body(problem));
        }
        Some(Ok(found)) => {
            let life = join([
                found.born.map(|d| format!("Born {}", short_date(d))),
                found.birthplace.clone(),
                found.died.map(|d| format!("Died {}", short_date(d))),
            ]);
            let text = found.text.as_deref().map(str::trim).filter(|t| !t.is_empty()).unwrap_or("TMDB has no text about this person.");
            let long = text.chars().count() > LONG && !data.whole_text;
            words
                .when(!life.is_empty(), "life", || quiet(&life).text_wrapping(TextWrapping::Wrap).into())
                .add("text", {
                    let text = body(text).is_text_selection_enabled(true).text_trimming(TextTrimming::CharacterEllipsis);
                    if long { text.max_lines(9) } else { text }
                })
                .when(long, "more", || {
                    hand(HyperlinkButton::new().on_click(context.callback(|()| CatalogMsg::WholeText)).content("Read all")).horizontal_alignment(HorizontalAlignment::Left).into()
                });
        }
    }
    Grid::new()
        .column_spacing(24.0)
        .columns([GridLength::Auto, GridLength::Star(1.0)])
        .children((
            Border::new()
                .width(160.0)
                .height(240.0)
                .corner_radius(8.0)
                .vertical_alignment(VerticalAlignment::Top)
                .background(ThemeBrush::CardBackground)
                .content(View::component::<Picture>(portrait)),
            words.stack(8.0).max_width(760.0).horizontal_alignment(HorizontalAlignment::Left).grid_column(1),
        ))
        .into()
}

/// The parts of a list, each with its name.
fn describe(listing: &Listing) -> Vec<(String, Pages)> {
    match listing {
        Listing::Catalog(catalog) => {
            let catalog = catalog.clone();
            let pages: Pages = Arc::new(move |skip| {
                let catalog = catalog.clone();
                Box::pin(async move { services().addons.client.catalog(&catalog, skip, None, None).await })
            });
            vec![(String::new(), pages)]
        }
        Listing::Folder(folder) => folder.sources.iter().map(source_pages).collect(),
        // The films and series that someone has been in, as TMDB lists them.
        Listing::Person(person) => [("Films", false), ("Series", true)]
            .map(|(name, is_series)| {
                source_pages(&FolderSource {
                    provider: "tmdb".into(),
                    title: Some(name.into()),
                    tmdb_kind: Some("PERSON".into()),
                    tmdb_id: person.id.clone(),
                    is_series,
                    ..Default::default()
                })
            })
            .into(),
    }
}

fn source_pages(source: &FolderSource) -> (String, Pages) {
    let refuse = |text: &'static str| -> Pages { Arc::new(move |_| Box::pin(async move { Err(Error::new(text)) })) };
    let named = |other: &str| source.title.clone().unwrap_or_else(|| other.to_owned());
    let own = source.clone();
    match source.provider.as_str() {
        "tmdb" => (
            named("TMDB"),
            Arc::new(move |page| {
                let source = own.clone();
                Box::pin(async move { services().tmdb.folder(&source, page).await })
            }),
        ),
        "trakt" => (
            named("Trakt"),
            Arc::new(move |page| {
                let source = own.clone();
                Box::pin(async move { services().trakt.list(&source, page).await })
            }),
        ),
        "addon" => match services().addons.catalog_for(source) {
            Some(catalog) => {
                let name = join([Some(named(&catalog.title())), source.genre.clone()]);
                let pages: Pages = Arc::new(move |skip| {
                    let (catalog, genre) = (catalog.clone(), own.genre.clone());
                    Box::pin(async move { services().addons.client.catalog(&catalog, skip, None, genre.as_deref()).await })
                });
                (name, pages)
            }
            None => (named(source.catalog_id.as_deref().unwrap_or("Add-on")), refuse("The add-on for this list is not installed or is turned off.")),
        },
        other => (named(other), refuse("Fernlight does not know this kind of list.")),
    }
}

fn loader(pages: Pages) -> Loader<MediaItem> {
    let state = Arc::new(Mutex::new((Some(0), HashSet::new())));
    Arc::new(move || {
        let (pages, state) = (pages.clone(), state.clone());
        Box::pin(async move {
            let Some(skip) = state.hold().0 else { return Ok(None) };
            let page = pages(skip).await?;
            let mut state = state.hold();
            let fresh: Vec<MediaItem> = page.items.into_iter().filter(|i| state.1.insert(i.key())).collect();
            // An add-on that ignores paging repeats itself. Stop instead of asking forever.
            state.0 = page.next.filter(|_| !fresh.is_empty());
            Ok(if fresh.is_empty() { None } else { Some(fresh) })
        })
    })
}
