//! Choosing a server in the desktop client (docs/WEBDAV-STORAGE.md § 10, § 11): what the window
//! asks the platform to do ([`Ask`]), what comes back ([`News`]), and the steps between the address
//! and the folder choice as a state machine with no I/O ([`Flow`]). The platform does the work on
//! threads of its own (`craftcloud_native::connect`); the window only draws [`Flow::stage`].
//!
//! Detection only suggests a kind of server. What a server allows is measured by the check on
//! connect, and the words for its outcome are here too ([`download_only_words`],
//! [`not_possible_words`]), so the window and its tests share them.

use crate::storage::probe::StoredCheck;
use crate::storage::{Capabilities, Guard, Mode, Versions, mode_for};
use crate::sync::Storage;

/// The kinds of server the picker offers, in its order (frame `v2-desktop-connect-kind`): every
/// kind this build syncs with, so the picker never offers a kind the sync would refuse.
pub const KINDS: [Storage; 5] = [Storage::Oxicloud, Storage::Nextcloud, Storage::Owncloud, Storage::Opencloud, Storage::Webdav];

/// A kind of server as the picker and the sheets name it.
pub const fn kind_name(kind: Storage) -> &'static str {
    match kind {
        Storage::Oxicloud => "CraftCloud",
        Storage::Nextcloud => "Nextcloud",
        Storage::Owncloud => "ownCloud",
        Storage::Opencloud => "OpenCloud",
        Storage::Webdav => "Other WebDAV server",
    }
}

/// How a person signs in to a kind of server, as the picker says it.
pub const fn sign_in_words(kind: Storage) -> &'static str {
    match kind {
        Storage::Oxicloud | Storage::Nextcloud => "Sign in in the browser",
        Storage::Owncloud => "An app password from Settings › Security",
        Storage::Opencloud => "An app token from Account › App Tokens",
        Storage::Webdav => "The WebDAV address, a user name and a password",
    }
}

/// Whether a kind of server signs in through its own page in the browser (no form in the client).
pub const fn signs_in_in_the_browser(kind: Storage) -> bool {
    matches!(kind, Storage::Oxicloud | Storage::Nextcloud)
}

/// What the secret a form asks for is called on a kind of server (never the account password).
pub const fn secret_name(kind: Storage) -> &'static str {
    match kind {
        Storage::Owncloud => "app password",
        Storage::Opencloud => "app token",
        Storage::Oxicloud | Storage::Nextcloud | Storage::Webdav => "app or WebDAV password",
    }
}

/// Where the person makes the secret, for a kind that has one place for it: the form's hint, the
/// Connect sheet's note when that kind was found, and what signing out says.
pub const fn secret_where(kind: Storage) -> Option<&'static str> {
    match kind {
        Storage::Owncloud => Some("in ownCloud under Settings › Security"),
        Storage::Opencloud => Some("in OpenCloud under Account › App Tokens"),
        Storage::Oxicloud | Storage::Nextcloud | Storage::Webdav => None,
    }
}

/// The note under a server that was found and signs in with a form (ownCloud, OpenCloud): what to
/// make, and where. The browser kinds have their own note.
pub fn found_note(kind: Storage) -> Option<String> {
    secret_where(kind).map(|place| format!("You sign in with an {} you make {place}, never your account password.", secret_name(kind)))
}

/// What signing out of an app password or token the person made says, by kind; `None` where the
/// client ends it on the server itself (Nextcloud deletes the one it made for this computer).
pub fn signed_out_note(kind: Storage) -> Option<String> {
    match (kind, secret_where(kind)) {
        (Storage::Nextcloud, _) => None,
        (_, Some(place)) => Some(format!("Signed out on this computer. The {} stays valid until you remove it {place}.", secret_name(kind))),
        (_, None) => Some("Signed out on this computer. The app password stays valid on the server until you remove it there.".to_owned()),
    }
}

/// A server found at the address: the kind it says it is, and its name with its version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub kind: Storage,
    /// "Nextcloud 31.0.14".
    pub name: String,
}

/// An app or WebDAV password on its way to the platform. Never printed.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(pub String);

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(…)")
    }
}

/// What the window asks the platform to do. Each runs on a thread of its own and answers with
/// [`News`]; none blocks the window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ask {
    /// Which kind of server answers at this address (no sign-in needed).
    Detect { address: String },
    /// The server's own browser sign-in (Nextcloud's Login Flow v2), then the check.
    Browser { kind: Storage, address: String },
    /// Sign in with a user name and an app or WebDAV password, then the check. `address` is the
    /// WebDAV address for [`Storage::Webdav`], the server's address otherwise.
    Password { kind: Storage, address: String, user: String, secret: Secret },
    /// Run the check again with the saved sign-in, and save it.
    Recheck,
    /// The cloud's top-level folders, with the saved sign-in.
    Folders,
}

/// The account a sign-in gave: what the settings keep (the password is in the keychain).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Account {
    pub kind: Storage,
    /// The server's address (`https://cloud.example.org`).
    pub server: String,
    /// The WebDAV base the sync uses.
    pub dav_url: String,
    /// The login name.
    pub user: String,
}

/// Why a sign-in or a check didn't go through.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The address isn't one (or isn't https where a password would travel).
    Address(String),
    /// The server refused the user name or password.
    Refused(String),
    /// No answer.
    Unreachable(String),
    /// It answers, but not like this kind of server.
    NotThisKind(String),
    /// A sign-in this kind of server doesn't have (a password form for CraftCloud's own server,
    /// a browser sign-in for ownCloud or OpenCloud).
    NotAllowed(String),
    /// Anything else, in words.
    Other(String),
}

impl Failure {
    pub fn words(&self) -> &str {
        match self {
            Self::Address(w) | Self::Refused(w) | Self::Unreachable(w) | Self::NotThisKind(w) | Self::NotAllowed(w) | Self::Other(w) => w,
        }
    }
}

/// What the platform answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum News {
    /// The answer to [`Ask::Detect`]: the server found, or none that this build knows.
    Detected(Option<Found>),
    /// The browser sign-in started: the address to open, and whether the browser opened.
    Browser {
        url: String,
        opened: bool,
    },
    /// Signed in; the sign-in is in the keychain. The check follows.
    SignedIn(Account),
    /// The check is at step `number` of `of`.
    Checking {
        number: u8,
        of: u8,
        what: String,
    },
    /// The check is done and saved: the mode, and the cloud's top-level folders.
    Checked {
        mode: Mode,
        folders: Vec<String>,
    },
    /// The answer to [`Ask::Folders`].
    Folders(Result<Vec<String>, String>),
    Failed(Failure),
}

/// Where the person is between the address and the folder choice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stage {
    /// The Connect sheet with the address field.
    Address,
    /// Asking which kind of server answers at the address.
    Looking,
    /// A server was found: its name, and the way on.
    Found(Found),
    /// "Another kind of server": the list, with the kind found (if any) and the one chosen.
    Picker { found: Option<Found>, chosen: Storage },
    /// The form for a kind that signs in with a password.
    Form { kind: Storage, found: Option<Found> },
    /// Starting the server's browser sign-in.
    Opening { kind: Storage, found: Option<Found> },
    /// Waiting for the person to finish in the browser.
    Browser { kind: Storage, url: String, opened: bool, found: Option<Found> },
    /// The password was sent.
    SigningIn { kind: Storage, found: Option<Found> },
    /// The check on connect runs.
    Checking { number: u8, of: u8, what: String },
    /// The check allows download only: the panel before the folders.
    DownloadOnly,
    /// The check allows nothing.
    NotPossible,
    /// On to choosing folders.
    Folders,
}

/// What the person did, or what the platform answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The address isn't a CraftCloud server (and other kinds are switched on): look what it is.
    Look,
    /// "Another kind of server".
    PickOther,
    /// A row of the picker.
    Choose(Storage),
    /// The sheet's way on (the primary button).
    Continue,
    /// One step back.
    Back,
    /// Stop a sign-in under way.
    Cancel,
    /// "Check again" on a panel.
    CheckAgain,
    /// "Use another server" on a panel: forget this sign-in.
    UseAnother,
    /// A saved sign-in without a folder choice (after `craftcloud login`): check, then choose.
    Resume,
    News(News),
}

/// What the window does after an event (the flow itself does nothing).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    None,
    /// Send [`Ask::Detect`] with the address typed.
    Detect,
    /// Sign in to CraftCloud's own server, as before (the device flow).
    CraftCloud,
    /// Send [`Ask::Browser`].
    Browser(Storage),
    /// Send [`Ask::Password`] with the form's fields.
    Password(Storage),
    /// Send [`Ask::Recheck`].
    Recheck,
    /// Stop the job under way; nothing it found is kept.
    Cancel,
    /// Forget the sign-in (keychain and settings) and stop the job under way; then say why,
    /// where it was a failure.
    Forget(Option<Failure>),
    /// Back to the address without forgetting a sign-in saved before this flow (a check of it
    /// that failed or was cancelled: the computer may only be offline); then say why.
    Leave(Option<Failure>),
    /// Keep the account in the settings.
    Keep(Account),
    /// Show the folder choice with these cloud folders.
    Choose(Vec<String>),
    /// Say why it didn't work.
    Say(Failure),
    /// Nothing this build knows answers there.
    NotFound,
}

/// The steps between the address and the folder choice. No I/O: [`Flow::on`] gives the next
/// stage and what the window should do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Flow {
    stage: Stage,
    /// The cloud's folders from the check, kept while the download-only panel shows.
    folders: Vec<String>,
    /// The sign-in being checked was saved before (by `craftcloud login`), not made in this flow:
    /// a check that fails or is cancelled leaves it where it is.
    resumed: bool,
}

impl Default for Flow {
    fn default() -> Self {
        Self { stage: Stage::Address, folders: Vec::new(), resumed: false }
    }
}

impl Flow {
    pub fn stage(&self) -> &Stage {
        &self.stage
    }

    /// Whether the platform is working for this flow (the window repaints while it is).
    pub fn is_waiting(&self) -> bool {
        matches!(self.stage, Stage::Looking | Stage::Opening { .. } | Stage::Browser { .. } | Stage::SigningIn { .. } | Stage::Checking { .. })
    }

    /// The server found before, wherever the flow is now.
    fn found(&self) -> Option<Found> {
        match &self.stage {
            Stage::Found(f) => Some(f.clone()),
            Stage::Picker { found, .. }
            | Stage::Form { found, .. }
            | Stage::Opening { found, .. }
            | Stage::Browser { found, .. }
            | Stage::SigningIn { found, .. } => found.clone(),
            _ => None,
        }
    }

    /// The way on for a kind: the browser, the form, or CraftCloud's own sign-in.
    fn sign_in(&mut self, kind: Storage, found: Option<Found>) -> Effect {
        match kind {
            Storage::Oxicloud => {
                self.stage = Stage::Address;
                Effect::CraftCloud
            }
            Storage::Nextcloud => {
                self.stage = Stage::Opening { kind, found };
                Effect::Browser(kind)
            }
            Storage::Owncloud | Storage::Opencloud | Storage::Webdav => {
                self.stage = Stage::Form { kind, found };
                Effect::None
            }
        }
    }

    /// The next stage, and what the window does. An event that doesn't belong to the stage (an
    /// answer that comes after Cancel, a click on a sheet that is gone) changes nothing.
    pub fn on(&mut self, event: Event) -> Effect {
        let found = self.found();
        match (self.stage.clone(), event) {
            (Stage::Address, Event::Look) => {
                self.stage = Stage::Looking;
                Effect::Detect
            }
            (Stage::Looking, Event::News(News::Detected(Some(f)))) => {
                self.stage = Stage::Found(f);
                Effect::None
            }
            (Stage::Looking, Event::News(News::Detected(None))) => {
                self.stage = Stage::Address;
                Effect::NotFound
            }
            (Stage::Address | Stage::Found(_) | Stage::Form { .. }, Event::PickOther) => {
                let chosen = found.as_ref().map_or(Storage::Oxicloud, |f| f.kind);
                let chosen = if let Stage::Form { kind, .. } = self.stage { kind } else { chosen };
                self.stage = Stage::Picker { found, chosen };
                Effect::None
            }
            (Stage::Picker { found, .. }, Event::Choose(chosen)) => {
                self.stage = Stage::Picker { found, chosen };
                Effect::None
            }
            (Stage::Picker { found, chosen }, Event::Continue) => self.sign_in(chosen, found),
            (Stage::Picker { found, .. }, Event::Back) => {
                self.stage = found.map_or(Stage::Address, Stage::Found);
                Effect::None
            }
            (Stage::Found(f), Event::Continue) => self.sign_in(f.kind, Some(f)),
            (Stage::Found(_), Event::Back) => {
                self.stage = Stage::Address;
                Effect::None
            }
            (Stage::Form { kind, found }, Event::Continue) => {
                self.stage = Stage::SigningIn { kind, found };
                Effect::Password(kind)
            }
            (Stage::Form { kind, found }, Event::Back) => {
                self.stage = Stage::Picker { found, chosen: kind };
                Effect::None
            }
            (Stage::Opening { kind, found }, Event::News(News::Browser { url, opened })) => {
                self.stage = Stage::Browser { kind, url, opened, found };
                Effect::None
            }
            (Stage::Browser { kind, url, found, .. }, Event::News(News::Browser { opened, .. })) => {
                self.stage = Stage::Browser { kind, url, opened, found };
                Effect::None
            }
            (Stage::Looking | Stage::Opening { .. } | Stage::Browser { .. } | Stage::SigningIn { .. }, Event::Cancel) => {
                self.stage = match (&self.stage, found) {
                    (Stage::SigningIn { kind, found }, _) => Stage::Form { kind: *kind, found: found.clone() },
                    (_, Some(f)) => Stage::Found(f),
                    (_, None) => Stage::Address,
                };
                Effect::Cancel
            }
            (Stage::Opening { .. } | Stage::Browser { .. } | Stage::SigningIn { .. }, Event::News(News::SignedIn(account))) => {
                self.resumed = false;
                self.stage = Stage::Checking { number: 0, of: 0, what: String::new() };
                Effect::Keep(account)
            }
            (Stage::Address | Stage::DownloadOnly | Stage::NotPossible, event @ (Event::Resume | Event::CheckAgain)) => {
                if event == Event::Resume {
                    self.resumed = true;
                }
                self.stage = Stage::Checking { number: 0, of: 0, what: String::new() };
                Effect::Recheck
            }
            (Stage::Checking { .. }, Event::News(News::Checking { number, of, what })) => {
                self.stage = Stage::Checking { number, of, what };
                Effect::None
            }
            (Stage::Checking { .. }, Event::News(News::Checked { mode, folders })) => match mode {
                Mode::TwoWay => {
                    self.stage = Stage::Folders;
                    Effect::Choose(folders)
                }
                Mode::DownloadOnly => {
                    self.folders = folders;
                    self.stage = Stage::DownloadOnly;
                    Effect::None
                }
                Mode::Refused => {
                    self.stage = Stage::NotPossible;
                    Effect::None
                }
            },
            (Stage::DownloadOnly, Event::Continue) => {
                self.stage = Stage::Folders;
                Effect::Choose(std::mem::take(&mut self.folders))
            }
            (Stage::Checking { .. }, Event::Cancel) if self.resumed => {
                self.stage = Stage::Address;
                self.folders.clear();
                Effect::Leave(None)
            }
            (Stage::DownloadOnly | Stage::NotPossible | Stage::Checking { .. }, Event::UseAnother | Event::Cancel) => {
                self.stage = Stage::Address;
                self.folders.clear();
                Effect::Forget(None)
            }
            // A failure while the platform works: back to where the person can try again.
            (Stage::Looking, Event::News(News::Failed(_))) => {
                self.stage = Stage::Address;
                Effect::NotFound
            }
            (Stage::SigningIn { kind, found }, Event::News(News::Failed(why))) => {
                self.stage = Stage::Form { kind, found };
                Effect::Say(why)
            }
            (Stage::Opening { .. } | Stage::Browser { .. }, Event::News(News::Failed(why))) => {
                self.stage = found.map_or(Stage::Address, Stage::Found);
                Effect::Say(why)
            }
            // The sign-in is kept by now, but the check never said what the server allows: it
            // is forgotten, so nothing of it lingers behind the Connect sheet (a sign-in to
            // CraftCloud's own server afterwards must find none of it).
            (Stage::Checking { .. }, Event::News(News::Failed(why))) => {
                self.stage = Stage::Address;
                self.folders.clear();
                if self.resumed { Effect::Leave(Some(why)) } else { Effect::Forget(Some(why)) }
            }
            _ => Effect::None,
        }
    }
}

/// Why a server gets download only, said as what it did (the panel's first words), where the
/// check measured it.
pub fn download_only_cause(caps: Option<&Capabilities>) -> &'static str {
    match caps {
        Some(c) if matches!(c.create_if_absent, Guard::Ignored) || matches!(c.replace_if_match, Guard::Ignored) => {
            "This server overwrote a file it was asked to leave alone"
        }
        Some(c) if !c.move_no_overwrite => "This server moved a file onto another it was asked to leave alone",
        Some(c) if matches!(c.versions, Versions::None) || (matches!(c.versions, Versions::Client) && !c.copy) => {
            "This server has nowhere to keep the bytes an overwrite replaces"
        }
        _ => "This server can't guard a write",
    }
}

/// The Download-only panel's sentence (docs/WEBDAV-STORAGE.md § 11), with the cause the check found.
/// Where the measurements alone would allow two-way and only the profile's ceiling lowered the
/// mode (OpenCloud on a day it passes every step, § 16, Q1), the ceiling's own reason is the cause.
pub fn download_only_words(caps: Option<&Capabilities>) -> String {
    const AFTER: &str = "files come down to this computer, and changes made here stay here.";
    if let Some(c) = caps
        && let Some(lowered) = &c.lowered
        && mode_for(&Capabilities { lowered: None, ..c.clone() }) == Mode::TwoWay
    {
        let why = lowered.why.trim().trim_end_matches('.');
        return format!("{why}: {AFTER}");
    }
    format!("{}, so CraftCloud won't upload to it: {AFTER}", download_only_cause(caps))
}

/// The Not-possible panel's sentence (§ 11): the approved one where the server lists files without
/// a version tag, and the check's own reason otherwise (no answer, a timeout, a tag that doesn't
/// change when the bytes do).
pub fn not_possible_words(check: Option<&StoredCheck>) -> String {
    const LEAD: &str = "CraftCloud can't sync with this server safely";
    const WAY_OUT: &str = "Ask your server's admin, or use a CraftCloud server.";
    let why = check.and_then(|c| c.refused_because.as_deref()).unwrap_or("").trim().trim_end_matches('.');
    let same_tag = check.and_then(|c| c.capabilities.as_ref()).is_some_and(|c| !c.etag_changes_on_write);
    if why.contains("without a version tag") {
        format!("{LEAD}: it lists files without a version tag, so a change can't be told from a copy. {WAY_OUT}")
    } else if same_tag {
        format!("{LEAD}: a file's version tag stays the same when the file changes, so a change in the cloud can't be seen. {WAY_OUT}")
    } else if why.is_empty() {
        format!("{LEAD}: the check didn't finish. {WAY_OUT}")
    } else {
        format!("{LEAD}: {why}. {WAY_OUT}")
    }
}

/// The mode as Settings names it.
pub const fn mode_name(mode: Mode) -> &'static str {
    match mode {
        Mode::TwoWay => "Two-way",
        Mode::DownloadOnly => "Download only",
        Mode::Refused => "Not possible",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nextcloud() -> Found {
        Found { kind: Storage::Nextcloud, name: "Nextcloud 31.0.14".into() }
    }

    fn account(kind: Storage) -> Account {
        Account { kind, server: "https://cloud.example.org".into(), dav_url: "https://cloud.example.org/dav/".into(), user: "john".into() }
    }

    fn at(stage: Stage) -> Flow {
        Flow { stage, folders: Vec::new(), resumed: false }
    }

    /// The address isn't CraftCloud: the client looks what it is, says what it found, and the
    /// way on is that server's own browser sign-in, then the check, then the folders.
    #[test]
    fn a_found_nextcloud_signs_in_in_the_browser_and_is_checked() {
        let mut flow = Flow::default();
        assert_eq!(flow.on(Event::Look), Effect::Detect);
        assert!(flow.is_waiting());
        assert_eq!(flow.on(Event::News(News::Detected(Some(nextcloud())))), Effect::None);
        assert_eq!(flow.stage(), &Stage::Found(nextcloud()));
        assert_eq!(flow.on(Event::Continue), Effect::Browser(Storage::Nextcloud));
        assert_eq!(flow.on(Event::News(News::Browser { url: "https://cloud.example.org/login/v2/flow/x".into(), opened: true })), Effect::None);
        assert!(matches!(flow.stage(), Stage::Browser { opened: true, .. }));
        assert_eq!(flow.on(Event::News(News::SignedIn(account(Storage::Nextcloud)))), Effect::Keep(account(Storage::Nextcloud)));
        assert_eq!(flow.on(Event::News(News::Checking { number: 3, of: 20, what: "Creating a file".into() })), Effect::None);
        assert_eq!(flow.stage(), &Stage::Checking { number: 3, of: 20, what: "Creating a file".into() });
        assert_eq!(
            flow.on(Event::News(News::Checked { mode: Mode::TwoWay, folders: vec!["Documents".into()] })),
            Effect::Choose(vec!["Documents".into()])
        );
        assert_eq!(flow.stage(), &Stage::Folders);
    }

    #[test]
    fn nothing_known_at_the_address_goes_back_to_it() {
        let mut flow = Flow::default();
        flow.on(Event::Look);
        assert_eq!(flow.on(Event::News(News::Detected(None))), Effect::NotFound);
        assert_eq!(flow.stage(), &Stage::Address);
        flow.on(Event::Look);
        assert_eq!(flow.on(Event::News(News::Failed(Failure::Unreachable("no answer".into())))), Effect::NotFound);
        assert_eq!(flow.stage(), &Stage::Address);
    }

    /// The picker starts on the kind found, a row chooses, and each kind has its way on: the
    /// browser, a form, or CraftCloud's own sign-in.
    #[test]
    fn the_picker_leads_each_kind_its_own_way() {
        let mut flow = at(Stage::Found(nextcloud()));
        flow.on(Event::PickOther);
        assert_eq!(flow.stage(), &Stage::Picker { found: Some(nextcloud()), chosen: Storage::Nextcloud });
        for kind in [Storage::Owncloud, Storage::Opencloud, Storage::Webdav] {
            let mut flow = at(Stage::Picker { found: Some(nextcloud()), chosen: Storage::Nextcloud });
            flow.on(Event::Choose(kind));
            assert_eq!(flow.on(Event::Continue), Effect::None, "{kind:?}");
            assert_eq!(flow.stage(), &Stage::Form { kind, found: Some(nextcloud()) });
            // The form's own way back, and its link, both lead to the picker with this kind chosen.
            let mut back = flow.clone();
            back.on(Event::Back);
            flow.on(Event::PickOther);
            assert_eq!(flow, back);
            assert_eq!(flow.stage(), &Stage::Picker { found: Some(nextcloud()), chosen: kind });
        }
        let mut flow = at(Stage::Picker { found: None, chosen: Storage::Oxicloud });
        assert_eq!(flow.on(Event::Continue), Effect::CraftCloud);
        assert_eq!(flow.stage(), &Stage::Address);
        let mut flow = at(Stage::Picker { found: None, chosen: Storage::Nextcloud });
        assert_eq!(flow.on(Event::Continue), Effect::Browser(Storage::Nextcloud));
        // Back from the picker: to what was found, or to the address.
        let mut flow = at(Stage::Picker { found: Some(nextcloud()), chosen: Storage::Webdav });
        flow.on(Event::Back);
        assert_eq!(flow.stage(), &Stage::Found(nextcloud()));
        let mut flow = Flow::default();
        flow.on(Event::PickOther);
        assert_eq!(flow.stage(), &Stage::Picker { found: None, chosen: Storage::Oxicloud });
        flow.on(Event::Back);
        assert_eq!(flow.stage(), &Stage::Address);
    }

    /// A form sends its fields; a refused password comes back to the same form, which says why.
    #[test]
    fn a_form_signs_in_and_a_failure_returns_to_it() {
        let mut flow = at(Stage::Form { kind: Storage::Webdav, found: None });
        assert_eq!(flow.on(Event::Continue), Effect::Password(Storage::Webdav));
        assert_eq!(flow.stage(), &Stage::SigningIn { kind: Storage::Webdav, found: None });
        let refused = Failure::Refused("the server refused the user name or password".into());
        assert_eq!(flow.on(Event::News(News::Failed(refused.clone()))), Effect::Say(refused));
        assert_eq!(flow.stage(), &Stage::Form { kind: Storage::Webdav, found: None });
        flow.on(Event::Continue);
        assert_eq!(flow.on(Event::News(News::SignedIn(account(Storage::Webdav)))), Effect::Keep(account(Storage::Webdav)));
        assert!(matches!(flow.stage(), Stage::Checking { .. }));
    }

    /// Download only shows its panel before the folders; the way on keeps the folders the check
    /// listed. Not possible has no way on. Both can check again, or forget the sign-in.
    #[test]
    fn the_check_decides_the_panel() {
        let mut flow = at(Stage::Checking { number: 20, of: 20, what: String::new() });
        assert_eq!(flow.on(Event::News(News::Checked { mode: Mode::DownloadOnly, folders: vec!["Photos".into()] })), Effect::None);
        assert_eq!(flow.stage(), &Stage::DownloadOnly);
        let mut again = flow.clone();
        assert_eq!(again.on(Event::CheckAgain), Effect::Recheck);
        assert!(matches!(again.stage(), Stage::Checking { .. }));
        let mut other = flow.clone();
        assert_eq!(other.on(Event::UseAnother), Effect::Forget(None));
        assert_eq!(other.stage(), &Stage::Address);
        assert_eq!(flow.on(Event::Continue), Effect::Choose(vec!["Photos".into()]));
        assert_eq!(flow.stage(), &Stage::Folders);

        let mut flow = at(Stage::Checking { number: 3, of: 20, what: String::new() });
        assert_eq!(flow.on(Event::News(News::Checked { mode: Mode::Refused, folders: Vec::new() })), Effect::None);
        assert_eq!(flow.stage(), &Stage::NotPossible);
        assert_eq!(flow.on(Event::Continue), Effect::None, "no way on from Not possible");
        assert_eq!(flow.stage(), &Stage::NotPossible);
        assert_eq!(flow.clone().on(Event::CheckAgain), Effect::Recheck);
        assert_eq!(flow.on(Event::UseAnother), Effect::Forget(None));
    }

    /// Cancel stops the job and steps back; whatever the job answers afterwards changes nothing.
    #[test]
    fn an_answer_after_cancel_is_ignored() {
        let mut flow = at(Stage::Browser { kind: Storage::Nextcloud, url: "u".into(), opened: true, found: Some(nextcloud()) });
        assert_eq!(flow.on(Event::Cancel), Effect::Cancel);
        assert_eq!(flow.stage(), &Stage::Found(nextcloud()));
        for late in [
            News::SignedIn(account(Storage::Nextcloud)),
            News::Checking { number: 1, of: 20, what: String::new() },
            News::Checked { mode: Mode::TwoWay, folders: Vec::new() },
            News::Browser { url: "u".into(), opened: true },
            News::Failed(Failure::Other("late".into())),
        ] {
            assert_eq!(flow.on(Event::News(late.clone())), Effect::None, "{late:?}");
            assert_eq!(flow.stage(), &Stage::Found(nextcloud()));
        }
        let mut flow = at(Stage::SigningIn { kind: Storage::Owncloud, found: None });
        assert_eq!(flow.on(Event::Cancel), Effect::Cancel);
        assert_eq!(flow.stage(), &Stage::Form { kind: Storage::Owncloud, found: None });
        // A check under way that is cancelled forgets the sign-in it had saved.
        let mut flow = at(Stage::Checking { number: 2, of: 20, what: String::new() });
        assert_eq!(flow.on(Event::Cancel), Effect::Forget(None));
    }

    /// A sign-in saved by `craftcloud login` without a folder: the check, then its panel or the folders.
    #[test]
    fn a_saved_sign_in_is_checked_before_the_folders() {
        let mut flow = Flow::default();
        assert_eq!(flow.on(Event::Resume), Effect::Recheck);
        assert!(matches!(flow.stage(), Stage::Checking { .. }));
        // A failed check of it (offline, say) leaves the saved sign-in alone: never forgotten,
        // never revoked on the server.
        let offline = Failure::Unreachable("no answer".into());
        assert_eq!(flow.on(Event::News(News::Failed(offline.clone()))), Effect::Leave(Some(offline)));
        assert_eq!(flow.stage(), &Stage::Address);
        let mut flow = Flow::default();
        flow.on(Event::Resume);
        assert_eq!(flow.on(Event::Cancel), Effect::Leave(None));
        // Its panels' "Use another server" is the person's own choice: that forgets it.
        let mut flow = Flow::default();
        flow.on(Event::Resume);
        flow.on(Event::News(News::Checked { mode: Mode::DownloadOnly, folders: Vec::new() }));
        assert_eq!(flow.on(Event::UseAnother), Effect::Forget(None));
    }

    /// A check that fails after the sign-in was kept (no answer, the keychain lost it) forgets
    /// that sign-in and says why: nothing of it stays behind the Connect sheet.
    #[test]
    fn a_failed_check_forgets_the_sign_in() {
        let mut flow = at(Stage::Form { kind: Storage::Webdav, found: None });
        flow.on(Event::Continue);
        assert_eq!(flow.on(Event::News(News::SignedIn(account(Storage::Webdav)))), Effect::Keep(account(Storage::Webdav)));
        flow.on(Event::News(News::Checking { number: 4, of: 20, what: String::new() }));
        let offline = Failure::Unreachable("no answer".into());
        assert_eq!(flow.on(Event::News(News::Failed(offline.clone()))), Effect::Forget(Some(offline)));
        assert_eq!(flow.stage(), &Stage::Address);
        assert!(!flow.is_waiting());
    }

    /// The picker offers the kinds this build syncs with, CraftCloud's own first, as the frame
    /// `v2-desktop-connect-kind` has them, each with how one signs in.
    #[test]
    fn the_picker_offers_the_kinds_with_a_driver() {
        assert_eq!(KINDS, [Storage::Oxicloud, Storage::Nextcloud, Storage::Owncloud, Storage::Opencloud, Storage::Webdav]);
        assert_eq!(KINDS.map(kind_name), ["CraftCloud", "Nextcloud", "ownCloud", "OpenCloud", "Other WebDAV server"]);
        assert_eq!(
            KINDS.map(sign_in_words),
            [
                "Sign in in the browser",
                "Sign in in the browser",
                "An app password from Settings › Security",
                "An app token from Account › App Tokens",
                "The WebDAV address, a user name and a password",
            ]
        );
    }

    /// ownCloud and OpenCloud found at the address: the way on is their form (a user name and an
    /// app password or token), never a browser sign-in, and the form sends the server's address.
    #[test]
    fn a_found_owncloud_or_opencloud_signs_in_with_a_form() {
        for (kind, name) in [(Storage::Owncloud, "ownCloud 10.15.3"), (Storage::Opencloud, "OpenCloud 9.1.1")] {
            let found = Found { kind, name: name.into() };
            let mut flow = Flow::default();
            flow.on(Event::Look);
            flow.on(Event::News(News::Detected(Some(found.clone()))));
            assert_eq!(flow.stage(), &Stage::Found(found.clone()));
            assert_eq!(flow.on(Event::Continue), Effect::None, "{kind:?}: no browser");
            assert_eq!(flow.stage(), &Stage::Form { kind, found: Some(found.clone()) });
            assert!(!signs_in_in_the_browser(kind));
            assert_eq!(flow.on(Event::Continue), Effect::Password(kind));
            assert_eq!(flow.on(Event::News(News::SignedIn(account(kind)))), Effect::Keep(account(kind)));
            // The picker from the form starts on the kind found.
            let mut flow = at(Stage::Form { kind, found: Some(found.clone()) });
            flow.on(Event::PickOther);
            assert_eq!(flow.stage(), &Stage::Picker { found: Some(found), chosen: kind });
        }
    }

    /// Where the secret is made, said the same way in the form's note and on signing out; never
    /// the account password.
    #[test]
    fn the_secret_is_named_and_placed_per_kind() {
        assert_eq!(
            found_note(Storage::Owncloud).as_deref(),
            Some("You sign in with an app password you make in ownCloud under Settings › Security, never your account password.")
        );
        assert_eq!(
            found_note(Storage::Opencloud).as_deref(),
            Some("You sign in with an app token you make in OpenCloud under Account › App Tokens, never your account password.")
        );
        assert_eq!(found_note(Storage::Nextcloud), None);
        assert_eq!(
            signed_out_note(Storage::Owncloud).as_deref(),
            Some("Signed out on this computer. The app password stays valid until you remove it in ownCloud under Settings › Security.")
        );
        assert_eq!(
            signed_out_note(Storage::Opencloud).as_deref(),
            Some("Signed out on this computer. The app token stays valid until you remove it in OpenCloud under Account › App Tokens.")
        );
        assert_eq!(
            signed_out_note(Storage::Webdav).as_deref(),
            Some("Signed out on this computer. The app password stays valid on the server until you remove it there.")
        );
        assert_eq!(signed_out_note(Storage::Nextcloud), None, "the client ends Nextcloud's itself");
    }

    /// A profile's ceiling (OpenCloud): where a measurement explains download only, the panel says
    /// that (the approved frame); where only the ceiling does, its own reason.
    #[test]
    fn the_download_only_panel_gives_the_ceilings_reason_where_nothing_measured_explains_it() {
        let why = "OpenCloud's write guards don't hold under a race (two guarded uploads or moves at once can both succeed; reva#959, reva#961), which the check can't measure, so nothing is written to it until that is fixed upstream";
        let lowered = Some(crate::storage::Lowered { to: Mode::DownloadOnly, why: why.into() });
        let ceiling_only = Capabilities { lowered: lowered.clone(), ..Capabilities::oxicloud() };
        assert_eq!(mode_for(&ceiling_only), Mode::DownloadOnly);
        assert_eq!(download_only_words(Some(&ceiling_only)), format!("{why}: files come down to this computer, and changes made here stay here."));
        let measured_too = Capabilities { create_if_absent: Guard::Ignored, lowered, ..Capabilities::oxicloud() };
        assert!(download_only_words(Some(&measured_too)).starts_with("This server overwrote a file it was asked to leave alone, so CraftCloud"));
    }

    #[test]
    fn the_panels_say_what_the_check_found() {
        let mut caps = Capabilities::oxicloud();
        caps.create_if_absent = Guard::Ignored;
        assert_eq!(
            download_only_words(Some(&caps)),
            "This server overwrote a file it was asked to leave alone, so CraftCloud won't upload to it: files come down to this computer, and changes made here stay here."
        );
        let mut caps = Capabilities::oxicloud();
        caps.versions = Versions::None;
        assert!(
            download_only_words(Some(&caps))
                .starts_with("This server has nowhere to keep the bytes an overwrite replaces, so CraftCloud won't upload")
        );
        let mut caps = Capabilities::oxicloud();
        caps.move_no_overwrite = false;
        assert!(download_only_words(Some(&caps)).starts_with("This server moved a file onto another"));

        let refused = |why: &str| StoredCheck { refused_because: Some(why.into()), ..StoredCheck::default() };
        assert_eq!(
            not_possible_words(Some(&refused("the file is listed without a version tag (ETag), so a change could never be told from a copy"))),
            "CraftCloud can't sync with this server safely: it lists files without a version tag, so a change can't be told from a copy. Ask your server's admin, or use a CraftCloud server."
        );
        assert_eq!(
            not_possible_words(Some(&refused("no answer at step 3 (Creating a file): timed out"))),
            "CraftCloud can't sync with this server safely: no answer at step 3 (Creating a file): timed out. Ask your server's admin, or use a CraftCloud server."
        );
        assert!(not_possible_words(None).contains("the check didn't finish"));
        let mut caps = Capabilities::oxicloud();
        caps.etag_changes_on_write = false;
        let same = StoredCheck { capabilities: Some(caps), ..StoredCheck::default() };
        assert!(not_possible_words(Some(&same)).contains("stays the same when the file changes"));
    }

    #[test]
    fn a_secret_is_never_printed() {
        let ask = Ask::Password {
            kind: Storage::Webdav,
            address: "https://cloud.example.org/dav/".into(),
            user: "john".into(),
            secret: Secret("hunter2".into()),
        };
        assert!(!format!("{ask:?}").contains("hunter2"));
    }
}
