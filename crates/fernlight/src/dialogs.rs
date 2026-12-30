//! Questions in front of the main window.

use std::cell::RefCell;
use std::sync::Arc;
use std::time::Duration;

use fernlight_core::Result;
use fernlight_core::account::Profile;
use fernlight_core::downloads;
use fernlight_core::models::{SourceKind, StreamSource};
use fernlight_core::signin::{self, KeyService};
use fernlight_core::sources::{SourceOrder, SourcePicker, SourceTag, TagGroup};
use fernlight_core::sources::SourceMode;
use fernlight_core::util::{host, web};
use windows_reactor::*;

use crate::native;
use crate::picture::picture;
use crate::services::{services, settings};
use crate::shell::{Msg, SourcesRequest, choose_file, play_address, tell};
use crate::ui::*;

pub const TORRENT_NOTICE: &str = "A torrent comes from other people's computers. While it plays, Fernlight also uploads parts of the video to them, \
and everyone sharing it can see your IP address. In many countries sharing copyrighted videos without permission is illegal. \
The video is stored on this PC while it plays and deleted afterwards, unless you save it offline.";

type Run = Arc<dyn Fn() + Send + Sync>;

#[derive(Clone)]
pub enum Dialog {
    OpenMedia,
    KeepSaving,
    Sources(Box<SourcesRequest>),
    Torrents(Box<(SourcesRequest, StreamSource, bool)>),
    Message(String, String),
    /// A question, the text of the button that says yes, and what that does.
    Confirm { title: String, text: String, yes: String, run: Run },
    /// The profile is locked. What was typed goes on to whoever asked.
    Pin(Profile, Arc<dyn Fn(Option<String>) + Send + Sync>),
    Connect(Service),
}

/// Asks before something that cannot be undone, or that others can see.
pub fn confirm(title: &str, text: &str, yes: &str, run: impl Fn() + Send + Sync + 'static) {
    tell(Msg::Ask(Dialog::Confirm { title: title.into(), text: text.into(), yes: yes.into(), run: Arc::new(run) }));
}

fn close() {
    tell(Msg::DialogClosed(ContentDialogResult::None));
}

/// A dialog that is open until the answer reaches the main window.
fn dialog(title: &str, content: impl Into<View>) -> ContentDialog {
    ContentDialog::new().title(title).is_open(true).on_closed(|result| tell(Msg::DialogClosed(result))).content(content)
}

fn host_of(dialog: ContentDialog) -> View {
    Border::new().content_dialog(dialog)
}

impl Dialog {
    pub fn view(&self, _: &Look) -> View {
        match self {
            Self::OpenMedia => View::component::<OpenMedia>(()),
            Self::KeepSaving => host_of(
                dialog(
                    "Keep saving videos?",
                    body(
                        "Some downloads are not finished. Fernlight can go on in the background, with an icon next to the clock. \
                         If you quit, they go on the next time you open it.",
                    ),
                )
                .primary_button_text("Keep saving")
                .secondary_button_text("Quit")
                .close_button_text("Cancel")
                .default_button(ContentDialogButton::Primary),
            ),
            Self::Sources(request) => View::component::<Sources>((**request).clone()),
            Self::Torrents(_) => host_of(
                dialog("Use torrent sources?", body(TORRENT_NOTICE))
                    .primary_button_text("Allow torrents")
                    .close_button_text("Cancel")
                    .default_button(ContentDialogButton::Close),
            ),
            Self::Message(title, text) => host_of(dialog(title, body(text)).close_button_text("OK")),
            Self::Confirm { title, text, yes, run } => {
                let run = run.clone();
                host_of(
                    dialog(title, body(text))
                        .primary_button_text(yes)
                        .close_button_text("Cancel")
                        .default_button(ContentDialogButton::Close)
                        .on_closed(move |result| {
                            if result == ContentDialogResult::Primary {
                                run();
                            }
                            tell(Msg::DialogClosed(ContentDialogResult::None));
                        }),
                )
            }
            Self::Pin(profile, _) => View::component::<Pin>(profile.name.clone()),
            Self::Connect(service) => View::component::<Connect>(service.clone()),
        }
    }
}

// Open media

struct OpenMedia {
    address: String,
}

impl Component for OpenMedia {
    type Input = ();
    type Message = String;

    fn create((): &(), _: &ComponentContext<Self>) -> Self {
        Self { address: String::new() }
    }

    fn update(&mut self, address: String, _: &ComponentContext<Self>) {
        self.address = address;
    }

    fn view(&self, (): &(), context: &mut ViewContext<Self>) -> View {
        let address = web(self.address.trim());
        let field = TextBox::new()
            .header("Video address")
            .placeholder_text("https://")
            .width(420.0)
            .text(&self.address)
            .on_text_changed(context.callback(|text: std::rc::Rc<str>| text.to_string()));
        host_of(
            dialog("Open media", field)
                .primary_button_text("Play address")
                .secondary_button_text("Choose a file")
                .close_button_text("Cancel")
                .default_button(ContentDialogButton::Primary)
                .is_primary_button_enabled(address.is_some())
                .on_closed(move |result| {
                    tell(Msg::DialogClosed(ContentDialogResult::None));
                    match (result, &address) {
                        (ContentDialogResult::Primary, Some(address)) => play_address(address),
                        (ContentDialogResult::Secondary, _) => choose_file(crate::shell::window()),
                        _ => {}
                    }
                }),
        )
    }
}

// A PIN

struct Pin {
    pin: String,
}

impl Component for Pin {
    type Input = String;
    type Message = String;

    fn create(_: &String, _: &ComponentContext<Self>) -> Self {
        Self { pin: String::new() }
    }

    fn update(&mut self, pin: String, _: &ComponentContext<Self>) {
        self.pin = pin;
    }

    fn view(&self, name: &String, context: &mut ViewContext<Self>) -> View {
        let field = PasswordBox::new().header(format!("PIN for {name}")).password(&self.pin).on_password_changed(context.callback(|t: std::rc::Rc<str>| t.to_string()));
        let pin = self.pin.clone();
        host_of(
            dialog("This profile is locked", field)
                .primary_button_text("Unlock")
                .close_button_text("Cancel")
                .default_button(ContentDialogButton::Primary)
                .on_closed(move |result| tell(Msg::PinEntered((result == ContentDialogResult::Primary).then(|| pin.clone())))),
        )
    }
}

// Connecting a service

#[derive(Clone, PartialEq)]
pub enum Service {
    /// The id of a service that wants a key.
    Key(&'static str),
    /// A kind of media server.
    Server(&'static str),
    Trakt,
}

pub fn product_name(kind: &str) -> &str {
    match kind {
        "jellyfin" => "Jellyfin",
        "emby" => "Emby",
        "plex" => "Plex",
        other => other,
    }
}

/// Asks for what one service needs, and closes once the service has accepted it.
struct Connect {
    fields: [String; 3],
    hint: Option<String>,
    problem: Option<String>,
    busy: Option<Job>,
}

enum ConnectMsg {
    Field(usize, String),
    Start,
    Hint(String),
    Done(Result<()>),
}

impl Component for Connect {
    type Input = Service;
    type Message = ConnectMsg;

    fn create(_: &Service, _: &ComponentContext<Self>) -> Self {
        Self { fields: Default::default(), hint: None, problem: None, busy: None }
    }

    fn update(&mut self, message: ConnectMsg, context: &ComponentContext<Self>) {
        match message {
            ConnectMsg::Field(at, text) => self.fields[at] = text,
            ConnectMsg::Hint(text) => self.hint = Some(text),
            ConnectMsg::Start => {
                self.problem = None;
                let (service, fields, done) = (context.input().clone(), self.fields.clone(), context.completion());
                self.busy = Some(work(context, async move {
                    ConnectMsg::Done(connect(service, fields, move |hint| {
                        done.clone().complete(ConnectMsg::Hint(hint));
                    })
                    .await)
                }));
            }
            ConnectMsg::Done(result) => {
                self.busy = None;
                match result {
                    Ok(()) => close(),
                    Err(error) => self.problem = Some(error.message),
                }
            }
        }
    }

    fn view(&self, service: &Service, context: &mut ViewContext<Self>) -> View {
        let text_box = |at: usize, header: &str, hint: &str| -> View {
            TextBox::new()
                .header(header)
                .placeholder_text(hint)
                .text(&self.fields[at])
                .on_text_changed(context.callback(move |t: std::rc::Rc<str>| ConnectMsg::Field(at, t.to_string())))
                .into()
        };
        let secret = |at: usize, header: &str| -> View {
            PasswordBox::new()
                .header(header)
                .password(&self.fields[at])
                .on_password_changed(context.callback(move |t: std::rc::Rc<str>| ConnectMsg::Field(at, t.to_string())))
                .into()
        };
        let mut parts = Parts::new();
        let name = match service {
            Service::Key(id) => {
                let service = key_service(id);
                parts
                    .add("about", body(&format!("Used for {}. {} is asked once whether the key is right.", service.usage, service.name)))
                    .add("key", secret(0, "API key"))
                    .add("link", link(&format!("Find your key at {}", host(service.page)), service.page));
                service.name
            }
            Service::Server("plex") => {
                let hint = self.hint.as_deref().unwrap_or("Your browser opens Plex's own page, where you sign in and allow Fernlight. Then come back here.");
                parts.add("about", body(hint));
                "Plex"
            }
            Service::Server(kind) => {
                parts
                    .add("about", body("Your password is only used to sign in and is not kept. All libraries with films or series are used."))
                    .add("address", text_box(0, "Server address", "http://192.168.1.20:8096"))
                    .add("user", text_box(1, "User name", ""))
                    .add("password", secret(2, "Password"));
                product_name(kind)
            }
            Service::Trakt => {
                let hint = self.hint.as_deref().unwrap_or(
                    "Trakt wants you to register an app of your own. Create one on Trakt's page, with urn:ietf:wg:oauth:2.0:oob as the redirect address, \
                     and copy its client ID and secret to here. Your browser then opens Trakt, where you allow it.",
                );
                parts
                    .add("about", body(hint))
                    .add("link", link("Create an app at trakt.tv", "https://trakt.tv/oauth/applications/new"))
                    .add("id", text_box(0, "Client ID", ""))
                    .add("secret", secret(1, "Client secret"));
                "Trakt"
            }
        };
        let buttons = StackPanel::new().orientation(Orientation::Horizontal).spacing(8.0).horizontal_alignment(HorizontalAlignment::Right).children((
            accent_button("Connect", context.callback(|()| ConnectMsg::Start)).min_width(110.0).is_enabled(self.busy.is_none()),
            button("Cancel", close).min_width(110.0),
        ));
        parts
            .when(self.busy.is_some(), "busy", || ProgressBar::new().is_indeterminate(true).into())
            .with(self.problem.as_ref(), "problem", |text| problem(text).into())
            .add("buttons", buttons);
        // The dialog stays open while it asks, so that Cancel keeps working. Buttons of its own would close it.
        host_of(dialog(&format!("Connect {name}"), parts.stack(12.0).width(420.0)))
    }
}

pub fn link(text: &str, page: &str) -> View {
    let page = page.to_owned();
    hand(HyperlinkButton::new().on_click(move || native::browse(&page)).content(text)).horizontal_alignment(HorizontalAlignment::Left).into()
}

pub fn key_service(id: &str) -> &'static KeyService {
    static ALL: [KeyService; 5] = KeyService::ALL;
    ALL.iter().find(|s| s.id == id).unwrap_or(&ALL[0])
}

async fn connect(service: Service, fields: [String; 3], hint: impl Fn(String) + Send) -> Result<()> {
    let services = services();
    let http = &services.service_http;
    match service {
        Service::Key(id) => {
            let key = fields[0].trim();
            key_service(id).check(http, key).await?;
            services.connected.set_key(id, Some(key))
        }
        Service::Server("plex") => {
            let code = signin::start_plex(http).await?;
            native::browse(&code.url);
            hint("Waiting for you to allow Fernlight in the browser. After that, looking for your servers can take some seconds.".into());
            services.connected.add_servers(signin::finish_plex(http, &code).await?)
        }
        Service::Server(kind) => {
            let server = signin::sign_in(http, kind == "emby", &fields[0], &fields[1], &fields[2]).await?;
            services.connected.add_servers(vec![server])
        }
        Service::Trakt => {
            let (id, secret) = (fields[0].trim(), fields[1].trim());
            let code = services.trakt.start(id).await?;
            native::browse(&code.url);
            hint(format!("Enter the code {} on Trakt's page, which has opened in your browser. This window closes by itself.", code.shown));
            services.trakt.finish(id, secret, &code).await
        }
    }
}

// The sources of a video

struct Row {
    source: StreamSource,
    tags: Vec<SourceTag>,
}

impl Row {
    fn new(source: StreamSource) -> Self {
        Self { tags: SourceTag::of(&source), source }
    }

    fn weight(&self) -> (i32, i64) {
        (SourceTag::rank(&self.tags), self.source.size_bytes.unwrap_or(0))
    }

    fn can_open(&self, saving: bool) -> bool {
        if saving {
            return downloads::why_not(&self.source).is_none();
        }
        matches!(self.source.kind, SourceKind::Direct | SourceKind::External) || self.source.torrent.is_some()
    }

    fn title(&self) -> String {
        self.source.name.as_ref().map_or_else(|| self.source.addon_name.clone(), |n| n.lines().collect::<Vec<_>>().join(" "))
    }

    fn note(&self, saving: bool) -> String {
        let source = &self.source;
        match source.kind {
            SourceKind::Direct if saving => downloads::why_not(source).unwrap_or_default().into(),
            SourceKind::Direct if source.needs_unsupported_headers() => "Asks for request headers the player cannot send yet, so it may not start.".into(),
            SourceKind::Direct => String::new(),
            SourceKind::External => format!("Opens {} in your browser.", host(source.url.as_deref().unwrap_or_default())),
            SourceKind::Torrent => match (&source.torrent, &source.ready_at) {
                (None, _) => "The add-on gives no usable address for this torrent.".into(),
                (_, Some(service)) => format!("Ready at {service}, so this PC does not join the torrent."),
                _ => "Torrent. Shows your IP address to others and uploads parts to them.".into(),
            },
            SourceKind::Usenet => "Usenet sources are not supported yet.".into(),
            SourceKind::YouTube => "YouTube sources are not supported yet.".into(),
            SourceKind::Unsupported => "This kind of source is not supported yet.".into(),
        }
    }

    fn view(&self, saving: bool, look: &Look) -> View {
        let tagged = |group: TagGroup| self.tags.iter().filter(move |t| t.group == group).map(|t| t.name.clone()).collect::<Vec<_>>();
        let (quality, picture) = (tagged(TagGroup::Quality).into_iter().next().unwrap_or_default(), tagged(TagGroup::Picture).join(", "));
        let weight_text = self.source.size_bytes.filter(|s| *s > 0).map(size).unwrap_or_default();
        let facts = join([Some(self.source.addon_name.clone()), self.source.file_name.clone()]);
        let (title, note, can_open) = (self.title(), self.note(saving), self.can_open(saving));

        let badge = |text: &str, accent: bool| -> View {
            let words = TextBlock::new().text(text).font_size(12.0).font_weight(weight(600));
            let words = if accent { words.foreground(if look.dark { Color::rgb(0, 0, 0) } else { Color::rgb(255, 255, 255) }) } else { words };
            let brush: Brush = if accent { ThemeBrush::Accent.into() } else { look.card().into() };
            Border::new().padding(Thickness::new(8.0, 1.0, 8.0, 2.0)).corner_radius(4.0).background(brush).content(words).into()
        };
        let mut badges = Parts::new();
        badges
            .when(!quality.is_empty(), "quality", || badge(&quality, true))
            .when(!picture.is_empty(), "picture", || badge(&picture, false))
            .when(!weight_text.is_empty(), "size", || badge(&weight_text, false));
        let mut words = Parts::new();
        words
            .when(!badges.0.is_empty(), "badges", || badges.line(6.0).into())
            .add("title", strong(&title).text_wrapping(TextWrapping::Wrap))
            .with(self.source.description.as_ref().filter(|d| !d.is_empty()), "about", |d| {
                quiet(d).max_lines(4).text_wrapping(TextWrapping::Wrap).text_trimming(TextTrimming::CharacterEllipsis).into()
            })
            .add("facts", one_line(quiet(&facts)))
            .when(!note.is_empty(), "note", || quiet(&note).text_wrapping(TextWrapping::Wrap).into());
        let symbol = match () {
            () if !can_open => Symbol::Cancel,
            () if saving => Symbol::Download,
            () if self.source.kind == SourceKind::External => Symbol::Globe,
            () => Symbol::Play,
        };
        let choose = {
            let source = self.source.clone();
            move || match source.url.as_ref().filter(|_| source.kind == SourceKind::External && !saving) {
                Some(page) => native::browse(page),
                None => tell(Msg::SourcePicked(source.clone(), saving)),
            }
        };
        let main = Button::new()
            .on_click(choose)
            .is_enabled(can_open)
            .padding(Thickness::xy(16.0, 12.0))
            .horizontal_alignment(HorizontalAlignment::Stretch)
            .horizontal_content_alignment(HorizontalAlignment::Stretch)
            .automation_name(join([Some(title), Some(quality), Some(picture), Some(weight_text), Some(facts)]))
            .content(Grid::new().column_spacing(16.0).columns([GridLength::Auto, GridLength::Star(1.0)]).children((SymbolIcon::new().symbol(symbol), words.stack(4.0).grid_column(1))));
        let mut line = Parts::new();
        line.add("open", hand(main)).when(!saving && downloads::why_not(&self.source).is_none(), "save", || {
            let source = self.source.clone();
            Border::new()
                .grid_column(1)
                .content(
                    Button::new()
                        .on_click(move || tell(Msg::SourcePicked(source.clone(), true)))
                        .automation_name("Save offline")
                        .vertical_alignment(VerticalAlignment::Stretch)
                        .content(SymbolIcon::new().symbol(Symbol::Download))
                        .tooltip("Save offline"),
                )
                .into()
        });
        Border::new().padding(Thickness::new(0.0, 0.0, 16.0, 6.0)).content(line.grid().column_spacing(6.0).columns([GridLength::Star(1.0), GridLength::Auto])).into()
    }
}

struct Sources {
    order: SourceOrder,
    // In the order in which they came.
    all: Vec<std::rc::Rc<Row>>,
    shown: Vec<std::rc::Rc<Row>>,
    chosen: Vec<SourceTag>,
    /// Tags that have turned up, so that those from last time are only taken once.
    seen: Vec<SourceTag>,
    picker: RefCell<Option<SourcePicker>>,
    auto: &'static str,
    problems: Vec<String>,
    failed_plugins: usize,
    providers: usize,
    /// How many lists are still to come. Nothing while the add-ons are being read.
    waiting: Option<usize>,
    revision: u64,
    _limit: Option<ComponentTimer>,
    jobs: Vec<Job>,
}

enum SourcesMsg {
    Providers,
    Answer { list: usize, name: String, plugin: bool, sources: Result<Vec<StreamSource>> },
    TimeUp,
    Order(Option<usize>),
    Filter(SourceTag, bool),
}

const AUTO_LIMIT: Duration = Duration::from_secs(10);

impl Component for Sources {
    type Input = SourcesRequest;
    type Message = SourcesMsg;

    fn create(_: &SourcesRequest, context: &ComponentContext<Self>) -> Self {
        let ready = work(context, async {
            services().addons.ensure_loaded().await;
            SourcesMsg::Providers
        });
        Self {
            order: settings().source_order,
            all: Vec::new(),
            shown: Vec::new(),
            chosen: Vec::new(),
            seen: Vec::new(),
            picker: RefCell::new(None),
            auto: "",
            problems: Vec::new(),
            failed_plugins: 0,
            providers: 0,
            waiting: None,
            revision: 0,
            _limit: None,
            jobs: vec![ready],
        }
    }

    fn update(&mut self, message: SourcesMsg, context: &ComponentContext<Self>) {
        let request = context.input().clone();
        match message {
            SourcesMsg::Providers => {
                let providers = services().addons.sources_for(&request.target);
                self.providers = providers.len();
                self.waiting = Some(providers.len());
                let settings = settings();
                if !request.ask && !request.save && settings.source_mode != SourceMode::Ask {
                    *self.picker.borrow_mut() = Some(SourcePicker::new(settings.wish(None), providers.len() + 1));
                    self.auto = "Starts a source by itself. You can also pick one.";
                    self._limit = Some(context.set_timeout(AUTO_LIMIT, SourcesMsg::TimeUp));
                }
                let own = request.target.episode.as_ref().map(|e| e.streams.clone()).unwrap_or_default();
                self.add(own, 0, request.save);
                for (at, provider) in providers.into_iter().enumerate() {
                    self.jobs.push(work(context, async move {
                        let sources = (provider.load)().await;
                        SourcesMsg::Answer { list: at + 1, name: provider.name, plugin: provider.is_plugin, sources }
                    }));
                }
                self.finish();
            }
            SourcesMsg::Answer { list, name, plugin, sources } => {
                self.waiting = self.waiting.map(|n| n.saturating_sub(1));
                let sources = sources.unwrap_or_else(|error| {
                    if plugin {
                        self.failed_plugins += 1;
                    } else {
                        self.problems.push(format!("{name}: {error}"));
                    }
                    Vec::new()
                });
                self.add(sources, list, request.save);
                self.finish();
            }
            // A slow add-on does not hold up the others for ever.
            SourcesMsg::TimeUp => {
                let found = self.picker.borrow().as_ref().map(SourcePicker::choose);
                match found {
                    Some(Some(source)) => self.start(source, request.save),
                    Some(None) => self.give_up(),
                    None => {}
                }
            }
            SourcesMsg::Order(at) => {
                if let Some((order, _)) = at.and_then(|at| SourceOrder::ALL.get(at)).copied().filter(|(order, _)| *order != self.order) {
                    self.order = order;
                    services().settings.update(|s| s.source_order = order);
                    self.list(request.save);
                }
            }
            SourcesMsg::Filter(tag, on) => {
                // Whoever filters wants to choose.
                *self.picker.borrow_mut() = None;
                self.auto = "";
                self.chosen.retain(|t| *t != tag);
                let key = tag.key();
                if on {
                    self.chosen.push(tag);
                }
                services().settings.update(|s| {
                    s.source_filters.retain(|k| *k != key);
                    if on {
                        s.source_filters.push(key);
                    }
                });
                self.list(request.save);
            }
        }
    }

    fn view(&self, request: &SourcesRequest, context: &mut ViewContext<Self>) -> View {
        let look = context.use_context(&LOOK);
        let saving = request.save;
        let mut top = Parts::new();
        let sort = ComboBox::new()
            .min_width(170.0)
            .grid_column(1)
            .automation_name("Sort sources")
            .items_source(SourceOrder::ALL.iter().map(|(_, name)| *name))
            .selected_index(SourceOrder::ALL.iter().position(|(order, _)| *order == self.order))
            .on_selection_changed(context.callback(SourcesMsg::Order));
        top.add("subtitle", one_line(quiet(&request.target.subtitle())).vertical_alignment(VerticalAlignment::Center)).add("sort", sort);

        let tags = SourceTag::useful(&self.all.iter().map(|r| r.tags.clone()).collect::<Vec<_>>());
        let filters = tags.into_iter().map(|(tag, count)| {
            let text = format!("{} ({count})", tag.name);
            let width = 32.0 + text.chars().count() as f64 * 7.5;
            let on = self.chosen.contains(&tag);
            let key = tag.key();
            let toggle = ToggleButton::new()
                .is_checked(Some(on))
                .on_is_checked_changed(context.callback(move |now: Option<bool>| SourcesMsg::Filter(tag.clone(), now == Some(true))))
                .content(text);
            (width, keyed(key, hand(toggle)))
        });
        let filters: Vec<_> = filters.collect();
        let (busy, unknown) = (self.waiting != Some(0), self.waiting.is_none());

        let mut parts = Parts::new();
        parts
            .add("top", top.grid().column_spacing(12.0).columns([GridLength::Star(1.0), GridLength::Auto]))
            .when(busy && !self.all.is_empty(), "busy", || ProgressBar::new().is_indeterminate(true).into())
            .when(!self.auto.is_empty(), "auto", || body(self.auto).into())
            .when(!self.problems.is_empty() && !busy, "problems", || body(&self.problems.join("\n")).into())
            .when(!filters.is_empty(), "filters", || wrap(filters, 640.0, 6.0))
            .when(self.shown.is_empty() && !self.all.is_empty(), "none", || quiet("No source has all of these tags.").into())
            .when((unknown || busy) && self.all.is_empty(), "waiting", || skeleton(Shapes::List));
        if !self.shown.is_empty() {
            let (rows, others) = (self.shown.clone(), self.shown.clone());
            let height = (look.height - 330.0).clamp(200.0, 480.0);
            let source = VirtualSource::new(
                self.revision,
                rows.len(),
                move |at| std::rc::Rc::as_ptr(&others[at]) as usize,
                move |at| rows[at].view(saving, &look),
            );
            parts.add("list", ScrollView::new().height(height).content(ItemsRepeater::new().virtual_source(source)));
        }
        let title = if saving { format!("Save offline: {}", title_of(request)) } else { title_of(request) };
        host_of(dialog(&title, parts.stack(12.0).width(640.0).min_height(320.0)).close_button_text("Cancel"))
    }
}

fn title_of(request: &SourcesRequest) -> String {
    request.target.item.name.clone()
}

impl Sources {
    /// Lists what can be opened before what cannot.
    fn add(&mut self, sources: Vec<StreamSource>, list: usize, saving: bool) {
        self.all.extend(sources.iter().cloned().map(|s| std::rc::Rc::new(Row::new(s))));
        // What was chosen last time is chosen again, if there is something to choose.
        let remembered = &settings().source_filters;
        for (tag, _) in SourceTag::useful(&self.all.iter().map(|r| r.tags.clone()).collect::<Vec<_>>()) {
            if !self.seen.contains(&tag) {
                if remembered.contains(&tag.key()) {
                    self.chosen.push(tag.clone());
                }
                self.seen.push(tag);
            }
        }
        self.list(saving);
        let found = self.picker.borrow_mut().as_mut().and_then(|p| p.add(list, sources));
        if let Some(source) = found {
            self.start(source, saving);
        }
    }

    fn list(&mut self, saving: bool) {
        let (mut ready, mut rest): (Vec<std::rc::Rc<Row>>, Vec<_>) = (Vec::new(), Vec::new());
        for row in self.all.iter().filter(|r| SourceTag::fits(&r.tags, &self.chosen)) {
            let rows = if row.can_open(saving) { &mut ready } else { &mut rest };
            let at = rows.iter().position(|other| self.order.goes_before(row.weight(), other.weight())).unwrap_or(rows.len());
            rows.insert(at, row.clone());
        }
        ready.append(&mut rest);
        self.shown = ready;
        self.revision += 1;
    }

    fn finish(&mut self) {
        if self.waiting != Some(0) {
            return;
        }
        // Plugins fail all the time, which only matters if nothing else was found.
        if self.all.is_empty() {
            match self.failed_plugins {
                0 => {}
                1 => self.problems.push("One plugin failed.".into()),
                n => self.problems.push(format!("{n} plugins failed.")),
            }
            if self.problems.is_empty() {
                self.problems.push(if self.providers == 0 {
                    "None of your add-ons or plugins offers sources for this title.".into()
                } else {
                    "Your add-ons and plugins have no sources for this title.".into()
                });
            }
        }
        if self.picker.borrow().is_some() {
            self.give_up();
        }
    }

    fn give_up(&mut self) {
        *self.picker.borrow_mut() = None;
        self.auto = "No source matches your settings, so please pick one.";
    }

    fn start(&mut self, source: StreamSource, saving: bool) {
        *self.picker.borrow_mut() = None;
        self.auto = "";
        tell(Msg::SourcePicked(source, saving));
    }
}

// The profiles

/// A locked profile always asks for its PIN, so it cannot be skipped.
pub fn asks_profile() -> bool {
    services().account.session().is_some_and(|session| settings().ask_profile || session.profile_has_pin)
}

/// Shown before anything else while the user is signed in and has not asked to skip it.
pub struct ProfilePicker {
    profiles: Vec<Profile>,
    busy: Option<Job>,
    problem: Option<String>,
    offline: bool,
    remember: bool,
}

pub enum PickerMsg {
    Load,
    Loaded(Result<Vec<Profile>>),
    Remember(bool),
    Choose(Profile),
    Pin(Profile, String),
    Used(Result<()>),
    Done,
}

/// Opens the data of a profile, once its PIN was right.
pub async fn use_profile(profile: Profile, pin: Option<String>) -> Result<()> {
    let sync = &services().sync;
    if let Some(pin) = pin
        && let Some(refused) = sync.check_pin(&profile, &pin).await?
    {
        return Err(fernlight_core::Error::new(refused));
    }
    let session = services().account.session();
    // The last profile's data is already open, so the app can start and catch up afterwards.
    if session.is_some_and(|s| {
        s.profile == profile.index && s.addon_profile == profile.addon_profile() && !s.profile_name.is_empty() && s.profile_has_pin == profile.has_pin
    }) {
        fernlight_core::util::spawn(sync.sync());
        return Ok(());
    }
    sync.use_profile(&profile).await
}

impl Component for ProfilePicker {
    type Input = ();
    type Message = PickerMsg;

    fn create((): &(), context: &ComponentContext<Self>) -> Self {
        let mut picker = Self { profiles: Vec::new(), busy: None, problem: None, offline: false, remember: !settings().ask_profile };
        picker.update(PickerMsg::Load, context);
        picker
    }

    fn update(&mut self, message: PickerMsg, context: &ComponentContext<Self>) {
        let enter = |profile: Profile, pin: Option<String>| Some(work(context, async move { PickerMsg::Used(use_profile(profile, pin).await) }));
        match message {
            PickerMsg::Load => {
                (self.problem, self.offline) = (None, false);
                self.busy = Some(work(context, async { PickerMsg::Loaded(services().sync.profiles().await) }));
            }
            PickerMsg::Loaded(Ok(profiles)) => {
                if let [only] = &profiles[..]
                    && !only.has_pin
                {
                    self.busy = enter(only.clone(), None);
                    return;
                }
                self.busy = None;
                self.profiles = profiles;
            }
            PickerMsg::Loaded(Err(error)) => {
                self.busy = None;
                // The session may have ended, which leaves nothing to choose from.
                if services().account.session().is_none() {
                    return tell(Msg::ProfileChosen);
                }
                (self.problem, self.offline) = (Some(error.message), true);
            }
            PickerMsg::Remember(on) => self.remember = on,
            PickerMsg::Choose(profile) if profile.has_pin => {
                self.problem = None;
                let done = context.completion();
                let chosen = profile.clone();
                tell(Msg::Ask(Dialog::Pin(profile, Arc::new(move |pin| {
                    if let Some(pin) = pin {
                        done.clone().complete(PickerMsg::Pin(chosen.clone(), pin));
                    }
                }))));
            }
            PickerMsg::Choose(profile) => {
                self.problem = None;
                self.busy = enter(profile, None);
            }
            PickerMsg::Pin(profile, pin) => self.busy = enter(profile, Some(pin)),
            PickerMsg::Used(Ok(())) => {
                let ask = !self.remember;
                services().settings.update(|s| s.ask_profile = ask);
                tell(Msg::ProfileChosen);
            }
            PickerMsg::Used(Err(error)) => (self.busy, self.problem) = (None, Some(error.message)),
            PickerMsg::Done => tell(Msg::ProfileChosen),
        }
    }

    fn view(&self, (): &(), context: &mut ViewContext<Self>) -> View {
        let mut parts = Parts::new();
        let centre = HorizontalAlignment::Center;
        let people = self.profiles.iter().map(|p| (172.0, keyed(p.index as u64, profile_card(p, context.callback({
            let profile = p.clone();
            move |()| PickerMsg::Choose(profile.clone())
        })))));
        parts
            .add("title", TextBlock::new().text("Choose a profile").font_size(40.0).font_weight(weight(600)).horizontal_alignment(centre))
            .when(self.busy.is_some(), "busy", || ProgressRing::new().is_active(true).horizontal_alignment(centre).into())
            .add(
                "people",
                Border::new()
                    .horizontal_alignment(centre)
                    .opacity(if self.busy.is_some() { 0.4 } else { 1.0 })
                    .is_hit_test_visible(self.busy.is_none())
                    .content(wrap(people.collect(), 172.0 * 6.0 + 60.0, 12.0)),
            )
            .with(self.problem.as_ref(), "problem", |text| problem(text).max_width(520.0).into());
        if self.offline {
            let session = services().account.session();
            let name = session.as_ref().map(|s| s.profile_name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| "the last profile".into());
            let mut line = Parts::new();
            line.add("again", accent_button("Try again", context.callback(|()| PickerMsg::Load)))
                .when(!session.is_some_and(|s| s.profile_has_pin), "go on", || button(&format!("Continue as {name}"), context.callback(|()| PickerMsg::Done)).into());
            parts.add("offline", line.line(8.0).horizontal_alignment(centre));
        }
        parts.when(!self.profiles.is_empty(), "remember", || {
            CheckBox::new()
                .is_checked(Some(self.remember))
                .is_enabled(self.busy.is_none())
                .horizontal_alignment(centre)
                .on_is_checked_changed(context.callback(|on: Option<bool>| PickerMsg::Remember(on == Some(true))))
                .content("Remember my choice and don't ask again")
                .into()
        });
        ScrollViewer::new()
            .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
            .content(parts.stack(28.0).margin(36.0).horizontal_alignment(centre).vertical_alignment(VerticalAlignment::Center))
            .into()
    }
}

/// The round picture of a profile, or its first letter.
pub fn face(profile: &Profile, size: f64) -> View {
    let name = profile_name(profile);
    let letter = name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default();
    Border::new()
        .width(size)
        .height(size)
        .corner_radius(size / 2.0)
        .background(color(profile.color.as_deref()))
        .content(Grid::new().children((
            TextBlock::new()
                .text(letter)
                .font_size(size * 0.375)
                .foreground(Color::rgb(255, 255, 255))
                .horizontal_alignment(HorizontalAlignment::Center)
                .vertical_alignment(VerticalAlignment::Center),
            picture(profile.picture.clone(), size as u32),
        )))
        .into()
}

pub fn profile_name(profile: &Profile) -> String {
    if profile.name.is_empty() { format!("Profile {}", profile.index) } else { profile.name.clone() }
}

fn profile_card(profile: &Profile, choose: Callback<()>) -> View {
    let name = profile_name(profile);
    let mut caption = Parts::new();
    caption
        .when(profile.has_pin, "lock", || glyph("\u{E72E}", 12.0).into())
        .add("name", TextBlock::new().text(&name).max_width(120.0).text_trimming(TextTrimming::CharacterEllipsis));
    hand(
        bare_button(choose)
            .padding(16.0)
            .automation_name(if profile.has_pin { format!("{name}, locked") } else { name.clone() })
            .content(StackPanel::new().spacing(12.0).children((face(profile, 128.0), caption.line(6.0).horizontal_alignment(HorizontalAlignment::Center)))),
    )
    .into()
}

fn color(hex: Option<&str>) -> Color {
    let value = hex.map(|h| h.trim_start_matches('#')).filter(|h| h.len() == 6).and_then(|h| u32::from_str_radix(h, 16).ok()).unwrap_or(0x3A_6E_8F);
    Color::rgb((value >> 16) as u8, (value >> 8) as u8, value as u8)
}
