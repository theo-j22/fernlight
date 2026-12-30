//! What the user has saved, in lists.

use std::cell::RefCell;

use fernlight_core::addons::type_label;
use fernlight_core::lists::{LibraryOrder, LibraryView, WatchStatus};
use fernlight_core::models::MediaItem;
use fernlight_core::util::Watch;
use windows_reactor::*;

use crate::actions;
use crate::cards::title_grid;
use crate::services::services;
use crate::ui::*;

#[derive(Clone, Default)]
struct Filter {
    view: LibraryView,
    hide_watched: bool,
}

thread_local! {
    static LAST: RefCell<Filter> = RefCell::default();
}

pub struct Library {
    scroller: Scroller,
    filter: Filter,
    types: Vec<String>,
    is_new: bool,
    items: Vec<MediaItem>,
    _watches: Vec<Watch>,
}

pub enum LibraryMsg {
    Changed,
    List(usize),
    Words(String),
    Kind(Option<usize>),
    Order(Option<usize>),
    HideWatched(bool),
}

impl Component for Library {
    type Input = u64;
    type Message = LibraryMsg;

    fn create(visit: &u64, context: &ComponentContext<Self>) -> Self {
        // Coming back from a title finds the page as it was left.
        let mut filter = LAST.with_borrow(Clone::clone);
        filter.view.text = kept(*visit, "words").unwrap_or_default();
        let mut types: Vec<String> = services().library.entries().into_iter().map(|e| e.item.kind).collect();
        types.sort();
        types.dedup();
        filter.view.kind = filter.view.kind.filter(|k| types.contains(k));
        let watches = [&services().library.changed, &services().marked].map(|event| {
            let done = context.completion();
            event.watch(move |()| {
                done.clone().complete(LibraryMsg::Changed);
            })
        });
        let mut page = Self { scroller: Scroller::new(*visit), filter, types, is_new: false, items: Vec::new(), _watches: watches.into() };
        page.show();
        page
    }

    fn update(&mut self, message: LibraryMsg, context: &ComponentContext<Self>) {
        let view = &mut self.filter.view;
        match message {
            LibraryMsg::Changed => {}
            LibraryMsg::List(at) => view.status = at.checked_sub(1).map(|at| WatchStatus::ALL[at]),
            LibraryMsg::Words(text) => {
                view.text.clone_from(&text);
                keep(*context.input(), "words", text);
            }
            LibraryMsg::Kind(at) => view.kind = at.and_then(|at| at.checked_sub(1)).map(|at| self.types[at].clone()),
            LibraryMsg::Order(at) => view.order = LibraryOrder::ALL[at.unwrap_or(0)].0,
            LibraryMsg::HideWatched(on) => self.filter.hide_watched = on,
        }
        self.show();
    }

    fn view(&self, _: &u64, context: &mut ViewContext<Self>) -> View {
        let look = context.use_context(&LOOK);
        let Filter { view, hide_watched } = &self.filter;
        let names: Vec<&str> = std::iter::once("All").chain(WatchStatus::ALL.map(WatchStatus::name)).collect();
        let list = view.status.and_then(|s| WatchStatus::ALL.iter().position(|o| *o == s)).map_or(0, |at| at + 1);
        let words = TextBox::new()
            .width(240.0)
            .header("Search your library")
            .placeholder_text("Part of a name")
            .text(&view.text)
            .on_text_changed(context.callback(|t: std::rc::Rc<str>| LibraryMsg::Words(t.to_string())));
        let kinds: Vec<String> = std::iter::once("Everything".to_owned()).chain(self.types.iter().map(|k| type_label(k))).collect();
        let kind = ComboBox::new()
            .min_width(140.0)
            .header("Show")
            .items_source(kinds)
            .selected_index(Some(view.kind.as_ref().and_then(|k| self.types.iter().position(|o| o == k)).map_or(0, |at| at + 1)))
            .on_selection_changed(context.callback(LibraryMsg::Kind));
        let order = ComboBox::new()
            .min_width(160.0)
            .header("Sort by")
            .items_source(LibraryOrder::ALL.map(|(_, name)| name))
            .selected_index(LibraryOrder::ALL.iter().position(|(o, _)| *o == view.order))
            .on_selection_changed(context.callback(LibraryMsg::Order));
        let hide = CheckBox::new()
            .vertical_alignment(VerticalAlignment::Bottom)
            .is_checked(Some(*hide_watched))
            .on_is_checked_changed(context.callback(|on: Option<bool>| LibraryMsg::HideWatched(on == Some(true))))
            .content("Hide watched");
        let filters = vec![(240.0, keyed("words", words)), (140.0, keyed("kind", kind)), (160.0, keyed("order", order)), (150.0, keyed("hide", hide))];

        let mut parts = Parts::new();
        parts
            .add("title", title("Library"))
            .add("lists", tabs(&names, list, context.callback(LibraryMsg::List)))
            .add("filters", wrap(filters, look.inner(), 12.0))
            .when(self.items.is_empty(), "empty", || {
                body(if self.is_new {
                    "Nothing saved yet. Right-click a poster, or open a title, and choose Add to library."
                } else {
                    "Nothing in your library fits this."
                })
                .into()
            })
            .when(!self.items.is_empty(), "grid", || title_grid(&self.items, true, &look));
        page(&self.scroller, parts.stack(16.0))
    }
}

impl Library {
    fn show(&mut self) {
        LAST.set(self.filter.clone());
        let all = services().library.entries();
        self.is_new = all.is_empty();
        let hide = self.filter.hide_watched;
        self.items = self.filter.view.of(all).into_iter().map(|e| e.item).filter(|i| !hide || !actions::is_watched(i)).collect();
    }
}
