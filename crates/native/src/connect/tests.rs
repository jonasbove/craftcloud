use std::io::Read;
use std::net::TcpListener;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use craftcloud_core::connect::{Ask, Failure, News, Secret};
use craftcloud_core::storage::Mode;
use craftcloud_core::storage::probe::fake::{FakeDav, Flags};
use craftcloud_core::sync::{ClientSettings, Storage};

use super::{Connector, NO_SIGN_IN, NO_SUCH_SIGN_IN, Opener, Stores};
use crate::experimental;
use crate::fake_server::{Answer, FakeServer, Seen};
use crate::secrets::{Credential, TokenStore};
use crate::storage::probe::{Limits, load_check};
use crate::storage::webdav::tests::scripted;

const BASE_PATH: &str = "/remote.php/dav/files/john";

fn quick() -> Limits {
    Limits { settle: Duration::ZERO, ..Limits::default() }
}

/// A connector that keeps sign-ins in `dir` (never the keychain of the computer running the
/// tests) and opens no browser; `opened` counts the addresses it was asked to open.
fn connector(dir: &Path, experimental: bool) -> (Connector, Arc<AtomicUsize>) {
    let folder = dir.to_path_buf();
    let stores: Stores = Arc::new(move |server| TokenStore::file_only(server, &folder));
    let opened = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&opened);
    let open: Opener = Arc::new(move |_| {
        count.fetch_add(1, Ordering::SeqCst);
        true
    });
    let mut c = Connector::with(Some(dir), Arc::new(|| {}), experimental, stores, open);
    c.limits = quick();
    c.poll_every = Duration::from_millis(20);
    (c, opened)
}

/// Polls until `done` says the news is complete (or five seconds have passed).
fn news_until(c: &mut Connector, done: impl Fn(&[News]) -> bool) -> Vec<News> {
    let started = Instant::now();
    let mut all = Vec::new();
    while started.elapsed() < Duration::from_secs(5) {
        all.extend(c.poll());
        if done(&all) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    all
}

fn ended(news: &[News]) -> bool {
    news.iter().any(|n| matches!(n, News::Checked { .. } | News::Failed(_) | News::Detected(_) | News::Folders(_)))
}

fn nextcloud(flags: Flags) -> (FakeServer, Arc<Mutex<FakeDav>>) {
    let (server, dav) = scripted(Flags { nextcloud: true, ..flags });
    dav.lock().unwrap().origin = server.url.clone();
    (server, dav)
}

fn password(kind: Storage, address: &str) -> Ask {
    Ask::Password { kind, address: address.to_owned(), user: "john".into(), secret: Secret("SECRET-app-pw".into()) }
}

fn saved(dir: &Path, server: &str) -> Option<Credential> {
    TokenStore::file_only(server, dir).load_credential()
}

/// Another WebDAV server: the password is tried with one listing, the sign-in kept, the check
/// run with its steps told, and the folders listed. The secret appears in no news.
#[test]
fn a_webdav_sign_in_is_kept_checked_and_lists_the_folders() {
    let (server, dav) = scripted(Flags::default());
    dav.lock().unwrap().add_folder("Documents", None);
    dav.lock().unwrap().add_folder("Photos", None);
    let dir = tempfile::tempdir().unwrap();
    let (mut c, _) = connector(dir.path(), true);
    let address = format!("{}{BASE_PATH}/", server.url);
    c.ask(password(Storage::Webdav, &address), &ClientSettings::default(), "Laptop");
    let news = news_until(&mut c, ended);
    let News::SignedIn(account) = &news[0] else { panic!("{news:?}") };
    assert_eq!(
        (account.kind, account.server.as_str(), account.dav_url.as_str(), account.user.as_str()),
        (Storage::Webdav, server.url.as_str(), address.as_str(), "john")
    );
    let steps: Vec<u8> = news.iter().filter_map(|n| if let News::Checking { number, of: 20, .. } = n { Some(*number) } else { None }).collect();
    assert_eq!(steps.first(), Some(&1), "{news:?}");
    assert_eq!(steps.last(), Some(&20));
    assert!(steps.windows(2).all(|w| w[0] < w[1]), "each step told once, in order: {steps:?}");
    assert_eq!(news.last(), Some(&News::Checked { mode: Mode::TwoWay, folders: vec!["Documents".into(), "Photos".into()] }));
    assert!(!format!("{news:?}").contains("SECRET-app-pw"));
    assert_eq!(saved(dir.path(), &server.url), Some(Credential::AppPassword { user: "john".into(), secret: "SECRET-app-pw".into() }));
    let check = load_check(dir.path()).expect("the check is saved");
    assert_eq!((check.mode, check.server.as_str()), (Mode::TwoWay, address.as_str()));
    assert_eq!(c.check().map(|c| c.checks.len()), Some(18), "Settings › Server reads the same check");
}

/// A server that ignores a write guard is download only; one that lists files without a version
/// tag is refused, with the reason kept for the panel.
#[test]
fn the_check_says_download_only_or_not_possible() {
    for (flags, mode) in [
        (Flags { ignores_if_none_match: true, ..Flags::default() }, Mode::DownloadOnly),
        (Flags { no_file_etags: true, ..Flags::default() }, Mode::Refused),
    ] {
        let (server, dav) = scripted(flags);
        dav.lock().unwrap().add_folder("Documents", None);
        let dir = tempfile::tempdir().unwrap();
        let (mut c, _) = connector(dir.path(), true);
        c.ask(password(Storage::Webdav, &format!("{}{BASE_PATH}/", server.url)), &ClientSettings::default(), "Laptop");
        let news = news_until(&mut c, ended);
        let folders = if mode == Mode::Refused { Vec::new() } else { vec!["Documents".to_owned()] };
        assert_eq!(news.last(), Some(&News::Checked { mode, folders }), "{news:?}");
        let check = c.check().unwrap();
        if mode == Mode::Refused {
            assert!(check.refused_because.as_deref().unwrap_or("").contains("without a version tag"), "{check:?}");
            assert!(craftcloud_core::connect::not_possible_words(Some(&check)).contains("it lists files without a version tag"));
        } else {
            assert!(craftcloud_core::connect::download_only_words(check.capabilities.as_ref()).starts_with("This server overwrote a file"));
        }
    }
}

/// A password never travels over plain http to another computer: refused with the session's own
/// words before anything is sent, and nothing is kept.
#[test]
fn a_password_is_never_sent_over_plain_http_to_another_computer() {
    let dir = tempfile::tempdir().unwrap();
    let (mut c, _) = connector(dir.path(), true);
    c.ask(password(Storage::Webdav, "http://cloud.example.org/dav/"), &ClientSettings::default(), "Laptop");
    let news = news_until(&mut c, ended);
    assert_eq!(
        news,
        [News::Failed(Failure::Address(
            "http://cloud.example.org/dav/ isn't https: a password is never sent over plain http to another computer".into()
        ))]
    );
    c.ask(password(Storage::Nextcloud, "http://cloud.example.org"), &ClientSettings::default(), "Laptop");
    let news = news_until(&mut c, ended);
    assert!(matches!(&news[..], [News::Failed(Failure::Address(why))] if why.contains("a password is never sent over plain http")), "{news:?}");
    assert!(saved(dir.path(), "http://cloud.example.org").is_none());
}

/// A wrong password: the server's 401 is said as that, and no sign-in is kept.
#[test]
fn a_refused_password_is_said_and_nothing_is_kept() {
    let server = FakeServer::start(|_: &Seen| (401, String::new()));
    let dir = tempfile::tempdir().unwrap();
    let (mut c, _) = connector(dir.path(), true);
    let address = format!("{}/dav/", server.url);
    c.ask(password(Storage::Webdav, &address), &ClientSettings::default(), "Laptop");
    let news = news_until(&mut c, ended);
    assert_eq!(news, [News::Failed(Failure::Refused(format!("{address} refused the user name or password.")))]);
    assert!(saved(dir.path(), &server.url).is_none());
    assert!(load_check(dir.path()).is_none(), "no check without a sign-in");
    // A server that isn't WebDAV at all says so, differently.
    let other = FakeServer::start(|_: &Seen| (200, "<html>".into()));
    c.ask(password(Storage::Webdav, &format!("{}/dav/", other.url)), &ClientSettings::default(), "Laptop");
    let news = news_until(&mut c, ended);
    assert!(matches!(&news[..], [News::Failed(Failure::NotThisKind(why))] if why.contains("doesn't answer like a WebDAV server")), "{news:?}");
}

/// A server that takes the connection and never answers: the ask returns at once, the window's
/// polls return at once with nothing, and Cancel returns at once. Nothing waits on the server.
#[test]
fn a_server_that_never_answers_never_holds_the_caller() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let held = std::thread::spawn(move || {
        // Take the connection, read what comes, answer nothing, for as long as the test runs.
        let mut kept = Vec::new();
        listener.set_nonblocking(true).unwrap();
        let until = Instant::now() + Duration::from_millis(800);
        while Instant::now() < until {
            if let Ok((mut conn, _)) = listener.accept() {
                let _ = conn.set_read_timeout(Some(Duration::from_millis(10)));
                let _ = conn.read(&mut [0u8; 512]);
                kept.push(conn);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        kept.len()
    });
    let dir = tempfile::tempdir().unwrap();
    let (mut c, _) = connector(dir.path(), true);
    for ask in [
        Ask::Detect { address: address.clone() },
        password(Storage::Webdav, &format!("{address}/dav/")),
        Ask::Browser { kind: Storage::Nextcloud, address: address.clone() },
    ] {
        let started = Instant::now();
        c.ask(ask, &ClientSettings::default(), "Laptop");
        for _ in 0..50 {
            assert!(c.poll().is_empty(), "no answer yet");
            std::thread::sleep(Duration::from_millis(2));
        }
        c.cancel();
        assert!(started.elapsed() < Duration::from_millis(600), "the caller was held for {:?}", started.elapsed());
    }
    assert!(held.join().unwrap() >= 1, "the server was reached, and never answered");
    assert!(saved(dir.path(), &address).is_none());
}

/// Nextcloud's own browser sign-in: the address is opened and told, the flow is asked until the
/// person has finished, and the app password the server made is kept and checked with the
/// Nextcloud profile (the server's own trash and versions).
#[test]
fn a_nextcloud_signs_in_in_the_browser() {
    let (server, dav) = nextcloud(Flags { login_flow_ready_after: 3, ..Flags::default() });
    dav.lock().unwrap().add_folder("Documents", None);
    let dir = tempfile::tempdir().unwrap();
    let (mut c, opened) = connector(dir.path(), true);
    c.ask(Ask::Detect { address: server.url.clone() }, &ClientSettings::default(), "Laptop");
    let news = news_until(&mut c, ended);
    let [News::Detected(Some(found))] = &news[..] else { panic!("{news:?}") };
    assert_eq!((found.kind, found.name.as_str()), (Storage::Nextcloud, "Nextcloud 31.0.14"));

    c.ask(Ask::Browser { kind: Storage::Nextcloud, address: server.url.clone() }, &ClientSettings::default(), "Laptop");
    let news = news_until(&mut c, ended);
    assert_eq!(news[0], News::Browser { url: format!("{}/login/v2/flow/fake-flow-token", server.url), opened: true });
    assert_eq!(opened.load(Ordering::SeqCst), 1);
    let News::SignedIn(account) = &news[1] else { panic!("{news:?}") };
    assert_eq!(
        (account.kind, account.dav_url.as_str(), account.user.as_str()),
        (Storage::Nextcloud, format!("{}{BASE_PATH}/", server.url).as_str(), "john")
    );
    assert_eq!(news.last(), Some(&News::Checked { mode: Mode::TwoWay, folders: vec!["Documents".into()] }));
    assert_eq!(saved(dir.path(), &server.url), Some(Credential::AppPassword { user: "john".into(), secret: "fake-app-password".into() }));
    let check = c.check().unwrap();
    let row = |what: &str| check.checks.iter().find(|r| r.check.starts_with(what)).map(|r| r.result.clone()).unwrap_or_default();
    assert_eq!(row("Where a delete goes"), "the server's own trash");
    assert_eq!(row("Where the bytes"), "the server's own versions");
}

/// Cancel while the browser sign-in waits: the job stops asking, and even though the server
/// would have handed over an app password a moment later, none is kept and no news comes.
#[test]
fn a_sign_in_that_was_cancelled_keeps_nothing() {
    let (server, _dav) = nextcloud(Flags { login_flow_ready_after: 4, ..Flags::default() });
    let dir = tempfile::tempdir().unwrap();
    let (mut c, _) = connector(dir.path(), true);
    c.ask(Ask::Browser { kind: Storage::Nextcloud, address: server.url.clone() }, &ClientSettings::default(), "Laptop");
    let news = news_until(&mut c, |n| !n.is_empty());
    assert!(matches!(&news[..], [News::Browser { .. }]), "{news:?}");
    c.cancel();
    let polls_then = server.count("POST", "/login/v2/poll");
    std::thread::sleep(Duration::from_millis(300));
    assert!(c.poll().is_empty(), "a cancelled job tells nothing");
    assert!(server.count("POST", "/login/v2/poll") <= polls_then + 1, "the job stopped asking");
    assert!(saved(dir.path(), &server.url).is_none(), "no sign-in is kept after Cancel");
    assert!(load_check(dir.path()).is_none());
}

/// A newer ask gives up the one before it: only the newer one's news comes.
#[test]
fn a_new_ask_gives_up_the_one_before() {
    let (slow, _dav) = nextcloud(Flags::default());
    let (server, _dav2) = scripted(Flags::default());
    let dir = tempfile::tempdir().unwrap();
    let (mut c, _) = connector(dir.path(), true);
    c.ask(Ask::Browser { kind: Storage::Nextcloud, address: slow.url.clone() }, &ClientSettings::default(), "Laptop");
    c.ask(password(Storage::Webdav, &format!("{}{BASE_PATH}/", server.url)), &ClientSettings::default(), "Laptop");
    let news = news_until(&mut c, ended);
    assert!(news.iter().all(|n| !matches!(n, News::Browser { .. })), "{news:?}");
    assert!(matches!(news.last(), Some(News::Checked { mode: Mode::TwoWay, .. })));
}

/// "Check again" probes the server anew although a fresh check is saved, and saves the new one.
#[test]
fn check_again_probes_instead_of_reading_the_saved_check() {
    let (server, dav) = scripted(Flags::default());
    let dir = tempfile::tempdir().unwrap();
    let (mut c, _) = connector(dir.path(), true);
    let address = format!("{}{BASE_PATH}/", server.url);
    c.ask(password(Storage::Webdav, &address), &ClientSettings::default(), "Laptop");
    news_until(&mut c, ended);
    let settings = ClientSettings { server: server.url.clone(), storage: Storage::Webdav, dav_url: address.clone(), ..ClientSettings::default() };
    // The server changed since: it now ignores a guard. Only a real probe can see that.
    dav.lock().unwrap().flags.ignores_if_none_match = true;
    c.ask(Ask::Recheck, &settings, "Laptop");
    let news = news_until(&mut c, ended);
    assert!(news.iter().any(|n| matches!(n, News::Checking { number: 4, .. })), "the steps run again: {news:?}");
    assert!(matches!(news.last(), Some(News::Checked { mode: Mode::DownloadOnly, .. })), "{news:?}");
    assert_eq!(load_check(dir.path()).map(|c| c.mode), Some(Mode::DownloadOnly));
    assert_eq!(c.check().map(|c| c.mode), Some(Mode::DownloadOnly));

    // The folders alone, with the saved sign-in.
    dav.lock().unwrap().add_folder("Music", None);
    c.ask(Ask::Folders, &settings, "Laptop");
    assert_eq!(news_until(&mut c, ended), [News::Folders(Ok(vec!["Music".into()]))]);

    // Signed out since (the sign-in is gone from the keychain): said, nothing probed.
    TokenStore::file_only(&server.url, dir.path()).delete();
    c.ask(Ask::Recheck, &settings, "Laptop");
    assert_eq!(news_until(&mut c, ended), [News::Failed(Failure::Refused(NO_SIGN_IN.into()))]);
}

/// Without the opt-in nothing is sent and every ask answers the refusal, for every kind.
#[test]
fn nothing_runs_without_the_opt_in() {
    let (server, _dav) = nextcloud(Flags::default());
    let dir = tempfile::tempdir().unwrap();
    let (mut c, opened) = connector(dir.path(), false);
    for ask in [
        Ask::Detect { address: server.url.clone() },
        Ask::Browser { kind: Storage::Nextcloud, address: server.url.clone() },
        password(Storage::Webdav, &format!("{}{BASE_PATH}/", server.url)),
        password(Storage::Owncloud, &server.url),
        password(Storage::Opencloud, &server.url),
        Ask::Recheck,
        Ask::Folders,
    ] {
        c.ask(ask, &ClientSettings::default(), "Laptop");
        assert_eq!(c.poll(), [News::Failed(Failure::NotAllowed(experimental::REFUSED.into()))]);
    }
    std::thread::sleep(Duration::from_millis(100));
    assert!(server.seen().is_empty(), "nothing was sent: {:?}", server.seen());
    assert_eq!(opened.load(Ordering::SeqCst), 0);
    assert!(saved(dir.path(), &server.url).is_none());
}

/// A sign-in a kind doesn't have (a password form for CraftCloud's own server, a browser sign-in
/// for ownCloud or OpenCloud) is refused before anything is sent; the window never asks for one.
#[test]
fn a_sign_in_a_kind_does_not_have_is_refused() {
    let server = FakeServer::start(|_: &Seen| (500, String::new()));
    let dir = tempfile::tempdir().unwrap();
    let (mut c, opened) = connector(dir.path(), true);
    for ask in [
        password(Storage::Oxicloud, &server.url),
        Ask::Browser { kind: Storage::Owncloud, address: server.url.clone() },
        Ask::Browser { kind: Storage::Opencloud, address: server.url.clone() },
    ] {
        c.ask(ask.clone(), &ClientSettings::default(), "Laptop");
        assert_eq!(news_until(&mut c, ended), [News::Failed(Failure::NotAllowed(NO_SUCH_SIGN_IN.into()))], "{ask:?}");
    }
    assert!(server.seen().is_empty(), "nothing was sent: {:?}", server.seen());
    assert_eq!(opened.load(Ordering::SeqCst), 0);
}

/// An ownCloud-shaped scripted server (`/remote.php/dav/files/john`).
fn owncloud() -> (FakeServer, Arc<Mutex<FakeDav>>) {
    let (server, dav) = scripted(Flags { owncloud: true, ..Flags::default() });
    dav.lock().unwrap().origin = server.url.clone();
    (server, dav)
}

/// The scripted OpenCloud's personal space (its base path's last segment is the drive id).
const DRIVE: &str = "5d90215b$4ed81edc";

/// An OpenCloud-shaped scripted server, its personal space the base, as the flags say.
fn opencloud(flags: Flags) -> (FakeServer, Arc<Mutex<FakeDav>>) {
    let dav = Arc::new(Mutex::new(FakeDav::new(&format!("/remote.php/dav/spaces/{DRIVE}"), Flags { opencloud: true, ..flags })));
    let shared = Arc::clone(&dav);
    let server = FakeServer::start_full(move |seen: &Seen| {
        let mut dav = shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let resp = dav.answer(&seen.method, &seen.path, &seen.headers, seen.body.as_bytes());
        let mut answer = Answer::new(resp.status, String::from_utf8_lossy(&resp.body).into_owned());
        for (name, value) in resp.headers {
            answer = answer.header(&name, value);
        }
        answer
    });
    dav.lock().unwrap().origin = server.url.clone();
    (server, dav)
}

/// ownCloud, as `craftcloud login --kind owncloud` does it: detected by its `status.php`, signed in
/// with the user name and an app password (one request shows they work and gives the user id),
/// kept, and checked with the ownCloud profile (the server's own trash and versions), two-way.
#[test]
fn an_owncloud_is_detected_signed_in_with_an_app_password_and_checked() {
    let (server, dav) = owncloud();
    dav.lock().unwrap().add_folder("Documents", None);
    let dir = tempfile::tempdir().unwrap();
    let (mut c, opened) = connector(dir.path(), true);
    c.ask(Ask::Detect { address: server.url.clone() }, &ClientSettings::default(), "Laptop");
    let news = news_until(&mut c, ended);
    let [News::Detected(Some(found))] = &news[..] else { panic!("{news:?}") };
    assert_eq!(found.kind, Storage::Owncloud);
    assert!(found.name.starts_with("ownCloud 10"), "{found:?}");

    c.ask(password(Storage::Owncloud, &server.url), &ClientSettings::default(), "Laptop");
    let news = news_until(&mut c, ended);
    let News::SignedIn(account) = &news[0] else { panic!("{news:?}") };
    assert_eq!(
        (account.kind, account.server.as_str(), account.dav_url.as_str(), account.user.as_str()),
        (Storage::Owncloud, server.url.as_str(), format!("{}{BASE_PATH}/", server.url).as_str(), "john")
    );
    assert_eq!(news.last(), Some(&News::Checked { mode: Mode::TwoWay, folders: vec!["Documents".into()] }), "{news:?}");
    assert!(!format!("{news:?}").contains("SECRET-app-pw"));
    assert_eq!(opened.load(Ordering::SeqCst), 0, "no browser");
    assert_eq!(saved(dir.path(), &server.url), Some(Credential::AppPassword { user: "john".into(), secret: "SECRET-app-pw".into() }));
    let check = c.check().unwrap();
    let row = |what: &str| check.checks.iter().find(|r| r.check.starts_with(what)).map(|r| r.result.clone()).unwrap_or_default();
    assert_eq!(row("Where a delete goes"), "the server's own trash");
    assert_eq!(row("Where the bytes"), "the server's own versions");
    // The engine's driver from the saved settings gets the ownCloud profile too.
    let settings =
        ClientSettings { server: server.url.clone(), storage: Storage::Owncloud, dav_url: account.dav_url.clone(), ..ClientSettings::default() };
    let (driver, check) = c.driver(&settings, "Laptop")().unwrap();
    assert_eq!((driver.base().url(), check.mode), (account.dav_url.as_str(), Mode::TwoWay));
}

/// OpenCloud, as `craftcloud login --kind opencloud` does it: detected, signed in with the user
/// name and an app token, the personal space from the Graph API as the WebDAV base, and checked
/// with the OpenCloud profile: download only even though this server honours every guard the
/// check tries (the profile's ceiling, § 16, Q1), its reason kept for the panel.
#[test]
fn an_opencloud_is_signed_in_with_an_app_token_and_is_download_only() {
    let (server, dav) = opencloud(Flags::default());
    dav.lock().unwrap().add_folder("Documents", None);
    let dir = tempfile::tempdir().unwrap();
    let (mut c, opened) = connector(dir.path(), true);
    c.ask(Ask::Detect { address: server.url.clone() }, &ClientSettings::default(), "Laptop");
    let news = news_until(&mut c, ended);
    let [News::Detected(Some(found))] = &news[..] else { panic!("{news:?}") };
    assert_eq!((found.kind, found.name.as_str()), (Storage::Opencloud, "OpenCloud 9.1.1"));

    let token =
        Ask::Password { kind: Storage::Opencloud, address: server.url.clone(), user: "john".into(), secret: Secret("SECRET-app-token".into()) };
    c.ask(token, &ClientSettings::default(), "Laptop");
    let news = news_until(&mut c, ended);
    let News::SignedIn(account) = &news[0] else { panic!("{news:?}") };
    let space = format!("{}/remote.php/dav/spaces/{DRIVE}/", server.url);
    assert_eq!(
        (account.kind, account.server.as_str(), account.dav_url.as_str(), account.user.as_str()),
        (Storage::Opencloud, server.url.as_str(), space.as_str(), "john")
    );
    assert_eq!(news.last(), Some(&News::Checked { mode: Mode::DownloadOnly, folders: vec!["Documents".into()] }), "{news:?}");
    assert!(!format!("{news:?}").contains("SECRET-app-token"));
    assert_eq!(opened.load(Ordering::SeqCst), 0, "no browser");
    assert_eq!(saved(dir.path(), &server.url), Some(Credential::AppPassword { user: "john".into(), secret: "SECRET-app-token".into() }));
    let check = c.check().unwrap();
    let caps = check.capabilities.clone().unwrap();
    assert_eq!(caps.lowered.as_ref().map(|l| l.to), Some(Mode::DownloadOnly));
    let words = craftcloud_core::connect::download_only_words(Some(&caps));
    assert!(words.starts_with("OpenCloud's write guards don't hold under a race"), "{words}");
    assert!(check.checks.iter().any(|r| r.check == "Known about this kind of server"), "{:?}", check.checks);
    assert_eq!(load_check(dir.path()).map(|c| c.mode), Some(Mode::DownloadOnly));
    // Measured as the real one is (`If-None-Match: *` ignored): the measured cause leads.
    let (server, _dav) = opencloud(Flags { ignores_if_none_match: true, ..Flags::default() });
    let dir = tempfile::tempdir().unwrap();
    let (mut c, _) = connector(dir.path(), true);
    c.ask(password(Storage::Opencloud, &server.url), &ClientSettings::default(), "Laptop");
    let news = news_until(&mut c, ended);
    assert!(matches!(news.last(), Some(News::Checked { mode: Mode::DownloadOnly, .. })), "{news:?}");
    let words = craftcloud_core::connect::download_only_words(c.check().unwrap().capabilities.as_ref());
    assert!(words.starts_with("This server overwrote a file it was asked to leave alone"), "{words}");
}

/// A refused app password (ownCloud) or app token (OpenCloud) is said in the kind's own word, and
/// nothing is kept or checked; a missing one names where it is made.
#[test]
fn a_refused_app_password_or_token_is_said_and_nothing_is_kept() {
    let server = FakeServer::start(|_: &Seen| (401, String::new()));
    let dir = tempfile::tempdir().unwrap();
    let (mut c, _) = connector(dir.path(), true);
    for (kind, word) in [(Storage::Owncloud, "app password"), (Storage::Opencloud, "app token")] {
        c.ask(password(kind, &server.url), &ClientSettings::default(), "Laptop");
        let news = news_until(&mut c, ended);
        assert_eq!(news, [News::Failed(Failure::Refused(format!("{} refused the user name or {word}.", server.url)))], "{kind:?}");
        assert!(!format!("{news:?}").contains("SECRET-app-pw"));
    }
    assert!(saved(dir.path(), &server.url).is_none());
    assert!(load_check(dir.path()).is_none(), "no check without a sign-in");
    for (kind, said) in [
        (Storage::Owncloud, "Type the app password you made in ownCloud under Settings › Security."),
        (Storage::Opencloud, "Type the app token you made in OpenCloud under Account › App Tokens."),
    ] {
        let empty = Ask::Password { kind, address: server.url.clone(), user: "john".into(), secret: Secret(String::new()) };
        c.ask(empty, &ClientSettings::default(), "Laptop");
        assert_eq!(news_until(&mut c, ended), [News::Failed(Failure::Address(said.into()))]);
    }
    // A password over plain http to another computer is refused for these kinds too.
    for kind in [Storage::Owncloud, Storage::Opencloud] {
        c.ask(password(kind, "http://cloud.example.org"), &ClientSettings::default(), "Laptop");
        let news = news_until(&mut c, ended);
        assert!(matches!(&news[..], [News::Failed(Failure::Address(why))] if why.contains("never sent over plain http")), "{news:?}");
    }
}

/// The engine's driver comes from the saved settings and sign-in, on the engine's thread.
#[test]
fn the_sync_driver_is_made_from_the_saved_sign_in() {
    let (server, _dav) = scripted(Flags::default());
    let dir = tempfile::tempdir().unwrap();
    let (mut c, _) = connector(dir.path(), true);
    let address = format!("{}{BASE_PATH}/", server.url);
    let settings = ClientSettings { server: server.url.clone(), storage: Storage::Webdav, dav_url: address.clone(), ..ClientSettings::default() };
    assert_eq!(c.driver(&settings, "Laptop")().err(), Some(NO_SIGN_IN.to_owned()), "not signed in yet");
    c.ask(password(Storage::Webdav, &address), &ClientSettings::default(), "Laptop");
    news_until(&mut c, ended);
    c.forget_check();
    let (driver, check) = c.driver(&settings, "Laptop")().unwrap();
    assert_eq!((driver.base().url(), check.mode), (address.as_str(), Mode::TwoWay));
    assert!(c.check().is_some(), "remembered for Settings › Server");
}

/// Detection only names a server that says what it is: a plain WebDAV server is none this build
/// knows (the person picks "Other WebDAV server"), and an address that isn't one says why.
#[test]
fn detection_names_only_a_server_it_knows() {
    let (server, _dav) = scripted(Flags::default());
    let dir = tempfile::tempdir().unwrap();
    let (mut c, _) = connector(dir.path(), true);
    c.ask(Ask::Detect { address: server.url.clone() }, &ClientSettings::default(), "Laptop");
    assert_eq!(news_until(&mut c, ended), [News::Detected(None)]);
    c.ask(Ask::Detect { address: "ftp://cloud.example.org".into() }, &ClientSettings::default(), "Laptop");
    let news = news_until(&mut c, ended);
    assert!(matches!(&news[..], [News::Failed(Failure::Address(_))]), "{news:?}");
}
