//! Choosing a server from the desktop client (docs/WEBDAV-STORAGE.md § 10, § 11): what
//! `craftcloud_core::connect` asks for, done on threads of their own. Nothing here runs on the
//! window's thread: detection, a browser sign-in that waits for the person, the keychain (which
//! answers over D-Bus on Linux and may hang) and the check on connect all take as long as they
//! take, and the window keeps drawing.
//!
//! The steps are the ones `craftcloud login --kind …` takes, built from the same parts: the
//! session that refuses a password over plain http ([`AppPasswordSession`]), Nextcloud's Login
//! Flow v2 and user id ([`nextcloud`]), ownCloud's user id ([`owncloud`]), OpenCloud's personal
//! space ([`opencloud`]), the profile for the kind ([`profile::for_kind`]) and the check on connect
//! ([`WebDav::connect_watched`]). Everything is behind the opt-in
//! ([`crate::experimental`]): without it a [`Connector`] answers every ask with the refusal and
//! sends nothing.
//!
//! **A sign-in the person gave up is never kept.** Every ask is a job with a number; Cancel and
//! every new ask move the number on. A job whose number has passed saves no sign-in, removes one
//! it was saving at that moment, and its news is dropped.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use craftcloud_core::ServerUrl;
use craftcloud_core::connect::{Account, Ask, Failure, Found, News};
use craftcloud_core::http::{HttpRequest, Method};
use craftcloud_core::storage::probe::{Base, PROPFIND_BODY, Step, StoredCheck};
use craftcloud_core::storage::{Mode, mode_for};
use craftcloud_core::sync::{ClientSettings, Storage};

use crate::experimental;
use crate::http::Waker;
use crate::secrets::{Credential, TokenStore};
use crate::session::AppPasswordSession;
use crate::storage::RemoteStorage;
use crate::storage::probe::{Limits, load_check, save_check};
use crate::storage::profile::nextcloud::{self, Nextcloud};
use crate::storage::profile::opencloud::{self, Opencloud};
use crate::storage::profile::owncloud::{self, Owncloud};
use crate::storage::profile::{self, ServerProfile};
use crate::storage::webdav::{self, WebDav};

/// What a job says when the saved sign-in isn't an app password in the keychain any more.
pub const NO_SIGN_IN: &str = "The saved sign-in isn't in the keychain any more. Connect again.";

/// What a job says when asked for a sign-in its kind of server doesn't have (CraftCloud's own
/// server has no password form; only Nextcloud has a browser sign-in here). The window never asks.
pub const NO_SUCH_SIGN_IN: &str = "That kind of server doesn't sign in this way";

/// How the sign-in for a server is kept (the keychain; a private file in tests).
pub type Stores = Arc<dyn Fn(&str) -> TokenStore + Send + Sync>;

/// How a browser is opened: `true` when it did (tests open none).
pub type Opener = Arc<dyn Fn(&str) -> bool + Send + Sync>;

#[derive(Default)]
struct State {
    news: Vec<(u64, News)>,
    /// The check last run or read, for Settings › Server.
    check: Option<StoredCheck>,
}

struct Shared {
    /// The number of the job whose news counts.
    current: AtomicU64,
    state: Mutex<State>,
    /// One sign-in is written to the keychain at a time, so a job that was given up can never
    /// write over (or remove) the sign-in of the job after it.
    keychain: Mutex<()>,
}

/// Runs each [`Ask`] on a thread and queues its [`News`].
pub struct Connector {
    dir: Option<PathBuf>,
    waker: Waker,
    shared: Arc<Shared>,
    stores: Stores,
    open: Opener,
    /// The opt-in (docs/WEBDAV-STORAGE.md § 16), asked once when the client starts.
    experimental: bool,
    /// How long the check may take, and how often a browser sign-in is asked about.
    pub limits: Limits,
    pub poll_every: Duration,
}

/// One job's view: what it may tell and keep while its number is the current one.
#[derive(Clone)]
struct Job {
    number: u64,
    shared: Arc<Shared>,
    waker: Waker,
    stores: Stores,
    open: Opener,
    dir: Option<PathBuf>,
    device: String,
    limits: Limits,
    poll_every: Duration,
}

impl Job {
    fn is_current(&self) -> bool {
        self.shared.current.load(Ordering::Acquire) == self.number
    }

    fn tell(&self, news: News) {
        if !self.is_current() {
            return;
        }
        self.shared.state.lock().unwrap_or_else(PoisonError::into_inner).news.push((self.number, news));
        (self.waker)();
    }

    fn fail(&self, why: Failure) {
        self.tell(News::Failed(why));
    }

    /// Keeps the sign-in, unless the job was given up: then nothing is written, and a sign-in
    /// written while it was being given up is removed again.
    fn keep(&self, account: &Account, secret: &str) -> Result<(), Failure> {
        let _one_at_a_time = self.shared.keychain.lock().unwrap_or_else(PoisonError::into_inner);
        if !self.is_current() {
            return Err(Failure::Other(nextcloud::SIGN_IN_STOPPED.into()));
        }
        let store = (self.stores)(&account.server);
        store
            .save_credential(&Credential::AppPassword { user: account.user.clone(), secret: secret.to_owned() })
            .map_err(|e| Failure::Other(format!("Couldn't keep the sign-in: {e}")))?;
        if !self.is_current() {
            store.delete();
            return Err(Failure::Other(nextcloud::SIGN_IN_STOPPED.into()));
        }
        Ok(())
    }

    fn remember(&self, check: &StoredCheck) {
        self.shared.state.lock().unwrap_or_else(PoisonError::into_inner).check = Some(check.clone());
    }

    fn watch(&self) -> impl FnMut(Step) + '_ {
        move |step| self.tell(News::Checking { number: step.number(), of: Step::ALL.len() as u8, what: step.what().to_owned() })
    }
}

impl Connector {
    /// A connector keeping sign-ins in the system keychain and opening the system browser.
    /// `experimental` is the opt-in ([`experimental::experimental_webdav`]).
    pub fn new(dir: Option<&Path>, waker: Waker, experimental: bool) -> Self {
        let fallback = dir.map(Path::to_path_buf);
        let stores: Stores = Arc::new(move |server| TokenStore::new(server, fallback.as_deref()));
        Self::with(
            dir,
            waker,
            experimental,
            stores,
            Arc::new(|url| crate::open_url(url).map_err(|e| log::warn!("couldn't open the browser: {e}")).is_ok()),
        )
    }

    /// A connector with its own sign-in store and browser (tests).
    pub fn with(dir: Option<&Path>, waker: Waker, experimental: bool, stores: Stores, open: Opener) -> Self {
        let shared = Arc::new(Shared { current: AtomicU64::new(0), state: Mutex::default(), keychain: Mutex::default() });
        Self {
            dir: dir.map(Path::to_path_buf),
            waker,
            shared,
            stores,
            open,
            experimental,
            limits: Limits::default(),
            poll_every: Duration::from_secs(1),
        }
    }

    /// Whether other kinds of server are switched on in this client.
    pub fn experimental(&self) -> bool {
        self.experimental
    }

    /// Reads the saved check from the settings folder on a thread of its own (for Settings ›
    /// Server on a client that starts signed in).
    pub fn load_saved_check(&self) {
        let (Some(dir), shared, waker) = (self.dir.clone(), Arc::clone(&self.shared), Arc::clone(&self.waker)) else { return };
        let _ = std::thread::Builder::new().name("craftcloud-check-read".into()).spawn(move || {
            if let Some(check) = load_check(&dir) {
                let mut state = shared.state.lock().unwrap_or_else(PoisonError::into_inner);
                if state.check.is_none() {
                    state.check = Some(check);
                }
                drop(state);
                waker();
            }
        });
    }

    /// The check last run or read.
    pub fn check(&self) -> Option<StoredCheck> {
        self.shared.state.lock().unwrap_or_else(PoisonError::into_inner).check.clone()
    }

    /// Gives up the job under way: its news is dropped and it keeps nothing.
    pub fn cancel(&mut self) {
        self.shared.current.fetch_add(1, Ordering::AcqRel);
        self.shared.state.lock().unwrap_or_else(PoisonError::into_inner).news.clear();
    }

    /// Forgets the check (after signing out).
    pub fn forget_check(&mut self) {
        self.shared.state.lock().unwrap_or_else(PoisonError::into_inner).check = None;
    }

    /// The news of the job under way, oldest first.
    pub fn poll(&mut self) -> Vec<News> {
        let current = self.shared.current.load(Ordering::Acquire);
        let mut state = self.shared.state.lock().unwrap_or_else(PoisonError::into_inner);
        std::mem::take(&mut state.news).into_iter().filter(|(number, _)| *number == current).map(|(_, news)| news).collect()
    }

    /// Starts `ask` on a thread of its own and returns at once. Whatever was under way is given
    /// up. `settings` are the saved ones (the kind of server and its WebDAV address, for
    /// [`Ask::Recheck`] and [`Ask::Folders`]); `device` names this computer in the check's folder.
    pub fn ask(&mut self, ask: Ask, settings: &ClientSettings, device: &str) {
        self.cancel();
        let job = Job {
            number: self.shared.current.load(Ordering::Acquire),
            shared: Arc::clone(&self.shared),
            waker: Arc::clone(&self.waker),
            stores: Arc::clone(&self.stores),
            open: Arc::clone(&self.open),
            dir: self.dir.clone(),
            device: device.to_owned(),
            limits: self.limits,
            poll_every: self.poll_every,
        };
        if !self.experimental {
            // Never reached from the window (it draws nothing new without the opt-in); refused
            // here too, so no other caller can get past it.
            job.fail(Failure::NotAllowed(experimental::REFUSED.into()));
            return;
        }
        let settings = settings.clone();
        let failed = job.clone();
        let spawned = std::thread::Builder::new().name("craftcloud-connect".into()).spawn(move || run(&job, ask, &settings));
        if let Err(e) = spawned {
            failed.fail(Failure::Other(format!("couldn't start: {e}")));
        }
    }

    /// The driver for the sync engine, made on the engine's thread from the saved settings and
    /// the sign-in in the keychain (`craftcloud_native::sync::start_webdav`): the check on connect
    /// is read or run there, and remembered for Settings › Server.
    pub fn driver(&self, settings: &ClientSettings, device: &str) -> crate::sync::Connect {
        let (shared, stores, dir, limits) = (Arc::clone(&self.shared), Arc::clone(&self.stores), self.dir.clone(), self.limits);
        let (settings, device, waker) = (settings.clone(), device.to_owned(), Arc::clone(&self.waker));
        Box::new(move || {
            let (session, profile) = saved_session(&stores, &settings).map_err(|f| f.words().to_owned())?;
            let (driver, check) = WebDav::connect_with(session, profile, &device, dir.as_deref(), limits);
            shared.state.lock().unwrap_or_else(PoisonError::into_inner).check = Some(check.clone());
            waker();
            Ok((driver, check))
        })
    }

    /// Ends a sign-in on the server where the server has a call for it (Nextcloud deletes the app
    /// password it made for this device), on a thread of its own; elsewhere the person removes
    /// the app password on the server. The sign-in is forgotten here by the caller either way.
    pub fn end_on_server(&self, settings: &ClientSettings, credential: Credential) {
        let Credential::AppPassword { user, secret } = credential else { return };
        if settings.storage != Storage::Nextcloud {
            return;
        }
        let origin = settings.server.trim_end_matches('/').to_owned();
        let _ = std::thread::Builder::new().name("craftcloud-sign-out".into()).spawn(move || {
            let answer = Base::parse(&format!("{origin}/"))
                .and_then(|base| AppPasswordSession::new(base, &user, &secret))
                .and_then(|mut session| session.call(&craftcloud_core::api::nextcloud::app_password_delete(&origin)));
            if let Err(e) = answer {
                log::warn!("the server couldn't be told about the sign-out: {e}");
            }
        });
    }
}

/// Which kind of server answers at `address`, as far as this build can tell without signing in.
/// Only a suggestion: the check on connect measures what the server allows (§ 2).
pub fn detect(address: &str) -> Result<Option<Found>, Failure> {
    let origin = ServerUrl::parse(address).map_err(|e| Failure::Address(e.to_string()))?;
    Ok(detect_kind(origin.as_str()).map(|(kind, detected)| Found { kind, name: detected.words() }))
}

/// Which known kind of server answers at `origin`, by its `status.php` (Nextcloud, ownCloud and
/// OpenCloud all have one), and what it says it is; `None` for CraftCloud's own server or any
/// other. No sign-in needed. The desktop's detection and `craftcloud login` both ask here.
pub fn detect_kind(origin: &str) -> Option<(Storage, craftcloud_core::api::nextcloud::Detected)> {
    if let Some(detected) = nextcloud::detect(origin) {
        return Some((Storage::Nextcloud, detected));
    }
    if let Some(detected) = owncloud::detect(origin) {
        return Some((Storage::Owncloud, detected));
    }
    opencloud::detect(origin).map(|detected| (Storage::Opencloud, detected))
}

fn run(job: &Job, ask: Ask, settings: &ClientSettings) {
    let done = match ask {
        Ask::Detect { address } => detect(&address).map(|found| job.tell(News::Detected(found))),
        Ask::Browser { kind, address } => browser(job, kind, &address),
        Ask::Password { kind, address, user, secret } => {
            password(job, kind, &address, user.trim(), &secret.0).and_then(|signed| check_after(job, signed))
        }
        Ask::Recheck => recheck(job, settings),
        Ask::Folders => {
            let folders = saved_session(&job.stores, settings)
                .map_err(|f| f.words().to_owned())
                .and_then(|(session, _)| top_folders(session).map_err(|f| f.words().to_owned()));
            job.tell(News::Folders(folders));
            Ok(())
        }
    };
    if let Err(why) = done {
        job.fail(why);
    }
}

/// A sign-in that worked (its account told and its password kept by now): the session to check
/// with, and the profile of its kind.
struct SignedIn {
    session: AppPasswordSession,
    profile: Box<dyn ServerProfile>,
}

/// Refuses a kind this build doesn't sync with (none with the opt-in, every kind has a driver).
fn allowed(kind: Storage) -> Result<(), Failure> {
    let probe = ClientSettings { storage: kind, ..ClientSettings::default() };
    experimental::allowed(&probe, true).map_err(|why| Failure::NotAllowed(why.to_owned()))
}

/// The server's address as an origin, and that a password may travel to it.
fn origin_of(address: &str) -> Result<(ServerUrl, Base), Failure> {
    let origin = ServerUrl::parse(address).map_err(|e| Failure::Address(e.to_string()))?;
    let base = Base::parse(&format!("{origin}/")).map_err(Failure::Address)?;
    if base.is_plain_http() && !base.is_loopback() {
        return Err(Failure::Address(format!("{origin} isn't https: a password is never sent over plain http to another computer")));
    }
    Ok((origin, base))
}

/// What a failed first request means: a refused password (or `secret`, what the kind calls it), no
/// answer, or the wrong kind of server.
fn sign_in_failure(session: &AppPasswordSession, at: &str, secret: &str, why: String) -> Failure {
    if session.signed_out {
        Failure::Refused(format!("{at} refused the user name or {secret}."))
    } else if session.offline.is_some() {
        Failure::Unreachable(format!("{at} didn't answer: {why}"))
    } else {
        Failure::NotThisKind(why)
    }
}

/// Signs in with a user name and an app or WebDAV password (ownCloud: an app password; OpenCloud:
/// an app token): one request shows the address and the password work, then the sign-in is kept.
/// The password is never the account's (the wording is the guard; a server can't tell which kind
/// it was given). The steps are `craftcloud login --kind …`'s.
fn password(job: &Job, kind: Storage, address: &str, user: &str, secret: &str) -> Result<SignedIn, Failure> {
    allowed(kind)?;
    let secret_name = craftcloud_core::connect::secret_name(kind);
    // What a refusal names: the app password or token where the kind has one of its own.
    let refused = if craftcloud_core::connect::secret_where(kind).is_some() { secret_name } else { "password" };
    if user.is_empty() {
        return Err(Failure::Address("Type the user name on that server.".into()));
    }
    if secret.is_empty() {
        let place = craftcloud_core::connect::secret_where(kind).unwrap_or("on that server");
        return Err(Failure::Address(format!("Type the {secret_name} you made {place}.")));
    }
    let not_this_kind =
        |origin: &ServerUrl, why: String| Failure::NotThisKind(format!("{origin} doesn't answer like {} server: {why}", a_kind(kind)));
    let (account, session) = match kind {
        Storage::Webdav => {
            let base = Base::parse(address).map_err(Failure::Address)?;
            let mut session = AppPasswordSession::new(base.clone(), user, secret).map_err(Failure::Address)?;
            let listing = HttpRequest::new(Method::Propfind, base.url().to_owned())
                .header("Depth", "0")
                .header("Content-Type", "application/xml; charset=utf-8")
                .body(PROPFIND_BODY.as_bytes().to_vec());
            match session.call(&listing) {
                Ok(resp) if resp.status == 207 => {}
                Ok(resp) => {
                    return Err(Failure::NotThisKind(format!(
                        "{} doesn't answer like a WebDAV server (a listing answered {}).",
                        base.url(),
                        resp.status
                    )));
                }
                Err(why) => return Err(sign_in_failure(&session, base.url(), refused, why)),
            }
            (Account { kind, server: base.origin(), dav_url: base.url().to_owned(), user: user.to_owned() }, session)
        }
        // Nextcloud and ownCloud share the address shape: `…/remote.php/dav/files/<user id>/`,
        // with the user id from `current-user-principal` (the login name can differ).
        Storage::Nextcloud | Storage::Owncloud => {
            let (origin, origin_base) = origin_of(address)?;
            let mut asking = AppPasswordSession::new(origin_base, user, secret).map_err(Failure::Address)?;
            let user_id = match kind {
                Storage::Owncloud => owncloud::user_id(&mut asking, origin.as_str()),
                _ => nextcloud::user_id(&mut asking, origin.as_str()),
            }
            .map_err(|why| match sign_in_failure(&asking, origin.as_str(), refused, why) {
                Failure::NotThisKind(why) => not_this_kind(&origin, why),
                other => other,
            })?;
            let files_base = if kind == Storage::Owncloud {
                Owncloud::new(origin.as_str(), &user_id).files_base()
            } else {
                Nextcloud::new(origin.as_str(), &user_id).files_base()
            };
            let base = Base::parse(&files_base).map_err(Failure::Other)?;
            let session = AppPasswordSession::new(base.clone(), user, secret).map_err(Failure::Address)?;
            (Account { kind, server: origin.to_string(), dav_url: base.url().to_owned(), user: user.to_owned() }, session)
        }
        // OpenCloud: the app token with the login name, the personal space from the Graph API
        // (which also shows the token works), and that space as the WebDAV base.
        Storage::Opencloud => {
            let (origin, origin_base) = origin_of(address)?;
            let mut asking = AppPasswordSession::new(origin_base, user, secret).map_err(Failure::Address)?;
            let (_, drive) = opencloud::personal_space(&mut asking, origin.as_str()).map_err(|why| {
                match sign_in_failure(&asking, origin.as_str(), refused, why) {
                    Failure::NotThisKind(why) => not_this_kind(&origin, why),
                    other => other,
                }
            })?;
            let base = Base::parse(&Opencloud::new(origin.as_str(), &drive.id).files_base()).map_err(Failure::Other)?;
            let session = AppPasswordSession::new(base.clone(), user, secret).map_err(Failure::Address)?;
            (Account { kind, server: origin.to_string(), dav_url: base.url().to_owned(), user: user.to_owned() }, session)
        }
        // CraftCloud's own server signs in through its page in the browser (the device flow).
        Storage::Oxicloud => return Err(Failure::NotAllowed(NO_SUCH_SIGN_IN.into())),
    };
    let base = session.base().clone();
    let profile = profile::for_kind(kind, &base).ok_or_else(|| {
        Failure::NotThisKind(format!("{} isn't an address a {} server has.", base.url(), craftcloud_core::connect::kind_name(kind)))
    })?;
    job.keep(&account, secret)?;
    job.tell(News::SignedIn(account));
    Ok(SignedIn { session, profile })
}

/// The server's own browser sign-in (Nextcloud's Login Flow v2): the browser opens the server's
/// page, the job asks until the person has finished there (or gave up here), and the server
/// hands over an app password made for this device. Then as [`password`].
fn browser(job: &Job, kind: Storage, address: &str) -> Result<(), Failure> {
    allowed(kind)?;
    if kind != Storage::Nextcloud {
        return Err(Failure::NotAllowed(NO_SUCH_SIGN_IN.into()));
    }
    let (origin, _) = origin_of(address)?;
    let mut open = |url: &str| {
        let opened = (job.open)(url);
        job.tell(News::Browser { url: url.to_owned(), opened });
    };
    let grant = nextcloud::sign_in_until(origin.as_str(), &crate::client_name(), &mut open, job.poll_every, Duration::from_secs(20 * 60), &|| {
        !job.is_current()
    })
    .map_err(|why| Failure::Other(format!("The sign-in in the browser didn't finish: {why}.")))?;
    let signed = password(job, kind, origin.as_str(), &grant.login_name, &grant.app_password)?;
    check_after(job, signed)
}

/// The check on connect after a sign-in (read from the settings folder while it is fresh, else
/// run and saved), then the cloud's top-level folders for the folder choice.
fn check_after(job: &Job, signed: SignedIn) -> Result<(), Failure> {
    let SignedIn { session, profile } = signed;
    let (driver, check) = WebDav::connect_watched(session, profile, &job.device, job.dir.as_deref(), job.limits, &mut job.watch());
    checked(job, driver, &check)
}

/// Tells the outcome of a check: the mode its capabilities allow (never the saved word alone),
/// with the folders where there is anything to choose.
fn checked(job: &Job, mut driver: WebDav, check: &StoredCheck) -> Result<(), Failure> {
    job.remember(check);
    let mode = check.capabilities.as_ref().map_or(Mode::Refused, mode_for);
    let folders = if mode == Mode::Refused { Vec::new() } else { folder_names(driver.list("").map_err(|e| Failure::Other(e.to_string()))?) };
    job.tell(News::Checked { mode, folders });
    Ok(())
}

/// The check run now with the saved sign-in (never a saved check read again), and saved.
fn recheck(job: &Job, settings: &ClientSettings) -> Result<(), Failure> {
    let (mut session, profile) = saved_session(&job.stores, settings)?;
    let base = session.base().clone();
    let (verdict, version) = webdav::probe_watched(&mut session, &base, profile.as_ref(), job.limits, &mut job.watch());
    if session.signed_out {
        return Err(Failure::Refused(crate::session::APP_PASSWORD_REFUSED.into()));
    }
    let now = jiff::Timestamp::now().strftime("%Y-%m-%dT%H:%M:%SZ").to_string();
    let check = StoredCheck::from_verdict(&verdict, base.url(), version.as_deref().unwrap_or(""), &now);
    if let Some(dir) = &job.dir
        && let Err(e) = save_check(dir, &check)
    {
        log::warn!("couldn't save the server check: {e}");
    }
    let caps = check.capabilities.clone().unwrap_or_else(craftcloud_core::storage::Capabilities::unknown);
    let driver = WebDav::new(session, caps, &job.device).with_profile(profile);
    checked(job, driver, &check)
}

/// The session and profile the saved settings and the keychain give.
fn saved_session(stores: &Stores, settings: &ClientSettings) -> Result<(AppPasswordSession, Box<dyn ServerProfile>), Failure> {
    experimental::allowed(settings, true).map_err(|why| Failure::NotAllowed(why.to_owned()))?;
    let base = Base::parse(&settings.dav_url).map_err(|e| Failure::Other(format!("the saved WebDAV address: {e}")))?;
    let Some(Credential::AppPassword { user, secret }) = stores(&settings.server).load_credential() else {
        return Err(Failure::Refused(NO_SIGN_IN.into()));
    };
    let session = AppPasswordSession::new(base.clone(), &user, &secret).map_err(Failure::Address)?;
    let profile = profile::for_kind(settings.storage, &base)
        .ok_or_else(|| Failure::Other(format!("the saved WebDAV address {} isn't one this kind of server has", base.url())))?;
    Ok((session, profile))
}

/// "a Nextcloud", "an ownCloud", "an OpenCloud", for "doesn't answer like … server".
fn a_kind(kind: Storage) -> String {
    let name = craftcloud_core::connect::kind_name(kind);
    let article = if name.starts_with(['o', 'O']) { "an" } else { "a" };
    format!("{article} {name}")
}

/// The cloud's top-level folders (not CraftCloud's own), by one listing.
fn top_folders(session: AppPasswordSession) -> Result<Vec<String>, Failure> {
    let mut driver = WebDav::new(session, craftcloud_core::storage::Capabilities::unknown(), "");
    driver.list("").map(folder_names).map_err(|e| Failure::Other(e.to_string()))
}

fn folder_names(entries: Vec<crate::storage::Entry>) -> Vec<String> {
    let mut names: Vec<String> = entries
        .into_iter()
        .filter(|e| e.is_folder && !e.path.is_empty() && !e.path.contains('/') && !craftcloud_core::api::dav::is_craftcloud_internal(&e.path))
        .map(|e| e.path)
        .collect();
    names.sort();
    names
}

/// The user name of the saved sign-in, when it is an app password (for Settings › Account).
pub fn saved_user(credential: &Credential) -> Option<&str> {
    match credential {
        Credential::AppPassword { user, .. } => Some(user),
        Credential::Bearer(_) => None,
    }
}

#[cfg(test)]
mod tests;
