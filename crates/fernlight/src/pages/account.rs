//! The Nuvio account, its profiles, and the services that are connected.

use std::rc::Rc;
use std::sync::Arc;

use fernlight_core::account::{AccountServer, Profile};
use fernlight_core::connections::MediaServer;
use fernlight_core::servers::ServerClient;
use fernlight_core::signin::KeyService;
use fernlight_core::util::Watch;
use fernlight_core::{Error, Result};
use windows_reactor::*;

use crate::dialogs::{Dialog, Service, face, link, product_name, profile_name, use_profile};
use crate::native;
use crate::player;
use crate::services::{services, settings};
use crate::shell::{Msg, tell};
use crate::ui::*;

pub struct Account {
    scroller: Scroller,
    own_server: bool,
    key: String,
    address: String,
    email: String,
    password: String,
    trakt_id: String,
    trakt_secret: String,
    /// The code to approve, and the page for it.
    code: Option<(String, String)>,
    trakt_code: Option<(String, String)>,
    profiles: Vec<Profile>,
    problem: Option<String>,
    /// One action at a time. Starting another stops the first.
    busy: Option<Job>,
    _watches: Vec<Watch>,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Field {
    Key,
    Address,
    Email,
    Password,
    TraktId,
    TraktSecret,
}

pub enum AccountMsg {
    Changed,
    Text(Field, String),
    OwnServer(bool),
    Code,
    SignIn,
    Sync,
    SignOut,
    Choose(Profile),
    Pin(Profile, Option<String>),
    Trakt,
    TraktOff,
    Remove(Removal),
    ShowCode(String, String),
    ShowTraktCode(String, String),
    Profiles(Vec<Profile>),
    Cancel,
    Done(Result<()>),
}

#[derive(Clone)]
pub enum Removal {
    Key(&'static str),
    Server(String),
}

type Done = ComponentCompletion<AccountMsg>;

impl Component for Account {
    type Input = u64;
    type Message = AccountMsg;

    fn create(visit: &u64, context: &ComponentContext<Self>) -> Self {
        let services = services();
        let watches = [&services.sync.changed, &services.connected.changed, &services.trakt.changed].map(|event| {
            let done = context.completion();
            event.watch(move |()| {
                done.clone().complete(AccountMsg::Changed);
            })
        });
        let settings = settings();
        let mut page = Self {
            scroller: Scroller::new(*visit),
            own_server: !settings.own_server.is_empty() && settings.nuvio_key.is_empty(),
            key: settings.nuvio_key.clone(),
            address: settings.own_server.clone(),
            email: String::new(),
            password: String::new(),
            trakt_id: String::new(),
            trakt_secret: String::new(),
            code: None,
            trakt_code: None,
            profiles: Vec::new(),
            problem: None,
            busy: None,
            _watches: watches.into(),
        };
        page.fill_trakt();
        if services.account.session().is_some() {
            page.run(context, |done| async move { load_profiles(&done).await.map(drop) });
        }
        page
    }

    fn update(&mut self, message: AccountMsg, context: &ComponentContext<Self>) {
        match message {
            AccountMsg::Changed => self.fill_trakt(),
            AccountMsg::Text(field, text) => {
                *match field {
                    Field::Key => &mut self.key,
                    Field::Address => &mut self.address,
                    Field::Email => &mut self.email,
                    Field::Password => &mut self.password,
                    Field::TraktId => &mut self.trakt_id,
                    Field::TraktSecret => &mut self.trakt_secret,
                } = text;
            }
            AccountMsg::OwnServer(on) => self.own_server = on,
            AccountMsg::Code => {
                let server = self.server();
                self.run(context, |done| async move {
                    let server = server.await?;
                    if !server.offers_code {
                        return Err(Error::new("This server does not offer sign-in by code. Use your password."));
                    }
                    let account = &services().account;
                    let code = account.start_code(&server).await?;
                    done.clone().complete(AccountMsg::ShowCode(code.display_code.clone(), code.url.clone()));
                    native::browse(&code.url);
                    account.finish_code(&server, &code).await?;
                    begin(&done).await
                });
            }
            AccountMsg::SignIn => {
                let (server, email, password) = (self.server(), self.email.clone(), self.password.clone());
                self.run(context, |done| async move {
                    if email.trim().is_empty() || password.is_empty() {
                        return Err(Error::new("Enter your email and password."));
                    }
                    let server = server.await?;
                    if !server.offers_password {
                        return Err(Error::new("This server does not offer sign-in by password. Get a code instead."));
                    }
                    services().account.sign_in(&server, &email, &password).await?;
                    done.clone().complete(AccountMsg::Text(Field::Password, String::new()));
                    begin(&done).await
                });
            }
            AccountMsg::Sync => self.run(context, |done| async move {
                services().sync.sync().await;
                services().connected.pull(true).await;
                if services().account.session().is_some() {
                    load_profiles(&done).await?;
                }
                Ok(())
            }),
            AccountMsg::SignOut => {
                player::close();
                services().settings.update(|s| s.ask_profile = true);
                self.run(context, |_| async { services().sync.sign_out().await });
            }
            AccountMsg::Choose(profile) if profile.has_pin => {
                let (done, chosen) = (context.completion(), profile.clone());
                tell(Msg::Ask(Dialog::Pin(profile, Arc::new(move |pin| {
                    done.clone().complete(AccountMsg::Pin(chosen.clone(), pin));
                }))));
            }
            AccountMsg::Choose(profile) => self.choose(profile, None, context),
            AccountMsg::Pin(profile, Some(pin)) => self.choose(profile, Some(pin), context),
            // Without the PIN there is no profile to show.
            AccountMsg::Pin(_, None) => {
                if services().account.session().is_some_and(|s| s.profile_name.is_empty()) {
                    self.run(context, |_| async { services().sync.sign_out().await });
                }
            }
            AccountMsg::Trakt => {
                let (id, secret) = (self.trakt_id.trim().to_owned(), self.trakt_secret.trim().to_owned());
                self.run(context, |done| async move {
                    if id.is_empty() || secret.is_empty() {
                        return Err(Error::new("Paste both codes from Trakt's app settings first."));
                    }
                    let trakt = &services().trakt;
                    let code = trakt.start(&id).await?;
                    done.clone().complete(AccountMsg::ShowTraktCode(code.shown.clone(), code.url.clone()));
                    native::browse(&code.url);
                    trakt.finish(&id, &secret, &code).await?;
                    done.clone().complete(AccountMsg::Text(Field::TraktId, String::new()));
                    done.complete(AccountMsg::Text(Field::TraktSecret, String::new()));
                    Ok(())
                });
            }
            AccountMsg::TraktOff => self.run(context, |_| async { services().trakt.disconnect().await }),
            AccountMsg::Remove(what) => self.run(context, |_| async move {
                match what {
                    Removal::Key(service) => services().connected.set_key(service, None),
                    Removal::Server(id) => services().connected.remove_server(&id),
                }
            }),
            AccountMsg::ShowCode(code, page) => self.code = Some((code, page)),
            AccountMsg::ShowTraktCode(code, page) => self.trakt_code = Some((code, page)),
            AccountMsg::Profiles(profiles) => self.profiles = profiles,
            AccountMsg::Cancel => (self.busy, self.code, self.trakt_code) = (None, None, None),
            AccountMsg::Done(result) => {
                (self.busy, self.code, self.trakt_code) = (None, None, None);
                self.problem = result.err().map(|e| e.message);
            }
        }
    }

    fn view(&self, _: &u64, context: &mut ViewContext<Self>) -> View {
        let mut parts = Parts::new();
        parts
            .add("title", title("Account"))
            .with(self.problem.as_ref(), "problem", |text| problem(text).into())
            .when(self.busy.is_some(), "busy", || ProgressBar::new().is_indeterminate(true).into());
        if services().account.session().is_some() {
            parts.add("in", self.signed_in(context));
        } else {
            parts.add("out", self.signed_out(context));
        }
        parts
            .add("services title", section("Connected services"))
            .add("services", self.services(context))
            .add("connect", connect_button())
            .add(
                "services about",
                quiet(
                    "What you connect here is kept on this PC only, encrypted for your Windows user, and belongs to the present profile. It is not sent to your Nuvio \
                     account, so your other devices do not get it. Fernlight also uses the services that are in your Nuvio account, and never changes them there.",
                )
                .text_wrapping(TextWrapping::Wrap),
            )
            .add("trakt title", section("Trakt"))
            .add("trakt", self.trakt(context));
        narrow(&self.scroller, 900.0, parts.stack(16.0))
    }
}

/// What to do after signing in: go straight to the first profile without a PIN, because the app has to leave this PC's own library
/// even before a choice is made.
async fn begin(done: &Done) -> Result<()> {
    let profiles = load_profiles(done).await?;
    match profiles.iter().find(|p| !p.has_pin) {
        Some(first) => use_profile(first.clone(), None).await,
        None => {
            if let Some(first) = profiles.first() {
                done.clone().complete(AccountMsg::Choose(first.clone()));
            }
            Ok(())
        }
    }
}

async fn load_profiles(done: &Done) -> Result<Vec<Profile>> {
    let profiles = services().sync.profiles().await?;
    done.clone().complete(AccountMsg::Profiles(profiles.clone()));
    Ok(profiles)
}

impl Account {
    fn run<F>(&mut self, context: &ComponentContext<Self>, action: impl FnOnce(Done) -> F)
    where
        F: Future<Output = Result<()>> + Send + 'static,
    {
        (self.problem, self.code, self.trakt_code) = (None, None, None);
        let action = action(context.completion());
        self.busy = Some(work(context, async move { AccountMsg::Done(action.await) }));
    }

    fn choose(&mut self, profile: Profile, pin: Option<String>, context: &ComponentContext<Self>) {
        let has_profile = services().account.session().is_some_and(|s| !s.profile_name.is_empty());
        player::close(); // It would save its position to the new profile.
        self.run(context, |_| async move {
            let result = use_profile(profile, pin).await;
            // Without the PIN there is no profile to show.
            if result.is_err() && !has_profile {
                services().sync.sign_out().await?;
            }
            result
        });
    }

    fn server(&self) -> impl Future<Output = Result<AccountServer>> + Send + use<> {
        let (key, address, own) = (self.key.trim().to_owned(), self.address.trim().to_owned(), self.own_server);
        services().settings.update(|s| (s.nuvio_key, s.own_server) = (key.clone(), address.clone()));
        async move {
            if own {
                return AccountServer::discover(&services().account_http, &address).await;
            }
            if key.is_empty() {
                return Err(Error::new("Paste the app key first. Nuvio's server does not answer without one."));
            }
            Ok(AccountServer::official(&key))
        }
    }

    fn fill_trakt(&mut self) {
        let trakt = &services().trakt;
        if let Some(link) = trakt.link().filter(|_| !trakt.is_connected() && self.trakt_id.is_empty()) {
            (self.trakt_id, self.trakt_secret) = (link.client_id, link.client_secret);
        }
    }

    fn text(&self, field: Field, header: &str, hint: &str, context: &ViewContext<Self>) -> TextBox {
        let value = match field {
            Field::Key => &self.key,
            Field::Address => &self.address,
            Field::TraktId => &self.trakt_id,
            _ => &self.email,
        };
        TextBox::new()
            .width(420.0)
            .horizontal_alignment(HorizontalAlignment::Left)
            .header(header)
            .placeholder_text(hint)
            .text(value)
            .on_text_changed(context.callback(move |t: Rc<str>| AccountMsg::Text(field, t.to_string())))
    }

    fn secret(&self, field: Field, header: &str, context: &ViewContext<Self>) -> PasswordBox {
        PasswordBox::new()
            .width(420.0)
            .horizontal_alignment(HorizontalAlignment::Left)
            .header(header)
            .password(if field == Field::Password { &self.password } else { &self.trakt_secret })
            .on_password_changed(context.callback(move |t: Rc<str>| AccountMsg::Text(field, t.to_string())))
    }

    fn signed_out(&self, context: &ViewContext<Self>) -> View {
        let idle = self.busy.is_none();
        let kinds = RadioButtons::new()
            .header("Server")
            .items_source(["Nuvio (nuvio.tv)", "My own Nuvio server"])
            .selected_index(Some(usize::from(self.own_server)))
            .on_selection_changed(context.callback(|at: Option<usize>| AccountMsg::OwnServer(at == Some(1))));
        let mut parts = Parts::new();
        parts
            .add(
                "about",
                body(
                    "Sign in to your Nuvio account to use the same add-ons, library and watch progress as your other devices. \
                     What is saved on this PC now stays here and comes back when you sign out.",
                ),
            )
            .add("kinds", kinds)
            .when(!self.own_server, "key", || {
                StackPanel::new()
                    .spacing(8.0)
                    .children((
                        self.text(Field::Key, "App key", "", context),
                        quiet("Nuvio's server only accepts apps that send a key issued by the Nuvio project. Fernlight does not come with one.")
                            .text_wrapping(TextWrapping::Wrap),
                    ))
                    .into()
            })
            .when(self.own_server, "address", || self.text(Field::Address, "Server address", "https://nuvio.example.com", context).into())
            .add("code title", section("Sign in with your browser"))
            .add("get", accent_button("Get a code", context.callback(|()| AccountMsg::Code)).is_enabled(idle))
            .with(self.code.as_ref(), "code", |code| {
                code_view(code, "Approve this code on the page that opens in your browser. Fernlight then signs in by itself.", context)
            })
            .add("password title", section("Or with your password"))
            .add("email", self.text(Field::Email, "Email", "", context))
            .add("password", on_enter(self.secret(Field::Password, "Password", context), context.callback(|()| AccountMsg::SignIn)))
            .add("sign in", button("Sign in", context.callback(|()| AccountMsg::SignIn)).is_enabled(idle));
        parts.stack(16.0).into()
    }

    fn signed_in(&self, context: &ViewContext<Self>) -> View {
        let Some(session) = services().account.session() else { return Border::new().into() };
        let (idle, sync) = (self.busy.is_none(), &services().sync);
        let who = join([Some(session.email.clone().unwrap_or_else(|| "Signed in".into())), Some(session.profile_name.clone()), Some(session.server.host())]);
        let state = sync.status();
        let status = match (state.problem, state.last_sync) {
            (Some(problem), _) => format!("Not synced. {problem}"),
            (None, Some(last)) => {
                format!("Synced at {}{}", native::time(last.with_timezone(&chrono::Local)), if sync.has_pending() { ". New changes are waiting to be sent." } else { "." })
            }
            _ => "Not synced yet.".into(),
        };
        let profiles = self.profiles.iter().map(|profile| {
            let name = profile_name(profile);
            let chosen = profile.clone();
            let line = StackPanel::new().orientation(Orientation::Horizontal).spacing(12.0).children((
                face(profile, 32.0),
                if name == session.profile_name { strong(&name) } else { TextBlock::new().text(&name) }.vertical_alignment(VerticalAlignment::Center),
            ));
            let choose = Button::new()
                .style(ButtonStyle::Subtle)
                .on_click(context.callback(move |()| AccountMsg::Choose(chosen.clone())))
                .automation_name(&name)
                .is_enabled(idle)
                .content(line);
            keyed(profile.index as u64, choose)
        });
        let mut parts = Parts::new();
        parts
            .add("who", strong(&who))
            .add("status", body(&status))
            .add(
                "buttons",
                StackPanel::new().orientation(Orientation::Horizontal).spacing(8.0).children((
                    accent_button("Sync now", context.callback(|()| AccountMsg::Sync)).is_enabled(idle),
                    button("Sign out", context.callback(|()| AccountMsg::SignOut)).is_enabled(idle),
                )),
            )
            .add("profile title", section("Profile"))
            .add(
                "ask",
                ToggleSwitch::new()
                    .header("Choose a profile when Fernlight opens")
                    .is_on(settings().ask_profile)
                    .on_toggled(|on| services().settings.update(|s| s.ask_profile = on)),
            )
            .add("profiles", StackPanel::new().spacing(4.0).keyed_children(profiles));
        parts.stack(16.0).into()
    }

    fn services(&self, context: &ViewContext<Self>) -> View {
        let connected = &services().connected;
        let (own, account) = (connected.own(), connected.from_account());
        let mut rows = Parts::new();
        let mut add = |name: &str, usage: &str, removal: Option<Removal>| {
            let words = StackPanel::new().children((
                strong(name).text_wrapping(TextWrapping::Wrap),
                quiet(&join([Some(usage), Some(if removal.is_none() { "from your Nuvio account" } else { "on this PC" })])).text_wrapping(TextWrapping::Wrap),
            ));
            let mut line = Parts::new();
            line.add("words", words).with(removal, "remove", |what| {
                button("Remove", context.callback(move |()| AccountMsg::Remove(what.clone())))
                    .grid_column(1)
                    .vertical_alignment(VerticalAlignment::Center)
                    .automation_name(format!("Remove {name}"))
                    .into()
            });
            let line = line.grid().column_spacing(12.0).columns([GridLength::Pixel(440.0), GridLength::Auto]);
            rows.add(rows.0.len(), line);
        };
        for service in &KeyService::ALL {
            if own.key(service.id).is_some() {
                add(service.name, service.usage, Some(Removal::Key(service.id)));
            } else if account.key(service.id).is_some() {
                add(service.name, service.usage, None);
            }
        }
        for server in &own.servers {
            add(&server.name, &describe(server), Some(Removal::Server(server.id.clone())));
        }
        for server in account.servers.iter().filter(|a| !own.servers.iter().any(|o| o.kind == a.kind && o.address == a.address)) {
            add(&server.name, &describe(server), None);
        }
        if rows.0.is_empty() {
            let problem = connected.problem().filter(|_| services().account.session().is_some());
            rows.add("none", body(&problem.map_or_else(|| "None yet.".to_owned(), |p| format!("None yet. {p}"))));
        }
        rows.stack(8.0).into()
    }

    fn trakt(&self, context: &ViewContext<Self>) -> View {
        let trakt = &services().trakt;
        let mut parts = Parts::new();
        if trakt.is_connected() {
            let who = trakt.link().and_then(|l| l.user).map(|u| format!(" as {u}")).unwrap_or_default();
            parts
                .add("who", body(&format!("Connected{who}. What you watch with this profile goes to your Trakt history.")))
                .add("off", button("Disconnect", context.callback(|()| AccountMsg::TraktOff)));
        } else {
            parts
                .add(
                    "about",
                    body(
                        "Fernlight can tell Trakt what you watch, and show your watchlist and what you began on other devices. Trakt wants every app to be registered: \
                         create one in its app settings, with urn:ietf:wg:oauth:2.0:oob as the redirect address, and paste its two codes here. They stay on this PC, encrypted.",
                    ),
                )
                .add("link", link("Open Trakt's app settings", "https://app.trakt.tv/settings/apps/api"))
                .add("id", self.text(Field::TraktId, "Client ID", "", context))
                .add("secret", self.secret(Field::TraktSecret, "Client Secret", context))
                .add("connect", button("Connect Trakt", context.callback(|()| AccountMsg::Trakt)).is_enabled(self.busy.is_none()))
                .with(self.trakt_code.as_ref(), "code", |code| {
                    code_view(code, "Enter this code on the page that opens in your browser. Fernlight then connects by itself.", context)
                });
        }
        parts.stack(8.0).into()
    }
}

fn code_view((code, page): &(String, String), about: &str, context: &ViewContext<Account>) -> View {
    StackPanel::new()
        .spacing(8.0)
        .children((
            TextBlock::new().text(code).font_size(40.0).font_weight(weight(600)).is_text_selection_enabled(true),
            body(about),
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(8.0)
                .children((link("Open the page again", page), button("Cancel", context.callback(|()| AccountMsg::Cancel)))),
        ))
        .into()
}

fn describe(server: &MediaServer) -> String {
    if ServerClient::new(server.clone(), services().service_http.clone()).is_none() {
        return format!("{}, not supported yet", server.kind);
    }
    let count = server.libraries.len();
    format!("{}, {count} {}", product_name(&server.kind), if count == 1 { "library" } else { "libraries" })
}

fn connect_button() -> View {
    let mut menu = Choices::new();
    for kind in ["jellyfin", "emby", "plex"] {
        menu.add(product_name(kind), move || tell(Msg::Ask(Dialog::Connect(Service::Server(kind)))));
    }
    menu.line();
    for service in &KeyService::ALL {
        let id = service.id;
        menu.add(service.name, move || tell(Msg::Ask(Dialog::Connect(Service::Key(id)))));
    }
    Button::new()
        .content(StackPanel::new().orientation(Orientation::Horizontal).spacing(8.0).children(("Connect a service", glyph("\u{E70D}", 10.0).vertical_alignment(VerticalAlignment::Center))))
        .automation_name("Connect a service")
        .menu(menu.menu())
}

