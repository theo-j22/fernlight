//! The add-ons and plugins, which supply everything that can be found.

use std::collections::HashSet;

use fernlight_core::Result;
use fernlight_core::addons::InstalledAddon;
use fernlight_core::plugins::{Plugin, PluginCollection};
use fernlight_core::storage::log;
use fernlight_core::util::{Watch, spawn};
use windows_reactor::*;

use crate::dialogs::confirm;
use crate::services::services;
use crate::shell::say;
use crate::ui::*;

pub struct Addons {
    scroller: Scroller,
    address: String,
    installing: Option<Job>,
    notice: Option<Result<String>>,
    plugin_address: String,
    adding: Option<Job>,
    plugin_notice: Option<Result<String>>,
    open: HashSet<String>,
    _job: Job,
    _watches: Vec<Watch>,
}

pub enum AddonsMsg {
    Changed,
    Address(String),
    Install,
    Installed(Result<InstalledAddon>),
    PluginAddress(String),
    Add,
    Added(Result<PluginCollection>),
    Open(String, bool),
}

impl Component for Addons {
    type Input = u64;
    type Message = AddonsMsg;

    fn create(visit: &u64, context: &ComponentContext<Self>) -> Self {
        let watches = [&services().addons.changed, &services().plugins.changed].map(|event| {
            let done = context.completion();
            event.watch(move |()| {
                done.clone().complete(AddonsMsg::Changed);
            })
        });
        let job = work(context, async {
            futures::join!(services().addons.ensure_loaded(), services().plugins.refresh(false));
            AddonsMsg::Changed
        });
        Self {
            scroller: Scroller::new(*visit),
            address: String::new(),
            installing: None,
            notice: None,
            plugin_address: String::new(),
            adding: None,
            plugin_notice: None,
            open: HashSet::new(),
            _job: job,
            _watches: watches.into(),
        }
    }

    fn update(&mut self, message: AddonsMsg, context: &ComponentContext<Self>) {
        match message {
            AddonsMsg::Changed => {}
            AddonsMsg::Address(text) => self.address = text,
            AddonsMsg::Install => {
                if self.installing.is_none() && services().addons.locked().is_none() {
                    let address = self.address.clone();
                    self.installing = Some(work(context, async move { AddonsMsg::Installed(services().addons.install(&address).await) }));
                }
            }
            AddonsMsg::Installed(result) => {
                self.installing = None;
                if result.is_ok() {
                    self.address.clear();
                }
                self.notice = Some(result.map(|addon| format!("{} is installed.", addon.display_name())));
            }
            AddonsMsg::PluginAddress(text) => self.plugin_address = text,
            AddonsMsg::Add => {
                if self.adding.is_none() {
                    let address = self.plugin_address.clone();
                    self.adding = Some(work(context, async move { AddonsMsg::Added(services().plugins.add(&address).await) }));
                }
            }
            AddonsMsg::Added(result) => {
                self.adding = None;
                if result.is_ok() {
                    self.plugin_address.clear();
                }
                self.plugin_notice = Some(result.map(|added| {
                    let count = if added.plugins.len() == 1 { "one plugin".to_owned() } else { format!("{} plugins", added.plugins.len()) };
                    format!("{} is added, with {count}.", added.name)
                }));
            }
            AddonsMsg::Open(address, true) => {
                self.open.insert(address);
            }
            AddonsMsg::Open(address, false) => {
                self.open.remove(&address);
            }
        }
    }

    fn view(&self, _: &u64, context: &mut ViewContext<Self>) -> View {
        let look = context.use_context(&LOOK);
        let addons = &services().addons;
        let locked = addons.locked();
        let field = |name: &str, text: &str, changed: Callback<std::rc::Rc<str>>, enter: Callback<()>| {
            on_enter(TextBox::new().automation_name(name).placeholder_text("https://example.com/manifest.json").text(text).on_text_changed(changed), enter)
        };
        let install = context.callback(|()| AddonsMsg::Install);
        let row = Grid::new().column_spacing(8.0).columns([GridLength::Star(1.0), GridLength::Auto, GridLength::Auto]).children((
            field("Add-on address", &self.address, context.callback(|t: std::rc::Rc<str>| AddonsMsg::Address(t.to_string())), install.clone()),
            accent_button("Install", install).grid_column(1).is_enabled(self.installing.is_none() && locked.is_none()),
            button("Refresh all", || {
                spawn(async {
                    futures::join!(services().addons.reload(), services().plugins.refresh(true));
                });
            })
            .grid_column(2),
        ));
        let mut parts = Parts::new();
        parts
            .add("title", title("Add-ons"))
            .add("about", body("Add-ons supply catalogues, details, sources and subtitles. Install only ones you trust: they learn what you look up."))
            .add("install", row)
            .with(locked.as_ref(), "locked", |reason| note(InfoBarSeverity::Informational, reason).into())
            .with(self.notice.as_ref(), "notice", outcome);
        let list = addons.all().into_iter().map(|addon| keyed(addon.manifest_url.clone(), addon_row(&addon, locked.is_none(), &look)));
        parts.add("list", StackPanel::new().spacing(8.0).keyed_children(list));

        // Plugins
        let state = services().plugins.current();
        let add = context.callback(|()| AddonsMsg::Add);
        let row = Grid::new().column_spacing(8.0).columns([GridLength::Star(1.0), GridLength::Auto]).children((
            field("Address of plugins", &self.plugin_address, context.callback(|t: std::rc::Rc<str>| AddonsMsg::PluginAddress(t.to_string())), add.clone()),
            button("Add", add).grid_column(1).is_enabled(self.adding.is_none()),
        ));
        let mut plugins = Parts::new();
        plugins
            .add("title", section("Plugins"))
            .add(
                "about",
                body(
                    "Plugins look for sources on websites. They are programs by other people: Fernlight keeps them away from your files, keys and home network, \
                     but they learn what you play. Those of your Nuvio profile are used too.",
                ),
            )
            .add("all", ToggleSwitch::new().header("Use plugins").is_on(state.is_on).on_content("On").off_content("Off").on_toggled(|on| services().plugins.set_all_on(on)))
            .add("add", row)
            .with(self.plugin_notice.as_ref(), "notice", outcome)
            .with(services().plugins.problem(), "problem", |text| note(InfoBarSeverity::Warning, &text).into());
        for collection in &state.collections {
            let address = collection.address.clone();
            let toggle = context.callback(move |on| AddonsMsg::Open(address.clone(), on));
            plugins.add(format!("of {}", collection.address), collection_card(collection, self.open.contains(&collection.address), toggle));
        }
        parts.add("plugins", plugins.stack(12.0));
        narrow(&self.scroller, 900.0, parts.stack(16.0))
    }
}

fn outcome(result: &Result<String>) -> View {
    match result {
        Ok(text) => note(InfoBarSeverity::Success, text).into(),
        Err(error) => problem(&error.message).into(),
    }
}

fn addon_row(addon: &InstalledAddon, can_change: bool, look: &Look) -> View {
    let name = addon.display_name();
    let mut words = Parts::new();
    words
        .add("name", strong(&name))
        .with(addon.manifest.as_ref().filter(|m| !m.description.is_empty()), "about", |m| quiet(&m.description).text_wrapping(TextWrapping::Wrap).into())
        .with(addon.error.as_ref().filter(|e| !e.is_empty()), "error", |e| body(e).foreground(ThemeBrush::SystemCritical).into());
    let toggle = {
        let url = addon.manifest_url.clone();
        bare_switch(&name, addon.enabled, move |on| {
            if let Err(error) = services().addons.set_enabled(&url, on) {
                say(error.message);
            }
        })
    };
    let remove = {
        let (url, name) = (addon.manifest_url.clone(), name.clone());
        Button::new()
            .on_click(move || {
                let url = url.clone();
                confirm(&format!("Remove {name}?"), "Its catalogues and sources disappear. Your library and progress stay.", "Remove", move || {
                    if let Err(error) = services().addons.remove(&url) {
                        log(error);
                    }
                });
            })
            .automation_name("Remove add-on")
            .vertical_alignment(VerticalAlignment::Center)
            .content(SymbolIcon::new().symbol(Symbol::Delete))
    };
    card(
        look,
        Grid::new().column_spacing(12.0).columns([GridLength::Star(1.0), GridLength::Auto, GridLength::Auto]).children((
            words.stack(0.0),
            toggle.is_enabled(can_change).grid_column(1),
            remove.is_enabled(can_change).grid_column(2),
        )),
    )
    .into()
}

fn collection_card(collection: &PluginCollection, open: bool, toggle: Callback<bool>) -> View {
    let mut list = Parts::new();
    for plugin in &collection.plugins {
        list.add(plugin.id.clone(), plugin_line(&collection.address, plugin));
    }
    list.when(!collection.from_account, "remove these", || {
        let address = collection.address.clone();
        button("Remove these plugins", move || services().plugins.remove(&address)).margin(Thickness::new(0.0, 8.0, 0.0, 0.0)).into()
    });
    let count = if collection.plugins.len() == 1 { "1 plugin".to_owned() } else { format!("{} plugins", collection.plugins.len()) };
    let about = join([Some(count), collection.from_account.then(|| "from your Nuvio profile".to_owned()), collection.problem.clone()]);
    let name = if collection.name.is_empty() { &collection.address } else { &collection.name };
    let header = StackPanel::new()
        .margin(Thickness::xy(0.0, 12.0))
        .children((strong(name).text_wrapping(TextWrapping::Wrap), quiet(&about).text_wrapping(TextWrapping::Wrap)));
    Expander::new()
        .header(header)
        .automation_name(name)
        .is_expanded(open)
        .on_is_expanded_changed(toggle)
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .horizontal_content_alignment(HorizontalAlignment::Stretch)
        .content(list.stack(4.0))
        .into()
}

fn plugin_line(address: &str, plugin: &Plugin) -> View {
    let about = join([
        plugin.is_retired.then(|| "Switched off by its author".to_owned()),
        Some(plugin.languages.join(", ")),
        Some(plugin.description.clone()),
    ]);
    let (address, id) = (address.to_owned(), plugin.id.clone());
    let toggle = bare_switch(&plugin.name, plugin.is_on && !plugin.is_retired, move |on| services().plugins.set_on(&address, &id, on));
    Grid::new()
        .column_spacing(12.0)
        .columns([GridLength::Star(1.0), GridLength::Auto])
        .children((
            StackPanel::new().vertical_alignment(VerticalAlignment::Center).children((body(&plugin.name), quiet(&about).text_wrapping(TextWrapping::Wrap))),
            toggle.is_enabled(!plugin.is_retired).grid_column(1),
        ))
        .into()
}
