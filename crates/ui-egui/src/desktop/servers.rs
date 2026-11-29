//! Another kind of server (docs/WEBDAV-STORAGE.md § 10, § 11; design frames `v2-desktop-connect-*`,
//! `v2-desktop-check-*`, `v2-desktop-settings-server`, `v2-desktop-settings-checked`): what the
//! client found at the address, the picker and its forms, the server's own browser sign-in, the
//! check on connect with its two panels, Settings › Server and the "What was checked" sheet.
//!
//! Nothing here is drawn, and nothing is asked of the host, unless the host says other kinds of
//! server are switched on ([`DesktopHost::other_servers`], the opt-in of § 16). The steps are
//! `craftcloud_core::connect::Flow`'s; the work is the host's, on threads of its own, so the
//! window keeps drawing whatever the server does.

use craftcloud_core::ServerUrl;
use craftcloud_core::connect::{self, Account, Found};
use craftcloud_core::storage::probe::checks;
use craftcloud_core::storage::{Capabilities, mode_for};
use egui::{Rect, Response, Sense, Stroke, Ui, vec2};

use super::signin::push;
use super::{Ask, DesktopApp, DesktopHost, Effect, Event, Mode, News, Screen, Secret, Stage, Storage, StoredCheck, host_of};
use crate::chrome::{self, Hero, Icon, Kind, Part, desk};
use crate::connect::ConnectScreen;
use crate::theme::Tokens as Look;

/// The link on the Connect sheet and the forms.
pub(super) const ANOTHER_KIND: &str = "Another kind of server";
const PLAIN_HTTP: &str = "A password is never sent over plain http, except to this computer.";
const CHECK_NOTE: &str =
    "The check writes only in a folder of its own on the server (.craftcloud/probe/) and removes it afterwards. It never touches your files.";
const FOUND_NOTE: &str =
    "You sign in on the server's own page in your browser. CraftCloud gets an app password made for this computer, never your account password.";

/// A text link: Small 12.5 in the accent ink, underlined.
pub(super) fn link(ui: &mut Ui, text: &str) -> Response {
    let t = Look::get(ui.ctx());
    let g = ui.painter().layout_no_wrap(text.to_owned(), egui::FontId::proportional(12.5), t.accent_ink);
    let (rect, resp) = ui.allocate_exact_size(g.size() + vec2(0.0, 4.0), Sense::click());
    let color = if resp.hovered() { t.ink_strong } else { t.accent_ink };
    let width = g.size().x;
    ui.painter().galley_with_override_text_color(rect.min, g, color);
    ui.painter().hline(rect.left()..=rect.left() + width, rect.bottom() - 1.5, Stroke::new(1.0, color));
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Link, true, text));
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn small(ui: &mut Ui, text: &str) {
    let t = Look::get(ui.ctx());
    ui.add(egui::Label::new(egui::RichText::new(text).size(12.0).color(t.muted)).wrap());
}

fn error_text(ui: &mut Ui, error: &str) {
    let t = Look::get(ui.ctx());
    ui.add(egui::Label::new(egui::RichText::new(error).size(13.0).color(t.bad)).wrap());
}

/// A badge and a line beside it ("FOUND  Nextcloud 31 at cloud.example.org").
fn badge_line(ui: &mut Ui, tag: &str, tone: egui::Color32, text: &str) {
    let t = Look::get(ui.ctx());
    ui.horizontal(|ui| {
        chrome::badge(ui, tag, tone);
        ui.add_space(4.0);
        ui.add(egui::Label::new(egui::RichText::new(text).size(13.0).color(t.ink)).truncate());
    });
}

/// The sunken box at the top of a form: the server it is for, and the way back to the picker.
/// Returns whether the link was clicked.
fn kind_box(ui: &mut Ui, text: &str) -> bool {
    let t = Look::get(ui.ctx());
    let mut clicked = false;
    egui::Frame::new().fill(t.sunken).stroke(t.hairline()).inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.set_min_height(24.0);
            chrome::hud(ui, "Server", t.muted);
            ui.add_space(6.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                clicked = link(ui, ANOTHER_KIND).clicked();
                ui.add_space(8.0);
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(egui::Label::new(egui::RichText::new(text).size(14.0).color(t.ink_strong)).truncate());
                });
            });
        });
    });
    clicked
}

/// One row of the picker: a check when chosen, the kind, FOUND on the kind the client detected,
/// and how one signs in to it. Returns whether it was clicked.
fn kind_row(ui: &mut Ui, kind: Storage, chosen: bool, found: bool, last: bool) -> bool {
    let t = Look::get(ui.ctx());
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), desk::ROW_H), Sense::click());
    if chosen {
        ui.painter().rect_filled(rect, 0.0, chrome::tint(t.accent, if t.dark { 0.09 } else { 0.07 }));
        ui.painter().rect_filled(Rect::from_min_size(rect.min, vec2(2.0, rect.height())), 0.0, t.accent);
    } else if resp.hovered() {
        ui.painter().rect_filled(rect, 0.0, t.sunken);
    }
    if !last {
        ui.painter().hline(rect.x_range(), rect.bottom() - 0.5, t.hairline());
    }
    let name = connect::kind_name(kind);
    let how = connect::sign_in_words(kind);
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect.shrink2(vec2(12.0, 0.0))).layout(egui::Layout::left_to_right(egui::Align::Center)), |ui| {
        let (mark, _) = ui.allocate_exact_size(vec2(14.0, 14.0), Sense::hover());
        if chosen {
            chrome::icon(ui, Icon::Check, mark.center(), t.accent_ink);
        }
        ui.add_space(6.0);
        // Not selectable: the whole row takes the click, its words included.
        ui.add(egui::Label::new(egui::RichText::new(name).size(14.0).color(if chosen { t.ink_strong } else { t.ink })).selectable(false));
        if found {
            ui.add_space(6.0);
            chrome::badge(ui, "Found", t.good);
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add(egui::Label::new(egui::RichText::new(how).size(12.0).color(t.muted)).truncate().selectable(false));
        });
    });
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, chosen, name));
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

/// "18 Nov 2026 at 11:00" from the check's own stamp (`2026-11-18T10:00:00Z`, this computer's clock
/// when it ran, in UTC), said in the time zone `zone` (the host's: this computer's own). A stamp
/// that isn't one is shown as it is.
pub(super) fn check_date(stamp: &str, zone: &jiff::tz::TimeZone) -> String {
    stamp.parse::<jiff::Timestamp>().map_or_else(|_| stamp.to_owned(), |t| t.to_zoned(zone.clone()).strftime("%-d %b %Y at %H:%M").to_string())
}

/// The mode a check allows: what its capabilities say, never its saved word alone.
fn mode_of(check: &StoredCheck) -> Mode {
    check.capabilities.as_ref().map_or(Mode::Refused, mode_for)
}

fn mode_tone(mode: Mode, t: &Look) -> egui::Color32 {
    match mode {
        Mode::TwoWay => t.good,
        Mode::DownloadOnly => t.warn,
        Mode::Refused => t.bad,
    }
}

impl<H: DesktopHost> DesktopApp<H> {
    /// The login name of whoever is signed in, whichever kind of server.
    pub(super) fn user_name(&self) -> Option<String> {
        self.me.as_ref().map(|m| m.user.username.clone()).or_else(|| self.app_user.clone())
    }

    /// Whether an address that isn't CraftCloud's is looked at for what else it is.
    pub(super) fn looks_for_other_kinds(&self) -> bool {
        self.host.other_servers() && !self.craftcloud_only && matches!(self.flow.stage(), Stage::Address)
    }

    /// The address isn't a CraftCloud server: ask the host what it is. `otherwise` is what the
    /// Connect sheet says when it is nothing this client knows.
    pub(super) fn look(&mut self, otherwise: String) {
        self.not_found = Some(otherwise);
        let effect = self.flow.on(Event::Look);
        self.apply(effect);
    }

    /// "Another kind of server" on the Connect sheet.
    pub(super) fn pick_other(&mut self, address: &str) {
        self.form.server = address.trim().to_owned();
        self.error = None;
        self.note = None;
        self.event(Event::PickOther);
    }

    pub(super) fn event(&mut self, event: Event) {
        let effect = self.flow.on(event);
        self.apply(effect);
    }

    /// What the host's job has to say.
    pub(super) fn on_news(&mut self, news: News) {
        if matches!(self.screen, Screen::Main(_)) {
            // Signed in and syncing: the Folders tab's listing, or Settings' "Check again".
            match news {
                News::Folders(Ok(names)) => {
                    self.listing = false;
                    self.folders_listed(names.into_iter().map(|n| (n, true)).collect());
                }
                News::Folders(Err(e)) => {
                    self.listing = false;
                    self.error = Some(e);
                }
                News::Checking { number, of, what } => self.rechecking = Some(format!("Step {number} of {of} · {what}")),
                News::Checked { .. } => {
                    self.rechecking = None;
                    // The engine takes the new check: it connects again with it.
                    if let Err(e) = self.host.start_other(&self.settings.clone(), false) {
                        self.error = Some(e);
                    }
                }
                News::Failed(why) => {
                    self.rechecking = None;
                    self.listing = false;
                    self.error = Some(why.words().to_owned());
                }
                News::Detected(_) | News::Browser { .. } | News::SignedIn(_) => {}
            }
            return;
        }
        self.event(Event::News(news));
    }

    /// Carries out what the flow asks for, and shows the sheet its stage has.
    pub(super) fn apply(&mut self, effect: Effect) {
        let address = self.typed.as_ref().map(ToString::to_string).unwrap_or_else(|| self.form.server.clone());
        match effect {
            Effect::None => {}
            Effect::Detect => self.host.ask(Ask::Detect { address }),
            Effect::CraftCloud => match ServerUrl::parse(&self.form.server) {
                Ok(url) => {
                    self.craftcloud_only = true;
                    self.screen = Screen::Connect(ConnectScreen::new(self.form.server.clone()));
                    self.http_fallback = None;
                    self.typed = Some(url.clone());
                    self.ask_config(url);
                }
                Err(e) => self.error = Some(e.to_string()),
            },
            Effect::Browser(kind) => {
                self.error = None;
                self.host.ask(Ask::Browser { kind, address });
            }
            Effect::Password(kind) => {
                self.error = None;
                let address = if kind == Storage::Webdav { self.form.address.trim().to_owned() } else { address };
                let (user, secret) = (self.form.user.trim().to_owned(), Secret(self.form.secret.clone()));
                self.host.ask(Ask::Password { kind, address, user, secret });
            }
            Effect::Recheck => {
                self.error = None;
                self.host.ask(Ask::Recheck);
            }
            Effect::Cancel => self.host.cancel_ask(),
            Effect::Forget(why) => {
                let server = self.form.server.clone();
                self.sign_out();
                if let Screen::Connect(c) = &mut self.screen
                    && !server.is_empty()
                {
                    c.address = server;
                }
                self.error = why.map(|w| w.words().to_owned());
                return;
            }
            Effect::Leave(why) => {
                // A sign-in saved before (by `craftcloud login`) stays in the keychain and on the
                // server; the window lets go of its copy and asks for the address.
                self.host.cancel_ask();
                self.app_user = None;
                self.settings.storage = Storage::Oxicloud;
                self.settings.dav_url.clear();
                self.screen = Screen::Connect(ConnectScreen::new(self.settings.server.clone()));
                self.error = why.map(|w| w.words().to_owned());
                return;
            }
            Effect::Keep(account) => self.keep(account),
            Effect::Choose(folders) => {
                let local = self.host.default_folder();
                let choice = super::Choice { folders: folders.into_iter().map(|n| (n, true)).collect(), root_files: true };
                self.error = None;
                self.screen = Screen::Choose { choice, local, changing: false };
                return;
            }
            Effect::Say(why) => self.error = Some(why.words().to_owned()),
            Effect::NotFound => self.error = Some(self.not_found.take().unwrap_or_else(|| super::NOT_CRAFTCLOUD.into())),
        }
        match self.flow.stage() {
            Stage::Address | Stage::Looking => {
                if !matches!(self.screen, Screen::Connect(_)) {
                    let address = if self.form.server.is_empty() { self.settings.server.clone() } else { self.form.server.clone() };
                    self.screen = Screen::Connect(ConnectScreen::new(address));
                }
            }
            Stage::Folders => {}
            _ => {
                if let Screen::Connect(c) = &self.screen {
                    self.form.server = c.address.trim().to_owned();
                }
                self.screen = Screen::Server;
            }
        }
    }

    /// Signed in: the settings name the server and its kind from now on (the password is in the
    /// keychain; the form forgets it).
    fn keep(&mut self, account: Account) {
        self.form.secret.clear();
        self.settings.server = account.server.clone();
        self.settings.storage = account.kind;
        self.settings.dav_url = account.dav_url;
        self.server = ServerUrl::parse(&account.server).ok();
        self.app_user = Some(account.user);
        self.tokens = None;
        if let Err(e) = self.host.save_prefs(&self.settings) {
            self.error = Some(format!("Couldn't save: {e}"));
        }
    }

    /// The host named in the address field, for "… at cloud.example.org".
    fn typed_host(&self) -> String {
        ServerUrl::parse(&self.form.server).map(|u| host_of(&u)).unwrap_or_else(|_| self.form.server.trim().to_owned())
    }

    /// "Nextcloud 31.0.14 at cloud.example.org" for the kind a form is for.
    fn server_words(&self, kind: Storage, found: Option<&Found>) -> String {
        if kind == Storage::Webdav {
            return connect::kind_name(kind).to_owned();
        }
        let name = found.filter(|f| f.kind == kind).map_or(connect::kind_name(kind), |f| f.name.as_str());
        let host = self.typed_host();
        if host.is_empty() { name.to_owned() } else { format!("{name} at {host}") }
    }

    /// The server as the check's panels name it, from what is saved.
    fn checked_server_words(&self, check: Option<&StoredCheck>) -> String {
        let host = self.server.as_ref().map(host_of).unwrap_or_default();
        let version = check.map(|c| c.server_version.trim()).filter(|v| !v.is_empty());
        match (self.settings.storage, version) {
            (Storage::Webdav, _) => format!("WebDAV server at {host}"),
            (kind, Some(v)) => format!("{} {v} at {host}", connect::kind_name(kind)),
            (kind, None) => format!("{} at {host}", connect::kind_name(kind)),
        }
    }

    /// The sheet for the flow's stage.
    pub(super) fn server_ui(&mut self, ui: &mut Ui, area: Rect) {
        match self.flow.stage().clone() {
            Stage::Found(found) => self.found_ui(ui, area, &found),
            Stage::Picker { found, chosen } => self.picker_ui(ui, area, found.as_ref(), chosen),
            Stage::Form { kind, found } => self.form_ui(ui, area, kind, found.as_ref(), false),
            Stage::SigningIn { kind, found } => self.form_ui(ui, area, kind, found.as_ref(), true),
            Stage::Opening { kind, .. } => self.their_browser_ui(ui, area, kind, None),
            Stage::Browser { kind, url, opened, .. } => self.their_browser_ui(ui, area, kind, Some((url, opened))),
            Stage::Checking { number, of, what } => self.checking_ui(ui, area, number, of, &what),
            Stage::DownloadOnly => self.panel_ui(ui, area, true),
            Stage::NotPossible => self.panel_ui(ui, area, false),
            Stage::Address | Stage::Looking | Stage::Folders => {}
        }
    }

    /// The Connect sheet with what was found at the address (frame `v2-desktop-connect-found`).
    fn found_ui(&mut self, ui: &mut Ui, area: Rect, found: &Found) {
        let t = Look::get(ui.ctx());
        let host = self.typed_host();
        let plain = ServerUrl::parse(&self.form.server).is_ok_and(|u| u.is_plain_http());
        let (mut go, mut other, mut edited) = (false, false, false);
        // A kind with a form (ownCloud, OpenCloud) goes on to it: step 2 is "Sign in", as on the
        // forms, and the way on is Continue with the arrow; only the browser kinds open a browser.
        let browser = connect::signs_in_in_the_browser(found.kind);
        let second = if browser { "Browser" } else { "Sign in" };
        let steps = if area.width() < 760.0 { ["", "", ""] } else { ["Server", second, "Folders"] };
        let hero = Hero { title: "Connect to CraftCloud", caption: "Step 1 of 3 · Server", keep_case: false };
        let (way_on, icon) = if browser { ("Sign in in the browser", Icon::External) } else { ("Continue", Icon::Arrow) };
        let note = if browser { Some(FOUND_NOTE.to_owned()) } else { connect::found_note(found.kind) };
        chrome::sheet(ui, area, vec2(640.0, 400.0), &hero, |ui, part| match part {
            Part::HeroRight => chrome::step_cells(ui, &steps, 0),
            Part::Body => {
                let hint = "Include http:// or https://. Your admin has it, or the web app's home page.";
                edited = chrome::field(ui, "Server address", &mut self.form.server, false, Some(hint)).changed();
                ui.add_space(10.0);
                let how = if plain { " over http:// (not encrypted)" } else { "" };
                badge_line(ui, "Found", t.good, &format!("{} at {host}{how}", found.name));
                if let Some(note) = &note {
                    ui.add_space(2.0);
                    small(ui, note);
                }
                ui.add_space(8.0);
                other = link(ui, ANOTHER_KIND).clicked();
                if let Some(e) = &self.error {
                    ui.add_space(4.0);
                    error_text(ui, e);
                }
            }
            Part::ActionsLeft => {
                if push(ui, "Quit", Kind::Secondary, None, true) {
                    self.host.quit();
                }
            }
            Part::ActionsRight => go = push(ui, way_on, Kind::Primary, Some(icon), true),
        });
        if edited {
            // Another address: what was found says nothing about it.
            self.typed = None;
            self.error = None;
            self.event(Event::Back);
        } else if other {
            self.error = None;
            self.event(Event::PickOther);
        } else if go {
            self.event(Event::Continue);
        }
    }

    /// The picker (frame `v2-desktop-connect-kind`).
    fn picker_ui(&mut self, ui: &mut Ui, area: Rect, found: Option<&Found>, chosen: Storage) {
        let t = Look::get(ui.ctx());
        let (mut go, mut back, mut pick, mut edited) = (false, false, None, false);
        let steps = if area.width() < 760.0 { ["", "", ""] } else { ["Server", "Sign in", "Folders"] };
        let hero = Hero { title: "Connect to CraftCloud", caption: "Step 1 of 3 · Server", keep_case: false };
        chrome::sheet(ui, area, vec2(640.0, 500.0), &hero, |ui, part| match part {
            Part::HeroRight => chrome::step_cells(ui, &steps, 0),
            Part::Body => {
                edited = chrome::field(ui, "Server address", &mut self.form.server, false, None).changed();
                ui.add_space(12.0);
                chrome::hud(ui, "Kind of server", t.ink);
                ui.add_space(2.0);
                egui::Frame::new().fill(t.bg).stroke(t.hairline()).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for (i, kind) in connect::KINDS.into_iter().enumerate() {
                        let is_found = found.is_some_and(|f| f.kind == kind);
                        if kind_row(ui, kind, kind == chosen, is_found, i + 1 == connect::KINDS.len()) {
                            pick = Some(kind);
                        }
                    }
                });
                if let Some(e) = &self.error {
                    ui.add_space(4.0);
                    error_text(ui, e);
                }
            }
            Part::ActionsLeft => back = push(ui, "Back", Kind::Secondary, None, true),
            Part::ActionsRight => go = push(ui, "Continue", Kind::Primary, Some(Icon::Arrow), true),
        });
        if edited {
            self.typed = None;
        }
        if let Some(kind) = pick {
            self.error = None;
            self.event(Event::Choose(kind));
        } else if back {
            self.error = None;
            self.event(Event::Back);
        } else if go {
            // Every kind but a plain WebDAV server is reached by the server's address.
            match ServerUrl::parse(&self.form.server) {
                Err(e) if chosen != Storage::Webdav => self.error = Some(e.to_string()),
                parsed => {
                    self.error = None;
                    self.typed = parsed.ok();
                    if chosen == Storage::Oxicloud {
                        self.craftcloud_only = true;
                    }
                    self.event(Event::Continue);
                }
            }
        }
    }

    /// The forms (frames `v2-desktop-connect-webdav`, `-app-password`, `-app-token`); `busy` while
    /// the sign-in is on its way.
    fn form_ui(&mut self, ui: &mut Ui, area: Rect, kind: Storage, found: Option<&Found>, busy: bool) {
        let t = Look::get(ui.ctx());
        // The secret is never the account password: the field is named for what the server makes
        // (frames `v2-desktop-connect-webdav`, `-app-password`, `-app-token`), and says where.
        let name = connect::secret_name(kind);
        let hint = match connect::secret_where(kind) {
            Some(place) => format!("Make one {place} and paste it here: an {name}, not your account password."),
            // A plain WebDAV server may offer only the account password: say so (AGENTS.md, the
            // password rule names its limit) rather than promise it is never that.
            None => "An app password if the server makes them, else its WebDAV password. Where that is your account password, CraftCloud keeps it in this computer's keychain like an app password.".to_owned(),
        };
        let mut secret_label = name.to_owned();
        secret_label[..1].make_ascii_uppercase();
        let (title, height) = match kind {
            Storage::Webdav => ("Your WebDAV server", 520.0),
            Storage::Owncloud => ("Sign in to ownCloud", 460.0),
            Storage::Opencloud => ("Sign in to OpenCloud", 460.0),
            Storage::Oxicloud | Storage::Nextcloud => ("Sign in", 460.0),
        };
        let secret_label = secret_label.as_str();
        let server = self.server_words(kind, found);
        let (mut go, mut back, mut other) = (false, false, false);
        let steps = if area.width() < 760.0 { ["", "", ""] } else { ["Server", "Sign in", "Folders"] };
        let hero = Hero { title, caption: "Step 2 of 3 · Sign in", keep_case: false };
        let ready =
            !self.form.user.trim().is_empty() && !self.form.secret.is_empty() && (kind != Storage::Webdav || !self.form.address.trim().is_empty());
        chrome::sheet(ui, area, vec2(640.0, height), &hero, |ui, part| match part {
            Part::HeroRight => chrome::step_cells(ui, &steps, 1),
            Part::Body => {
                other = kind_box(ui, &server) && !busy;
                ui.add_space(10.0);
                ui.add_enabled_ui(!busy, |ui| {
                    let first = if kind == Storage::Webdav {
                        let field = chrome::field(ui, "WebDAV address", &mut self.form.address, false, None);
                        ui.add_space(10.0);
                        chrome::field(ui, "User name", &mut self.form.user, false, None);
                        field
                    } else {
                        chrome::field(ui, "User name", &mut self.form.user, false, None)
                    };
                    if !std::mem::replace(&mut self.form.focused, true) {
                        first.request_focus();
                    }
                    ui.add_space(10.0);
                    let secret = chrome::field(ui, secret_label, &mut self.form.secret, true, None);
                    go |= secret.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                });
                ui.add_space(2.0);
                small(ui, &hint);
                small(ui, PLAIN_HTTP);
                if busy {
                    ui.add_space(8.0);
                    chrome::hud(ui, "Signing in…", t.accent_ink);
                    ui.add_space(4.0);
                    desk::busy_meter(ui);
                }
                if let Some(e) = &self.error {
                    ui.add_space(6.0);
                    error_text(ui, e);
                }
            }
            Part::ActionsLeft => {
                back = push(ui, if busy { "Cancel" } else { "Back" }, Kind::Secondary, None, true);
            }
            Part::ActionsRight => go |= push(ui, "Continue", Kind::Primary, Some(Icon::Arrow), ready && !busy),
        });
        if busy {
            if back {
                self.event(Event::Cancel);
            }
        } else if other {
            self.error = None;
            self.form.focused = false;
            self.event(Event::PickOther);
        } else if back {
            self.error = None;
            self.form.focused = false;
            self.event(Event::Back);
        } else if go && ready {
            self.event(Event::Continue);
        }
    }

    /// Waiting for the server's own browser sign-in (Nextcloud): the address to open, no code.
    fn their_browser_ui(&mut self, ui: &mut Ui, area: Rect, kind: Storage, browser: Option<(String, bool)>) {
        let t = Look::get(ui.ctx());
        let host = self.typed_host();
        let (mut cancel, mut again) = (false, false);
        let steps = if area.width() < 760.0 { ["", "", ""] } else { ["Server", "Browser", "Folders"] };
        let hero = Hero { title: "Continue in your browser", caption: "Step 2 of 3 · Sign in", keep_case: false };
        let name = connect::kind_name(kind);
        let lead = match &browser {
            Some((_, true)) => format!("We opened {host} in your browser. Sign in there and let CraftCloud in; this window carries on by itself."),
            Some((_, false)) => "Open this address in your browser, sign in, and let CraftCloud in; this window carries on by itself.".to_owned(),
            None => format!("Asking {host} for its sign-in page…"),
        };
        chrome::sheet(ui, area, vec2(640.0, 400.0), &hero, |ui, part| match part {
            Part::HeroRight => chrome::step_cells(ui, &steps, 1),
            Part::Body => {
                chrome::body(ui, &lead, 14.0);
                if let Some((url, _)) = &browser {
                    ui.add_space(10.0);
                    chrome::copy_row(ui, url);
                }
                ui.add_space(14.0);
                chrome::hud(ui, "Waiting for the browser…", t.accent_ink);
                ui.add_space(4.0);
                desk::busy_meter(ui);
                ui.add_space(10.0);
                small(ui, &format!("{name} makes an app password for this computer. CraftCloud never sees your account password."));
                if let Some(e) = &self.error {
                    error_text(ui, e);
                }
            }
            Part::ActionsLeft => cancel = push(ui, "Cancel", Kind::Secondary, None, true),
            Part::ActionsRight => {
                if let Some((_, opened)) = &browser {
                    let label = if *opened { "Open browser again" } else { "Try the browser again" };
                    again = push(ui, label, Kind::Secondary, Some(Icon::External), true);
                }
            }
        });
        if cancel {
            self.error = None;
            self.event(Event::Cancel);
        } else if again && let Some((url, _)) = browser {
            let opened = self.host.open_browser(&url);
            self.event(Event::News(News::Browser { url, opened }));
        }
    }

    /// The check on connect runs: the step it is at.
    fn checking_ui(&mut self, ui: &mut Ui, area: Rect, number: u8, of: u8, what: &str) {
        let t = Look::get(ui.ctx());
        let mut cancel = false;
        let steps = if area.width() < 760.0 { ["", "", ""] } else { ["Server", "Check", "Folders"] };
        let hero = Hero { title: "Checking the server", caption: "Step 2 of 3 · The check", keep_case: false };
        let server = self.checked_server_words(None);
        chrome::sheet(ui, area, vec2(640.0, 380.0), &hero, |ui, part| match part {
            Part::HeroRight => chrome::step_cells(ui, &steps, 1),
            Part::Body => {
                badge_line(ui, "Checking", t.muted, &server);
                ui.add_space(8.0);
                chrome::body(ui, "CraftCloud looks at what this server does with a file it is asked to leave alone, before it syncs anything.", 14.0);
                ui.add_space(12.0);
                if of > 0 {
                    chrome::hud(ui, &format!("Step {number} of {of}"), t.accent_ink);
                    ui.add_space(2.0);
                    ui.add(egui::Label::new(egui::RichText::new(what).size(13.0).color(t.ink)).truncate());
                    ui.add_space(6.0);
                    chrome::meter(ui, f32::from(number.saturating_sub(1)) / f32::from(of));
                } else {
                    chrome::hud(ui, "Starting the check…", t.accent_ink);
                    ui.add_space(6.0);
                    desk::busy_meter(ui);
                }
                ui.add_space(12.0);
                small(ui, CHECK_NOTE);
            }
            Part::ActionsLeft => cancel = push(ui, "Cancel", Kind::Secondary, None, true),
            Part::ActionsRight => {}
        });
        if cancel {
            self.event(Event::Cancel);
        }
    }

    /// The panels after the check (frames `v2-desktop-check-download-only`, `-not-possible`).
    fn panel_ui(&mut self, ui: &mut Ui, area: Rect, possible: bool) {
        let t = Look::get(ui.ctx());
        let check = self.host.server_check();
        let server = self.checked_server_words(check.as_ref());
        let words = if possible {
            connect::download_only_words(check.as_ref().and_then(|c| c.capabilities.as_ref()))
        } else {
            connect::not_possible_words(check.as_ref())
        };
        let (mut go, mut other, mut again, mut what, mut quit) = (false, false, false, false, false);
        let steps = if area.width() < 760.0 { ["", "", ""] } else { ["Server", "Check", "Folders"] };
        let hero = Hero { title: if possible { "Download only" } else { "Not possible" }, caption: "Step 2 of 3 · The check", keep_case: false };
        chrome::sheet(ui, area, vec2(640.0, 380.0), &hero, |ui, part| match part {
            Part::HeroRight => chrome::step_cells(ui, &steps, 1),
            Part::Body => {
                if possible {
                    badge_line(ui, "Download only", t.warn, &server);
                } else {
                    badge_line(ui, "Not possible", t.bad, &server);
                }
                ui.add_space(8.0);
                ui.add(egui::Label::new(egui::RichText::new(&words).size(14.0).line_height(Some(20.0)).color(t.ink)).wrap());
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    what = push(ui, "What was checked", Kind::Secondary, None, true);
                    again = push(ui, "Check again", Kind::Secondary, Some(Icon::Refresh), true);
                });
                if let Some(e) = &self.error {
                    ui.add_space(6.0);
                    error_text(ui, e);
                }
            }
            Part::ActionsLeft => {
                if possible {
                    other = push(ui, "Use another server", Kind::Secondary, None, true);
                } else {
                    quit = push(ui, "Quit", Kind::Secondary, None, true);
                }
            }
            Part::ActionsRight => {
                if possible {
                    go = push(ui, "Continue with download only", Kind::Primary, Some(Icon::Arrow), true);
                } else {
                    other = push(ui, "Use another server", Kind::Secondary, Some(Icon::Arrow), true);
                }
            }
        });
        if self.checked_open {
            return; // the sheet over this one takes the clicks
        }
        if what {
            self.checked_open = true;
        } else if again {
            self.event(Event::CheckAgain);
        } else if other {
            self.event(Event::UseAnother);
        } else if go {
            self.event(Event::Continue);
        } else if quit {
            self.host.quit();
        }
    }

    /// The check Settings › Server and the sheet show: the saved one, or for CraftCloud's own
    /// server what is known of it (nothing is measured there).
    fn shown_check(&self) -> Option<StoredCheck> {
        if self.settings.storage == Storage::Oxicloud {
            let caps = Capabilities::oxicloud();
            return Some(StoredCheck { mode: mode_for(&caps), checks: checks(&caps), capabilities: Some(caps), ..StoredCheck::default() });
        }
        self.host.server_check()
    }

    /// Settings › Server (frame `v2-desktop-settings-server`): the kind, the address, the mode,
    /// the last check, and the three buttons. Only with other kinds of server switched on.
    pub(super) fn server_panel(&mut self, ui: &mut Ui, progress: &craftcloud_core::sync::SyncProgress) {
        let t = Look::get(ui.ctx());
        let check = self.shown_check();
        let own = self.settings.storage == Storage::Oxicloud;
        let kind = match (self.settings.storage, check.as_ref().map(|c| c.server_version.trim()).filter(|v| !v.is_empty())) {
            (Storage::Webdav, _) => "WebDAV server".to_owned(),
            (kind, Some(version)) => format!("{} {version}", connect::kind_name(kind)),
            (kind, None) => connect::kind_name(kind).to_owned(),
        };
        // What the sync runs in now, where it has connected; else what the saved check allows.
        let mode = progress.mode.or_else(|| check.as_ref().map(mode_of));
        let last = match &check {
            _ if own => "Not needed: known for CraftCloud".to_owned(),
            Some(c) if !c.checked_at.is_empty() => check_date(&c.checked_at, &self.host.time_zone()),
            _ => "Not yet".to_owned(),
        };
        let rechecking = self.rechecking.clone();
        let (mut what, mut again, mut open) = (false, false, false);
        chrome::panel(ui, "Server", |ui| {
            // Rows 28 apart, as the frame has them (`v2-desktop-settings-server`): a row is as tall
            // as its words, not as a control.
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.spacing_mut().interact_size.y = 22.0;
            let key = |ui: &mut Ui, key: &str| {
                let (rect, _) = ui.allocate_exact_size(vec2(100.0, 22.0), Sense::hover());
                let g = ui.painter().layout_no_wrap(key.to_uppercase(), egui::FontId::monospace(11.0), t.muted);
                ui.painter().galley(egui::pos2(rect.left(), rect.center().y - g.size().y / 2.0), g, t.muted);
            };
            for (name, value) in [("Kind", kind.as_str()), ("Address", self.settings.server.as_str())] {
                ui.horizontal(|ui| {
                    key(ui, name);
                    ui.add(egui::Label::new(egui::RichText::new(value).size(14.0).color(t.ink_strong)).truncate());
                });
            }
            ui.horizontal(|ui| {
                key(ui, "Mode");
                match mode {
                    Some(Mode::TwoWay) => {
                        ui.label(egui::RichText::new(connect::mode_name(Mode::TwoWay)).size(14.0).color(t.ink_strong));
                    }
                    Some(mode) => chrome::badge(ui, connect::mode_name(mode), mode_tone(mode, &t)),
                    None => {
                        ui.label(egui::RichText::new("Not checked yet").size(14.0).color(t.muted));
                    }
                }
            });
            ui.horizontal(|ui| {
                key(ui, "Last check");
                ui.add(egui::Label::new(egui::RichText::new(&last).size(14.0).color(t.ink_strong)).truncate());
            });
            match mode {
                Some(Mode::DownloadOnly) => {
                    ui.add_space(2.0);
                    small(ui, &connect::download_only_words(check.as_ref().and_then(|c| c.capabilities.as_ref())));
                }
                Some(Mode::Refused) => {
                    ui.add_space(2.0);
                    small(ui, &connect::not_possible_words(check.as_ref()));
                }
                _ => {}
            }
            if let Some(step) = &rechecking {
                ui.add_space(4.0);
                chrome::hud(ui, "Checking…", t.accent_ink);
                ui.add(egui::Label::new(egui::RichText::new(step).size(12.0).color(t.muted)).truncate());
            }
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                what = push(ui, "What was checked", Kind::Secondary, None, check.is_some());
                if !own {
                    again = push(ui, "Check again", Kind::Secondary, Some(Icon::Refresh), rechecking.is_none());
                }
                open = push(ui, "Open in the browser", Kind::Secondary, Some(Icon::External), true);
            });
        });
        if what {
            self.checked_open = true;
        }
        if again {
            self.error = None;
            self.rechecking = Some("Starting the check…".into());
            self.host.ask(Ask::Recheck);
        }
        if open {
            let url = self.settings.server.clone();
            self.host.open_url(&url);
        }
    }

    /// "What was checked" (frame `v2-desktop-settings-checked`): each check and what the server
    /// did, in the words of `core::storage::probe::checks`. A server that was refused has no
    /// such table: its sheet shows the reason and the steps that ran.
    pub(super) fn checked_ui(&mut self, ui: &mut Ui, area: Rect) {
        let t = Look::get(ui.ctx());
        let check = self.shown_check().unwrap_or_default();
        let own = self.settings.storage == Storage::Oxicloud;
        let mode = mode_of(&check);
        let host = self.server.as_ref().map(host_of).unwrap_or_default();
        let kind = match (self.settings.storage, check.server_version.trim()) {
            (Storage::Webdav, _) => "WebDAV server".to_owned(),
            (kind, "") => connect::kind_name(kind).to_owned(),
            (kind, version) => format!("{} {version}", connect::kind_name(kind)),
        };
        let caption = format!("{kind} · {host}");
        let when = if own {
            "Known for CraftCloud's own server".to_owned()
        } else {
            format!("Checked {}", check_date(&check.checked_at, &self.host.time_zone()))
        };
        let count = if check.checks.is_empty() { format!("{} steps", check.steps.len()) } else { format!("{} checks", check.checks.len()) };
        let mode_words = format!("Mode: {}", connect::mode_name(mode).to_lowercase());
        let busy = matches!(self.flow.stage(), Stage::Checking { .. }) || self.rechecking.is_some();
        let (mut done, mut again) = (false, false);
        let hero = Hero { title: "What was checked", caption: &caption, keep_case: false };
        let size = vec2(area.width() - 64.0, area.height() - 48.0);
        chrome::sheet(ui, area, size, &hero, |ui, part| match part {
            Part::HeroRight => chrome::badge(ui, connect::mode_name(mode), mode_tone(mode, &t)),
            Part::Body => {
                chrome::meta(ui, &[&when, &count, &mode_words]);
                ui.add_space(4.0);
                small(
                    ui,
                    if own { "CraftCloud's own server isn't measured: what it does is known, and recorded with every release." } else { CHECK_NOTE },
                );
                if mode == Mode::Refused {
                    ui.add_space(8.0);
                    ui.add(egui::Label::new(egui::RichText::new(connect::not_possible_words(Some(&check))).size(14.0).color(t.ink)).wrap());
                }
                ui.add_space(10.0);
                // Refused: the steps that ran, the last one being where it stopped.
                let rows: Vec<(String, String, bool)> = if check.checks.is_empty() {
                    check.steps.iter().map(|s| (format!("{}. {}", s.number, s.what), s.result.clone(), s.ok)).collect()
                } else {
                    check.checks.iter().map(|c| (c.check.clone(), c.result.clone(), true)).collect()
                };
                let name_w = (ui.available_width() * 0.44).clamp(180.0, 352.0);
                desk::list_frame(ui, |ui| {
                    desk::table_head(ui, &[(if check.checks.is_empty() { "Step" } else { "Check" }, name_w), ("What the server did", 0.0)]);
                    if rows.is_empty() {
                        desk::row(ui, 32.0, true, Sense::hover(), |ui| {
                            ui.label(egui::RichText::new("Nothing was checked yet.").size(13.0).color(t.muted));
                        });
                    }
                    for (i, (name, result, ok)) in rows.iter().enumerate() {
                        desk::row(ui, 32.0, i + 1 == rows.len(), Sense::hover(), |ui| {
                            ui.spacing_mut().item_spacing.x = 0.0;
                            ui.allocate_ui_with_layout(vec2(name_w, 32.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                ui.set_width(name_w);
                                ui.add(egui::Label::new(egui::RichText::new(name).size(13.0).color(t.ink)).truncate());
                            });
                            let tone = if *ok { t.muted } else { t.bad };
                            ui.add(egui::Label::new(egui::RichText::new(result).size(12.0).color(tone)).truncate()).on_hover_text(result);
                        });
                    }
                });
            }
            Part::ActionsLeft => {
                if !own {
                    again = push(ui, "Check again", Kind::Secondary, Some(Icon::Refresh), !busy);
                }
            }
            Part::ActionsRight => done = push(ui, "Done", Kind::Primary, Some(Icon::Check), true),
        });
        if done {
            self.checked_open = false;
        } else if again {
            self.checked_open = false;
            if matches!(self.screen, Screen::Main(_)) {
                self.error = None;
                self.rechecking = Some("Starting the check…".into());
                self.host.ask(Ask::Recheck);
            } else {
                self.event(Event::CheckAgain);
            }
        }
    }
}
