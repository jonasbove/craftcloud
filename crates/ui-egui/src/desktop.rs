//! The desktop client's screens (design frames `v2-desktop-*`): connect to a server, sign in
//! through the browser and choose folders (sheets over the empty window), then the main window
//! with its ACTIVITY and FOLDERS cells, and the Settings and Conflict sheets over it.

mod activity;
mod folders;
mod servers;
mod settings;
mod signin;

use craftcloud_core::ServerUrl;
use craftcloud_core::api::auth::{self, DevicePoll, DeviceStart, Me, Tokens};
use craftcloud_core::api::dav::{self, Entry};
use craftcloud_core::connect::{Ask, Effect, Event, Flow, News, Secret, Stage};
use craftcloud_core::http::{HttpRequest, Method};
use craftcloud_core::storage::Mode;
use craftcloud_core::storage::probe::StoredCheck;
use craftcloud_core::sync::{Appearance, ClientSettings, ConflictCopy, Keep, Storage, SyncPlan, SyncProgress, SyncState};
use craftcloud_core::update::NewVersion;
use egui::{Color32, Ui};

use crate::backend::{Backend, Net, NetResult};
use crate::chrome::{self, desk};
use crate::connect::ConnectScreen;
use crate::theme::Tokens as Look;

/// What the platform knows about a local file (for the Conflict sheet).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileFacts {
    pub size: u64,
    /// When it was last written, local time: "today 13:58" or "2026-11-12 09:10".
    pub modified: String,
}

/// The wall clock, for "synced 2 min ago" and "today".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WallClock {
    /// Seconds since 1970 (UTC).
    pub unix: i64,
    /// The local date, "2026-11-13".
    pub date: String,
}

/// What the desktop screens need from the platform, beyond HTTP.
pub trait DesktopHost: Backend {
    /// "CraftCloud on Laptop": shown on the approval page and in the device list.
    fn client_name(&self) -> String;
    /// This computer's own name ("Laptop"), the default device name in conflict copies.
    fn computer_name(&self) -> String;
    /// The suggested local folder, `~/CraftCloud`.
    fn default_folder(&self) -> String;
    /// Saves the settings and puts the tokens in the keychain.
    fn save_session(&mut self, settings: &ClientSettings, tokens: &Tokens) -> Result<(), String>;
    /// Starts (or restarts) syncing with these settings.
    fn start_sync(&mut self, plan: SyncPlan, tokens: Tokens);
    fn progress(&self) -> SyncProgress;
    /// The newest tokens: the sync refreshes them, so the ones from the sign-in run out.
    fn fresh_tokens(&self) -> Option<Tokens>;
    /// Runs a sync cycle now instead of at the next interval.
    fn sync_now(&mut self);
    /// Carries out deletions that were paused because there were so many.
    fn confirm_deletes(&mut self);
    /// Brings back the files whose deletion was paused, instead of deleting them.
    fn discard_deletes(&mut self);
    /// The sync folder is gone and the person chose to start over: makes it again, empty, and
    /// syncs (everything downloads). The sync never does this on its own.
    fn recreate_folder(&mut self);
    /// Stops (`true`) or resumes (`false`) syncing.
    fn pause(&mut self, paused: bool);
    /// Saves new folder choices and syncs those from now on.
    fn change_folders(&mut self, settings: &ClientSettings) -> Result<(), String>;
    /// Saves choices that don't change what syncs (device name, appearance).
    fn save_prefs(&mut self, settings: &ClientSettings) -> Result<(), String>;
    /// Settles a conflict copy.
    fn resolve(&mut self, conflict: &ConflictCopy, keep: Keep);
    /// Size and time of a file in the local folder, by cloud path.
    fn local_file(&self, path: &str) -> Option<FileFacts>;
    fn starts_at_login(&self) -> bool;
    fn set_start_at_login(&mut self, on: bool) -> Result<(), String>;
    /// What went wrong with a change of start at login that finished later (the Flatpak asks the
    /// desktop, which may ask the person first), once.
    fn start_at_login_problem(&mut self) -> Option<String> {
        None
    }
    fn open_folder(&mut self, path: &str);
    /// Opens `url` in the system browser, as [`Backend::open_url`], and says whether that
    /// worked, so the sign-in can tell the person to open the address themselves.
    fn open_browser(&mut self, url: &str) -> bool {
        self.open_url(url);
        true
    }
    /// Opens the local copy of a synced file (cloud path) with its app.
    fn open_file(&mut self, path: &str);
    fn clock(&self) -> WallClock;
    /// Forgets the tokens and the server (the files stay on disk).
    fn sign_out(&mut self);
    /// Ends the client (the window and the tray).
    fn quit(&mut self);
    /// This computer's time zone, for the times the window says (Settings › Server's last check).
    /// UTC where the host can't tell.
    fn time_zone(&self) -> jiff::tz::TimeZone {
        jiff::tz::TimeZone::UTC
    }
    /// A newer CraftCloud release, when the update check (Settings › Check for updates) found one.
    fn new_version(&self) -> Option<NewVersion> {
        None
    }

    // --- Other kinds of server (docs/WEBDAV-STORAGE.md § 11). Every default does nothing, so a
    // host without them (and a build without the opt-in) shows nothing new. ---

    /// Whether other kinds of server are switched on (the opt-in of § 16). `false`: the window
    /// draws nothing of them and never asks.
    fn other_servers(&self) -> bool {
        false
    }
    /// Starts `ask` on a thread of its own and returns at once; whatever was under way is given
    /// up. The answers come through [`DesktopHost::news`].
    fn ask(&mut self, _ask: Ask) {}
    /// What the job under way has to say since the last look.
    fn news(&mut self) -> Vec<News> {
        Vec::new()
    }
    /// Gives up the job under way: it keeps nothing and says nothing more.
    fn cancel_ask(&mut self) {}
    /// The check on connect last run or read, for the panels and Settings › Server.
    fn server_check(&self) -> Option<StoredCheck> {
        None
    }
    /// Saves these settings (their sign-in is in the keychain already) and syncs another kind of
    /// server with them. `first`: the folder was chosen just now, so it is made.
    fn start_other(&mut self, _settings: &ClientSettings, _first: bool) -> Result<(), String> {
        Err("this client can't sync with this kind of server".into())
    }
}

/// How often the window looks for answers while a request is in flight.
const BUSY_TICK: std::time::Duration = std::time::Duration::from_millis(250);
/// How often an idle window repaints: what it shows changes only with time ("Synced 2 min ago",
/// today's and yesterday's activity). Every full pass costs a frame, which software renderers
/// draw on the CPU (#3).
const IDLE_TICK: std::time::Duration = std::time::Duration::from_secs(60);

/// Shown after SIGN OUT when the server couldn't be told.
const LOGOUT_NOTE: &str = "Signed out on this computer. The server couldn't be told, so the sign-in may still be active there until it runs out.";

#[derive(Clone, Debug, PartialEq, Eq)]
enum Key {
    Config,
    Authorize,
    Poll,
    ListRoot,
    Me,
    /// New tokens for a saved sign-in whose access token ran out before the folders were chosen.
    Refresh,
    /// Settings' SIGN OUT ends the sign-in on the server too.
    Logout,
    /// The logout found the access token run out: new tokens, to send it once more with.
    LogoutRefresh,
    /// The logout again, with the new tokens.
    LogoutAgain,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Activity,
    Folders,
}

/// A sheet over the main window.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Overlay {
    Settings,
    /// The conflict copy being decided.
    Conflict(String),
}

/// The folder choice, on the Choose sheet and the Folders tab: cloud folders with their ticks,
/// and the files at the top level.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Choice {
    folders: Vec<(String, bool)>,
    root_files: bool,
}

impl Choice {
    /// The folders switched off (what [`ClientSettings::excluded`] keeps).
    fn unchosen(&self) -> Vec<String> {
        let mut off: Vec<String> = self.folders.iter().filter(|(_, on)| !*on).map(|(n, _)| n.clone()).collect();
        off.sort();
        off
    }

    /// Whether this choice differs from what syncs now.
    fn differs_from(&self, s: &ClientSettings) -> bool {
        let mut excluded = s.excluded.clone();
        excluded.sort();
        s.needs_migration() || self.unchosen() != excluded || self.root_files != s.sync_root_files
    }

    /// The settings with this choice.
    fn apply_to(&self, s: &ClientSettings) -> ClientSettings {
        ClientSettings { excluded: self.unchosen(), folders: Vec::new(), sync_root_files: self.root_files, ..s.clone() }
    }
}

enum Screen {
    /// Signed in before: waiting for the sign-in to come out of the system keychain, which can
    /// take a while (a locked keychain asks to be unlocked).
    Keychain,
    Connect(ConnectScreen),
    Browser {
        start: DeviceStart,
        interval: f64,
        next_poll: f64,
        until: f64,
        /// Whether the system browser opened (`false`: the sheet asks the person to open the address).
        opened: bool,
    },
    /// Step 3: what to sync, and where.
    Choose {
        choice: Choice,
        local: String,
        /// The local folder is being typed in.
        changing: bool,
    },
    /// Another kind of server, between the address and the folders: what was found, the picker,
    /// a form, its browser sign-in, the check and its panels ([`Flow::stage`] says which).
    Server,
    Main(Tab),
}

/// What is typed into the forms for other kinds of server.
#[derive(Default)]
struct ServerForm {
    /// The server's address, as on the Connect sheet (the picker shows it again).
    server: String,
    /// The WebDAV address ("Other WebDAV server" only).
    address: String,
    user: String,
    /// An app or WebDAV password: handed to the host on CONTINUE and cleared as soon as the
    /// sign-in is kept.
    secret: String,
    /// The first field took the focus when the form opened.
    focused: bool,
}

pub struct DesktopApp<H: DesktopHost> {
    pub host: H,
    screen: Screen,
    overlay: Option<Overlay>,
    server: Option<ServerUrl>,
    tokens: Option<Tokens>,
    settings: ClientSettings,
    net: Net<Key>,
    /// The theme is installed on the context that draws (set on the first frame).
    themed: Option<egui::Context>,
    /// The appearance last given to the context.
    applied: Option<Appearance>,
    /// The colour theme last given to the context (its id; empty for CraftCloud's own look).
    applied_theme: Option<String>,
    error: Option<String>,
    /// Something to know that isn't an error (after signing out: the server couldn't be told).
    note: Option<String>,
    /// The refresh token a logout under way may need to renew its access token once.
    logout_refresh: Option<String>,
    /// The Folders tab's edit, once the cloud folders are listed.
    editing: Option<Choice>,
    /// The Folders tab's order.
    sort: folders::Sort,
    /// Who is signed in (asked once the main window shows).
    me: Option<Me>,
    /// When to ask who is signed in again after a failed answer ([`Backend::now`] seconds), and how
    /// long the next failure waits: without it an offline window asked again on every frame.
    me_retry: f64,
    me_wait: f64,
    /// "This device" in Settings, as typed.
    device: String,
    /// The address typed without a scheme was tried with https://; this is the http:// one to
    /// try when that doesn't answer as CraftCloud.
    http_fallback: Option<ServerUrl>,
    /// The saved sign-in's tokens were refreshed once already (a second "expired" means it's over).
    refreshed: bool,
    /// Another kind of server: where the person is between the address and the folders.
    flow: Flow,
    form: ServerForm,
    /// Signed in to another kind of server with an app password (in the keychain; the window
    /// never holds it): the login name.
    app_user: Option<String>,
    /// The address as it was typed and first tried, which detection asks about (the http://
    /// fallback of an address typed without a scheme is CraftCloud's only).
    typed: Option<ServerUrl>,
    /// What to say when nothing known answers at the address.
    not_found: Option<String>,
    /// CraftCloud was picked by hand: the address is tried as CraftCloud's and nothing else.
    craftcloud_only: bool,
    /// The "What was checked" sheet is open.
    checked_open: bool,
    /// Settings' "Check again" runs: the step it is at.
    rechecking: Option<String>,
    /// The cloud's folders were asked of the host (another kind of server).
    listing: bool,
}

/// Seconds to wait before asking who is signed in again after the first failed answer; each
/// failure after it doubles the wait, up to [`ME_RETRY_MAX`].
const ME_RETRY_FIRST: f64 = 5.0;
const ME_RETRY_MAX: f64 = 120.0;

impl<H: DesktopHost> DesktopApp<H> {
    /// With saved settings and tokens the client goes straight to the main window and syncs.
    /// Starts with the sign-in still to come from the keychain ([`DesktopApp::keychain_answered`])
    /// when a server is saved (signed in here before, or by `craftcloud login`), and on the
    /// Connect screen otherwise.
    pub fn waiting_for_keychain(ctx: &egui::Context, host: H, settings: ClientSettings) -> Self {
        let has_server = ServerUrl::parse(&settings.server).is_ok();
        let mut app = Self::new(ctx, host, settings, None);
        if has_server {
            app.screen = Screen::Keychain;
        }
        app
    }

    /// A sign-in was saved elsewhere while this client waits for one (`craftcloud login`, which
    /// sets the server in the settings and puts the tokens in the keychain): `true` when it takes
    /// it, with these settings read afresh; the host then reads the keychain and answers
    /// [`DesktopApp::keychain_answered`]. A client that is signed in, or choosing its folders,
    /// carries on as it is.
    pub fn signed_in_elsewhere(&mut self, settings: ClientSettings) -> bool {
        if !matches!(self.screen, Screen::Connect(_) | Screen::Browser { .. }) {
            return false;
        }
        let Ok(server) = ServerUrl::parse(&settings.server) else { return false };
        // The sign-in started here is dropped: its answers are no longer awaited.
        self.net = Net::default();
        self.me_asked_afresh();
        self.server = Some(server);
        self.settings = settings;
        self.error = None;
        self.screen = Screen::Keychain;
        true
    }

    /// Whether the sign-in is still to come from the keychain.
    pub fn wants_keychain(&self) -> bool {
        matches!(self.screen, Screen::Keychain)
    }

    /// The keychain's answer: start syncing with the saved sign-in, or ask to connect again.
    pub fn keychain_answered(&mut self, tokens: Option<Tokens>) {
        if !self.wants_keychain() {
            return;
        }
        self.refreshed = false;
        match tokens {
            Some(t) if self.settings.local_folder.is_empty() => {
                // Signed in by `craftcloud login`, no folder chosen yet: on to step 3, once the
                // cloud's folders are listed with this sign-in (which also shows it still works).
                self.tokens = Some(t);
                self.list_for_choosing();
            }
            Some(t) => {
                self.host.start_sync(SyncPlan::from(&self.settings), t.clone());
                self.tokens = Some(t);
                self.screen = Screen::Main(Tab::Activity);
            }
            None => {
                // Only a server saved (it was typed, or the client signed out): nothing was lost.
                if !self.settings.local_folder.is_empty() {
                    self.error = Some("The saved sign-in isn't in the keychain any more. Connect again.".into());
                }
                self.screen = Screen::Connect(ConnectScreen::new(self.settings.server.clone()));
            }
        }
    }

    /// Lists the cloud's top folders for the Choose sheet, and asks who is signed in.
    fn list_for_choosing(&mut self) {
        let (Some(tokens), Some(server)) = (&self.tokens, &self.server) else { return };
        let (list, me) = (tokens.authorize(dav::list(server, "")), tokens.authorize(auth::me(server)));
        self.net.send(&mut self.host, Key::ListRoot, list);
        self.net.send(&mut self.host, Key::Me, me);
    }

    /// The saved sign-in couldn't be used: back to the Connect sheet, saying why.
    fn saved_sign_in_failed(&mut self, why: String) {
        self.tokens = None;
        self.error = Some(why);
        self.screen = Screen::Connect(ConnectScreen::new(self.settings.server.clone()));
    }

    /// The saved settings name a kind of server this build (or this desktop client) won't sync
    /// with (docs/WEBDAV-STORAGE.md § 16): nothing syncs, no sign-in is read, and the window
    /// opens on the Connect sheet with `why`. The host decides this; the window only says it.
    pub fn refuse(&mut self, why: String) {
        self.net = Net::default();
        self.saved_sign_in_failed(why);
    }

    pub fn new(ctx: &egui::Context, mut host: H, settings: ClientSettings, tokens: Option<Tokens>) -> Self {
        crate::theme::install(ctx);
        let server = ServerUrl::parse(&settings.server).ok();
        let screen = match (&server, &tokens) {
            (Some(_), Some(t)) if !settings.local_folder.is_empty() => {
                host.start_sync(SyncPlan::from(&settings), t.clone());
                Screen::Main(Tab::Activity)
            }
            _ => Screen::Connect(ConnectScreen::new(settings.server.clone())),
        };
        let device = if settings.device_name.is_empty() { host.computer_name() } else { settings.device_name.clone() };
        Self {
            host,
            screen,
            overlay: None,
            server,
            tokens,
            settings,
            net: Net::default(),
            themed: None,
            applied: None,
            applied_theme: None,
            error: None,
            note: None,
            logout_refresh: None,
            editing: None,
            sort: folders::Sort::Name,
            me: None,
            me_retry: 0.0,
            me_wait: ME_RETRY_FIRST,
            device,
            http_fallback: None,
            refreshed: false,
            flow: Flow::default(),
            form: ServerForm::default(),
            app_user: None,
            typed: None,
            not_found: None,
            craftcloud_only: false,
            checked_open: false,
            rechecking: None,
            listing: false,
        }
    }

    /// The keychain's answer for another kind of server: the login name of the app password
    /// saved there, or none. With a folder chosen the sync starts; without one (signed in by
    /// `craftcloud login`) the server is checked first, then the folders are chosen.
    pub fn keychain_answered_other(&mut self, user: Option<String>) {
        if !self.wants_keychain() {
            return;
        }
        let Some(user) = user else {
            self.keychain_answered(None);
            return;
        };
        self.app_user = Some(user);
        self.flow = Flow::default();
        if self.settings.local_folder.is_empty() {
            let effect = self.flow.on(Event::Resume);
            self.apply(effect);
        } else {
            match self.host.start_other(&self.settings.clone(), false) {
                Ok(()) => self.screen = Screen::Main(Tab::Activity),
                Err(e) => self.saved_sign_in_failed(e),
            }
        }
    }

    /// The saved choices (server, local folder, folders).
    pub fn settings(&self) -> &ClientSettings {
        &self.settings
    }

    /// Opens the Settings sheet (the tray's "Settings…").
    pub fn show_settings(&mut self) {
        if matches!(self.screen, Screen::Main(_)) {
            self.overlay = Some(Overlay::Settings);
        }
    }

    pub fn ui(&mut self, ui: &mut Ui) {
        // The craft-ui runtime takes Escape window-wide; CraftCloud's sheets and menus read it from egui.
        #[cfg(not(target_arch = "wasm32"))]
        crate::framework::return_window_escape(ui.ctx());
        if self.themed.as_ref() != Some(ui.ctx()) {
            crate::theme::install(ui.ctx());
            self.themed = Some(ui.ctx().clone());
            self.applied = None;
            self.applied_theme = None;
        }
        // Only when it changes: CraftCloud's own look reads no theme file, and a colour theme is
        // parsed and derived once, in memory (well under a millisecond per variant).
        if self.applied_theme.as_deref() != Some(self.settings.theme.as_str()) {
            crate::theme::set_palette(ui.ctx(), crate::themes::Palette::for_id(&self.settings.theme));
            self.applied_theme = Some(self.settings.theme.clone());
        }
        if self.applied != Some(self.settings.appearance) {
            ui.ctx().set_theme(match self.settings.appearance {
                Appearance::System => egui::ThemePreference::System,
                Appearance::Dark => egui::ThemePreference::Dark,
                Appearance::Light => egui::ThemePreference::Light,
            });
            self.applied = Some(self.settings.appearance);
        }
        let mut answers = self.host.poll();
        for (key, result) in self.net.receive(&mut answers) {
            self.on_answer(key, result);
        }
        for news in self.host.news() {
            self.on_news(news);
        }
        self.tick(ui.ctx());
        let progress = self.host.progress();
        let t = Look::get(ui.ctx());
        let full = ui.max_rect();
        ui.painter().rect_filled(full, 0.0, t.bg);
        let (header_rect, middle, footer_rect) = chrome::page_rects(full);

        let tab = match self.screen {
            Screen::Main(tab) => Some(tab),
            _ => None,
        };
        let nav: Vec<(&str, bool)> = match tab {
            Some(tab) => vec![
                ("Activity", tab == Tab::Activity && self.overlay.is_none()),
                ("Folders", tab == Tab::Folders && self.overlay.is_none()),
                ("Settings", self.overlay == Some(Overlay::Settings)),
            ],
            None => Vec::new(),
        };
        let (status, dot) = self.header_status(&progress, &t);
        let badge = (tab.is_some() && download_only(&progress)).then_some(DOWNLOAD_ONLY);
        match desk::header(ui, header_rect, &nav, &status, dot, badge) {
            Some(0) => self.go(Tab::Activity),
            Some(1) => self.go(Tab::Folders),
            Some(2) => self.overlay = Some(Overlay::Settings),
            _ => {}
        }
        let footer = self.footer_text(&progress);
        let link = self.server.is_some().then_some("Open in browser");
        if desk::footer(ui, footer_rect, &footer, link) {
            let url = self.settings.server.clone();
            self.host.open_url(&url);
        }

        ui.scope_builder(egui::UiBuilder::new().max_rect(middle), |ui| {
            ui.set_clip_rect(middle);
            if let Some(tab) = tab {
                let content = middle.shrink(chrome::PAD);
                ui.scope_builder(egui::UiBuilder::new().max_rect(content), |ui| match tab {
                    Tab::Activity => self.activity_ui(ui, &progress),
                    Tab::Folders => self.folders_ui(ui, &progress),
                });
            }
        });
        // Sheets cover the whole window, header and footer included.
        match &self.screen {
            Screen::Keychain => signin::keychain_ui(ui, middle),
            Screen::Connect(_) => self.connect_ui(ui, full),
            Screen::Browser { .. } => self.browser_ui(ui, full),
            Screen::Choose { .. } => self.choose_ui(ui, full),
            Screen::Server => self.server_ui(ui, full),
            Screen::Main(_) => match self.overlay.clone() {
                Some(Overlay::Settings) => self.settings_ui(ui, full, &progress),
                Some(Overlay::Conflict(copy)) => self.conflict_ui(ui, full, &progress, &copy),
                None => {}
            },
        }
        if self.checked_open {
            self.checked_ui(ui, full);
        }
    }

    fn go(&mut self, tab: Tab) {
        self.overlay = None;
        if tab == Tab::Folders && self.screen != Screen::Main(Tab::Folders) {
            // Fresh from the cloud each time the tab opens.
            self.editing = None;
        }
        self.screen = Screen::Main(tab);
    }

    fn header_status(&self, p: &SyncProgress, t: &Look) -> (String, Color32) {
        match &self.screen {
            Screen::Main(_) => state_line(p, t),
            Screen::Choose { .. } => ("Signed in".into(), t.accent_ink),
            Screen::Server if self.app_user.is_some() => ("Signed in".into(), t.accent_ink),
            Screen::Keychain => ("Starting…".into(), t.muted),
            _ => ("Not connected".into(), t.faint),
        }
    }

    fn footer_text(&self, p: &SyncProgress) -> String {
        let host = self.server.as_ref().map(host_of).unwrap_or_default();
        let lead = match &self.screen {
            Screen::Main(_) => match &p.state {
                // Download only: nothing of this computer's goes up, so "synced" would say too much.
                SyncState::UpToDate if download_only(p) => match p.last_synced {
                    Some(at) => format!("Download only · checked for changes {}", ago(self.host.clock().unix - at)),
                    None => "Download only".into(),
                },
                SyncState::UpToDate => match p.last_synced {
                    Some(at) => format!("Synced {}", ago(self.host.clock().unix - at)),
                    None => "Synced".into(),
                },
                s if s.is_busy() => "Syncing".into(),
                SyncState::Paused => "Paused".into(),
                SyncState::Offline(_) => "Offline".into(),
                SyncState::SignedOut => "Signed out".into(),
                _ => "Waiting".into(),
            },
            Screen::Choose { .. } => {
                let who = self.user_name().map(|u| format!(" as {u}")).unwrap_or_default();
                format!("Signed in{who}")
            }
            Screen::Server if self.app_user.is_some() => {
                let who = self.user_name().map(|u| format!(" as {u}")).unwrap_or_default();
                format!("Signed in{who}")
            }
            Screen::Keychain => "Starting".into(),
            _ => return "Not connected".into(),
        };
        if host.is_empty() { lead } else { format!("{lead} · {host}") }
    }

    fn tick(&mut self, ctx: &egui::Context) {
        let now = self.host.now();
        if let Screen::Browser { start, next_poll, until, .. } = &self.screen {
            if now >= *until {
                self.error = Some("The sign-in code ran out. Start again.".into());
                self.screen = Screen::Connect(ConnectScreen::new(self.settings.server.clone()));
                return;
            }
            if now >= *next_poll && !self.net.is_waiting(&Key::Poll) {
                let Some(server) = self.server.as_ref() else { return self.lost_server() };
                let req = auth::device_token(server, &start.device_code);
                self.net.send(&mut self.host, Key::Poll, req);
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(500));
        }
        if matches!(self.screen, Screen::Main(_)) && self.settings.needs_migration() && self.editing.is_none() && !self.net.is_waiting(&Key::ListRoot)
        {
            self.list_root();
        }
        if matches!(self.screen, Screen::Main(_)) && self.me.is_none() && !self.net.is_waiting(&Key::Me) {
            if now < self.me_retry {
                // Waiting after a failure: one frame at the retry time is enough.
                ctx.request_repaint_after(std::time::Duration::from_millis(((self.me_retry - now).max(0.0) * 1000.0) as u64));
            } else if let Some(req) = self.authorized(auth::me) {
                self.net.send(&mut self.host, Key::Me, req);
            }
        }
        // An answer, a sync change and input each wake the window on their own (#3): a request
        // in flight is checked often, and an idle window repaints only for "Synced 2 min ago".
        if self.net.is_busy() || self.flow.is_waiting() || self.rechecking.is_some() || self.listing {
            ctx.request_repaint_after(BUSY_TICK);
        } else if matches!(self.screen, Screen::Main(_)) {
            ctx.request_repaint_after(IDLE_TICK);
        }
    }

    /// A request with the newest tokens, when signed in.
    fn authorized(&self, make: impl FnOnce(&ServerUrl) -> HttpRequest) -> Option<HttpRequest> {
        let tokens = self.host.fresh_tokens().or_else(|| self.tokens.clone())?;
        Some(tokens.authorize(make(self.server.as_ref()?)))
    }

    /// Every screen after Connect has a server, and Connect never sends; should one ever be
    /// missing, the sign-in starts again rather than stopping the client.
    fn lost_server(&mut self) {
        self.error = Some("No server is chosen. Start again.".into());
        self.screen = Screen::Connect(ConnectScreen::new(self.settings.server.clone()));
    }

    fn on_answer(&mut self, key: Key, result: NetResult) {
        if matches!(key, Key::Logout | Key::LogoutRefresh | Key::LogoutAgain) {
            self.on_logout(&key, result);
            return;
        }
        let resp = match result {
            Ok(r) => r,
            Err(e) => {
                // A failed poll is retried on the next interval; who is signed in, after a wait.
                if key == Key::Config
                    && let Some(http) = self.http_fallback.take()
                {
                    self.ask_config(http);
                } else if key == Key::Config && self.looks_for_other_kinds() {
                    self.look(e);
                } else if key == Key::Me {
                    self.me = None;
                    self.me_failed();
                } else if self.wants_keychain() && matches!(key, Key::ListRoot | Key::Refresh) {
                    self.saved_sign_in_failed(e);
                } else if key != Key::Poll {
                    self.error = Some(e);
                }
                return;
            }
        };
        match key {
            Key::Config => {
                if craftcloud_core::RuntimeConfig::from_json(&resp.body).is_ok() && resp.is_success() {
                    self.http_fallback = None;
                    let Some(server) = self.server.as_ref() else { return self.lost_server() };
                    let req = auth::device_authorize(server, &self.host.client_name());
                    self.net.send(&mut self.host, Key::Authorize, req);
                } else if let Some(http) = self.http_fallback.take() {
                    self.ask_config(http);
                } else if self.looks_for_other_kinds() {
                    self.look(NOT_CRAFTCLOUD.into());
                } else {
                    self.error = Some(NOT_CRAFTCLOUD.into());
                }
            }
            Key::Authorize => match auth::parse_device_authorize(&resp) {
                Ok(start) => {
                    let now = self.host.now();
                    let opened = self.host.open_browser(start.browser_url());
                    let interval = start.interval.max(1) as f64;
                    let until = now + start.expires_in as f64;
                    self.screen = Screen::Browser { start, interval, next_poll: now + interval, until, opened };
                }
                Err(e) => self.error = Some(e.to_string()),
            },
            Key::Poll => self.on_poll(&resp),
            Key::ListRoot if self.wants_keychain() && auth::is_expired(&resp) => {
                // The access token from `craftcloud login` lasts an hour: refresh it, once.
                match (&self.tokens, &self.server) {
                    (Some(t), Some(server)) if !self.refreshed => {
                        self.refreshed = true;
                        let req = auth::refresh(server, &t.refresh_token);
                        self.net.send(&mut self.host, Key::Refresh, req);
                    }
                    _ => self.saved_sign_in_failed("The saved sign-in has run out. Connect again.".into()),
                }
            }
            Key::Refresh => match auth::parse_refresh(&resp) {
                Ok(tokens) if resp.is_success() => {
                    // The refresh token changes on use: keep the new one now. Should that fail,
                    // START SYNCING saves it again (and says so when it can't).
                    let _ = self.host.save_session(&self.settings, &tokens);
                    self.tokens = Some(tokens);
                    self.list_for_choosing();
                }
                _ => self.saved_sign_in_failed("The saved sign-in has run out. Connect again.".into()),
            },
            Key::ListRoot => match dav::parse_list(&resp) {
                Ok(entries) if matches!(self.screen, Screen::Main(_)) => self.folders_listed(top_folders(&entries)),
                Ok(entries) => {
                    let local = self.host.default_folder();
                    self.screen = Screen::Choose { choice: Choice { folders: top_folders(&entries), root_files: true }, local, changing: false };
                }
                Err(e) if self.wants_keychain() => self.saved_sign_in_failed(e.to_string()),
                Err(e) => self.error = Some(e.to_string()),
            },
            // Kept even when it fails (`None` asks again, after a wait): nothing else needs it.
            Key::Me => {
                self.me = auth::parse_me(&resp).ok().flatten().or_else(|| self.me.take());
                if self.me.is_some() {
                    self.me_asked_afresh();
                } else {
                    self.me_failed();
                }
            }
            Key::Logout | Key::LogoutRefresh | Key::LogoutAgain => {}
        }
    }

    /// The cloud's top-level folders came, for the Folders tab: tick what syncs now.
    fn folders_listed(&mut self, mut folders: Vec<(String, bool)>) {
        // 0.1.0 kept a list of the folders that sync: turn it into the excluded ones.
        let names: Vec<String> = folders.iter().map(|(n, _)| n.clone()).collect();
        if let Some(next) = self.settings.migrate(&names) {
            match self.host.change_folders(&next) {
                Ok(()) => self.settings = next,
                Err(e) => self.error = Some(format!("Couldn't save: {e}")),
            }
        }
        for (name, on) in &mut folders {
            *on = craftcloud_core::sync::in_plan(&SyncPlan::from(&self.settings), name, true);
        }
        self.editing = Some(Choice { folders, root_files: self.settings.sync_root_files });
    }

    /// The server's answers to ending the sign-in there. It is over here already; when the server
    /// can't be told, a note says the sign-in may still be active there.
    fn on_logout(&mut self, key: &Key, result: NetResult) {
        let ended = match (key, result) {
            (_, Err(_)) => false,
            (Key::Logout, Ok(resp)) if auth::is_expired(&resp) => {
                // The access token ran out: new tokens, and the logout again with them (it names
                // the session by its refresh token, which changes on refresh).
                if let (Some(server), Some(refresh)) = (self.server.clone(), self.logout_refresh.take()) {
                    self.net.send(&mut self.host, Key::LogoutRefresh, auth::refresh(&server, &refresh));
                    return;
                }
                false
            }
            (Key::LogoutRefresh, Ok(resp)) => match auth::parse_refresh(&resp) {
                Ok(tokens) if resp.is_success() => {
                    if let Some(server) = self.server.clone() {
                        self.net.send(&mut self.host, Key::LogoutAgain, auth::logout_device(&server, &tokens));
                        return;
                    }
                    false
                }
                // The refresh was refused: the server had already ended the sign-in. Anything
                // else (a 5xx, an answer that can't be read) leaves it unknown: the note shows.
                _ => matches!(resp.status, 401 | 403 | 404),
            },
            (_, Ok(resp)) => resp.is_success(),
        };
        self.logout_refresh = None;
        if !ended {
            self.note = Some(LOGOUT_NOTE.into());
        }
    }

    /// Who is signed in couldn't be told: ask again after a wait that doubles on every failure.
    fn me_failed(&mut self) {
        self.me_retry = self.host.now() + self.me_wait;
        self.me_wait = (self.me_wait * 2.0).min(ME_RETRY_MAX);
    }

    /// An answer came, or the sign-in changed: the next failure waits the shortest time again.
    fn me_asked_afresh(&mut self) {
        self.me_retry = 0.0;
        self.me_wait = ME_RETRY_FIRST;
    }

    fn on_poll(&mut self, resp: &craftcloud_core::http::HttpResponse) {
        let now = self.host.now();
        let Screen::Browser { interval, next_poll, .. } = &mut self.screen else { return };
        match auth::parse_device_token(resp) {
            Ok(DevicePoll::Pending) => *next_poll = now + *interval,
            Ok(DevicePoll::SlowDown) => {
                *interval += 5.0;
                *next_poll = now + *interval;
            }
            Ok(DevicePoll::Approved(tokens)) => {
                let Some(server) = self.server.as_ref() else { return self.lost_server() };
                let req = tokens.authorize(dav::list(server, ""));
                let me = tokens.authorize(auth::me(server));
                // CraftCloud's own sign-in: nothing of another kind of server stays with it.
                self.app_user = None;
                self.settings.storage = Storage::Oxicloud;
                self.settings.dav_url.clear();
                self.tokens = Some(tokens);
                self.net.send(&mut self.host, Key::ListRoot, req);
                self.net.send(&mut self.host, Key::Me, me);
            }
            Ok(DevicePoll::Denied) => {
                self.error = Some("Sign-in was denied in the browser.".into());
                self.screen = Screen::Connect(ConnectScreen::new(self.settings.server.clone()));
            }
            Ok(DevicePoll::Expired) => {
                self.error = Some("The sign-in code ran out. Start again.".into());
                self.screen = Screen::Connect(ConnectScreen::new(self.settings.server.clone()));
            }
            Err(e) => {
                self.error = Some(e.to_string());
                *next_poll = now + *interval;
            }
        }
    }

    /// Starts from the Connect sheet with this address.
    fn check_server(&mut self, url: ServerUrl) {
        // Typed without a scheme: https:// first, then http:// (a server on a LAN port).
        let typed = match &self.screen {
            Screen::Connect(c) => c.address.trim().to_owned(),
            _ => String::new(),
        };
        self.http_fallback = (!typed.contains("://") && !url.is_plain_http()).then(|| ServerUrl::parse(&format!("http://{typed}")).ok()).flatten();
        self.typed = Some(url.clone());
        self.ask_config(url);
    }

    fn ask_config(&mut self, url: ServerUrl) {
        self.error = None;
        self.note = None;
        self.settings.server = url.to_string();
        let req = HttpRequest::new(Method::Get, url.join("craftcloud/config.json"));
        self.server = Some(url);
        self.net.send(&mut self.host, Key::Config, req);
    }

    fn begin_sync(&mut self) {
        let Screen::Choose { choice, local, .. } = &self.screen else { return };
        if self.app_user.is_some() {
            // Another kind of server: its sign-in is in the keychain already.
            let mut next = choice.apply_to(&self.settings);
            next.local_folder = local.trim().to_owned();
            match self.host.start_other(&next, true) {
                Ok(()) => {
                    self.settings = next;
                    self.error = None;
                    self.screen = Screen::Main(Tab::Activity);
                }
                Err(e) => self.error = Some(format!("Couldn't start syncing: {e}")),
            }
            return;
        }
        let Some(tokens) = self.tokens.clone() else { return };
        self.settings.local_folder = local.trim().to_owned();
        self.settings = choice.apply_to(&self.settings);
        if let Err(e) = self.host.save_session(&self.settings, &tokens) {
            self.error = Some(format!("Couldn't save the sign-in: {e}"));
            return;
        }
        self.error = None;
        self.host.start_sync(SyncPlan::from(&self.settings), tokens);
        self.screen = Screen::Main(Tab::Activity);
    }

    /// Settings' SIGN OUT: signs out here and ends the sign-in on the server too. (A sign-in the
    /// server has already ended, the Activity tab's "Sign in", has nothing left to end there.)
    fn sign_out_everywhere(&mut self) {
        // The newest tokens: the sync refreshes them, and the logout names the session by them.
        let tokens = self.host.fresh_tokens().or_else(|| self.tokens.clone());
        let server = self.server.clone();
        // An app password: Nextcloud's is ended on the server by the host; any other stays valid
        // there until the person removes it, which the note says.
        let app_password = self.app_user.is_some().then_some(self.settings.storage);
        self.sign_out();
        if let Some(kind) = app_password {
            self.note = craftcloud_core::connect::signed_out_note(kind);
            return;
        }
        if let (Some(tokens), Some(server)) = (tokens, server) {
            self.note = None;
            self.logout_refresh = Some(tokens.refresh_token.clone());
            self.net.send(&mut self.host, Key::Logout, auth::logout_device(&server, &tokens));
        }
    }

    fn sign_out(&mut self) {
        self.host.cancel_ask();
        self.host.sign_out();
        self.tokens = None;
        self.app_user = None;
        self.flow = Flow::default();
        self.form = ServerForm::default();
        self.checked_open = false;
        self.rechecking = None;
        self.listing = false;
        self.me = None;
        self.me_asked_afresh();
        self.overlay = None;
        self.editing = None;
        self.settings = self.settings.after_sign_out();
        self.screen = Screen::Connect(ConnectScreen::new(self.settings.server.clone()));
    }

    /// Asks the cloud for its top-level folders (the Folders tab), once.
    fn list_root(&mut self) {
        if self.app_user.is_some() {
            if !std::mem::replace(&mut self.listing, true) {
                self.error = None;
                self.host.ask(Ask::Folders);
            }
            return;
        }
        if self.net.is_waiting(&Key::ListRoot) {
            return;
        }
        if let Some(req) = self.authorized(|s| dav::list(s, "")) {
            self.error = None;
            self.net.send(&mut self.host, Key::ListRoot, req);
        }
    }
}

impl PartialEq for Screen {
    fn eq(&self, other: &Self) -> bool {
        matches!((self, other), (Screen::Main(a), Screen::Main(b)) if a == b)
    }
}

/// The folders at the top of a root listing (not CraftCloud's own).
fn top_folders(entries: &[Entry]) -> Vec<(String, bool)> {
    entries
        .iter()
        .filter(|e| e.is_folder && !e.path.is_empty() && !e.path.contains('/') && !dav::is_craftcloud_internal(&e.path))
        .map(|e| (e.path.clone(), true))
        .collect()
}

/// `cloud.example.org` for `https://cloud.example.org/`.
fn host_of(url: &ServerUrl) -> String {
    let s = url.as_str();
    let s = s.split_once("://").map_or(s, |(_, rest)| rest);
    s.trim_end_matches('/').to_owned()
}

/// "just now", "2 min ago", "3 h ago", "2 days ago".
fn ago(seconds: i64) -> String {
    match seconds.max(0) {
        0..60 => "just now".into(),
        s @ 60..3_600 => format!("{} min ago", s / 60),
        s @ 3_600..86_400 => format!("{} h ago", s / 3_600),
        s => match s / 86_400 {
            1 => "a day ago".into(),
            d => format!("{d} days ago"),
        },
    }
}

/// What the header's badge and the tray's words say under download only.
const DOWNLOAD_ONLY: &str = "Download only";
/// What the Connect sheet says to an address that answers as nothing this client knows.
const NOT_CRAFTCLOUD: &str = "That address answers, but it isn't a CraftCloud server.";

/// The sync state in a few words, for the tray: the OS draws its menu, so there download only is
/// said in words after the state ("Up to date · Download only").
pub fn status_text(p: &SyncProgress) -> String {
    let words = state_line(p, &Look::DARK).0;
    if download_only(p) { format!("{words} · {DOWNLOAD_ONLY}") } else { words }
}

/// Whether the sync is download only and running (docs/WEBDAV-STORAGE.md § 11): then the header
/// shows the badge beside the state, and the tray the words, so nobody takes it for a two-way sync.
fn download_only(p: &SyncProgress) -> bool {
    p.mode == Some(Mode::DownloadOnly) && !matches!(p.state, SyncState::Idle | SyncState::SignedOut | SyncState::Failed(_) | SyncState::FolderMissing)
}

/// The header's status cell: a few words and the dot's colour (design frame `v2-desktop-states`).
fn state_line(p: &SyncProgress, t: &Look) -> (String, Color32) {
    let conflicts = p.conflicts.len();
    match &p.state {
        SyncState::Idle => ("Starting…".into(), t.muted),
        SyncState::Scanning => ("Checking…".into(), t.accent_ink),
        SyncState::Downloading if p.files_total == 0 => ("Checking…".into(), t.accent_ink),
        SyncState::Downloading => (format!("Syncing {} of {}", (p.files_done + 1).min(p.files_total), p.files_total), t.accent_ink),
        SyncState::UpToDate if p.stuck_move().is_some() => ("A folder move is waiting".into(), t.warn),
        SyncState::UpToDate if !p.no_room.is_empty() => (format!("{} not synced", p.no_room.len() + p.not_synced.len()), t.warn),
        SyncState::UpToDate if !p.not_synced.is_empty() => (format!("Up to date · {} not synced", p.not_synced.len()), t.warn),
        SyncState::UpToDate if p.unsynced.values().any(|s| *s == craftcloud_core::sync::FileStatus::Error) => {
            let n = p.unsynced.values().filter(|s| **s == craftcloud_core::sync::FileStatus::Error).count();
            (format!("Up to date · {n} couldn't sync"), t.warn)
        }
        SyncState::UpToDate if conflicts == 1 => ("1 conflict".into(), t.warn),
        SyncState::UpToDate if conflicts > 1 => (format!("{conflicts} conflicts"), t.warn),
        SyncState::UpToDate => ("Up to date".into(), t.good),
        SyncState::Paused => ("Paused".into(), t.muted),
        SyncState::Offline(_) => ("Offline".into(), t.bad),
        SyncState::SignedOut => ("Signed out".into(), t.warn),
        SyncState::MassDelete { .. } => ("Waiting for you".into(), t.warn),
        SyncState::FolderMissing => ("Folder missing".into(), t.bad),
        SyncState::Failed(_) => ("Error".into(), t.bad),
    }
}

#[cfg(test)]
mod server_tests;
#[cfg(test)]
mod shots;
#[cfg(test)]
mod tests;
