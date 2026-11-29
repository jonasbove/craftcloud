//! Other kinds of server in the window (docs/WEBDAV-STORAGE.md § 11): every new state, drawn and
//! clicked through a host that records what was asked of it; that nothing of it shows without the
//! opt-in; and the scenes the shots render beside the design frames.

use craftcloud_core::connect::{Account, Ask, Event, Failure, Flow, Found, News};
use craftcloud_core::http::HttpResponse;
use craftcloud_core::storage::probe::{Step, StepResult, StoredCheck, checks};
use craftcloud_core::storage::{Capabilities, Checksum, DeleteGuard, FolderEtags, Guard, MissingParent, Mode, Quota, Trash, Versions, mode_for};
use craftcloud_core::sync::{ActivityEvent, ActivityKind, ClientSettings, Storage, SyncProgress, SyncState};
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

use super::shots::Scene;
use super::tests::FakeDesktop;
use super::{DesktopApp, Overlay, Screen, Tab};

type App = DesktopApp<FakeDesktop>;
type H = Harness<'static, App>;

const HOST: &str = "cloud.example.org";
const SERVER: &str = "https://cloud.example.org";
const PLAIN_HTTP: &str = "http://cloud.example.org/dav/ isn't https: a password is never sent over plain http to another computer";

/// The window as `main` makes it (the craft-ui runtime installed, as `tests::window`), one pass run.
fn harness(app: App) -> H {
    let mut h = super::tests::window(app);
    h.run();
    h
}

/// [`harness`] at another window size, with `steps` passes run.
fn harness_at(app: App, size: egui::Vec2, steps: usize) -> H {
    let mut h =
        Harness::builder().with_context_setup(crate::framework::install_headless).with_size(size).build_ui_state(|ui, app: &mut App| app.ui(ui), app);
    crate::framework::before_input(&h.ctx);
    h.run_steps(steps);
    h
}

fn nextcloud() -> Found {
    Found { kind: Storage::Nextcloud, name: "Nextcloud 31.0.14".into() }
}

fn owncloud() -> Found {
    Found { kind: Storage::Owncloud, name: "ownCloud 10.15.3".into() }
}

fn opencloud() -> Found {
    Found { kind: Storage::Opencloud, name: "OpenCloud 9.1.1".into() }
}

fn account(kind: Storage) -> Account {
    let dav_url = match kind {
        Storage::Webdav => format!("{SERVER}/dav/"),
        Storage::Opencloud => format!("{SERVER}/remote.php/dav/spaces/5d90215b$4ed81edc/"),
        _ => format!("{SERVER}/remote.php/dav/files/john/"),
    };
    Account { kind, server: SERVER.into(), dav_url, user: "john".into() }
}

/// The OpenCloud profile's ceiling (`craftcloud_native::storage::profile::opencloud::LOWERED_WHY`).
const OPENCLOUD_WHY: &str = "OpenCloud's write guards don't hold under a race (two guarded uploads or moves at once can both succeed; reva#959, reva#961), which the check can't measure, so nothing is written to it until that is fixed upstream";

/// What the check records on an OpenCloud: `caps` as measured, with the profile's ceiling.
fn opencloud_check(caps: Capabilities) -> StoredCheck {
    let lowered = Some(craftcloud_core::storage::Lowered { to: Mode::DownloadOnly, why: OPENCLOUD_WHY.into() });
    check_of(Capabilities { lowered, quota: Quota::WebDavProps, ..caps }, "9.1.1", &account(Storage::Opencloud).dav_url)
}

/// An OpenCloud as it measures today (`If-None-Match: *` ignored, § 5), the frame's case.
fn opencloud_measured_check() -> StoredCheck {
    opencloud_check(Capabilities { create_if_absent: Guard::Ignored, ..nextcloud_caps() })
}

/// An OpenCloud that passes every step: download only by the ceiling alone.
fn opencloud_ceiling_check() -> StoredCheck {
    opencloud_check(nextcloud_caps())
}

/// What the check measures on a Nextcloud 31 (§ 5).
fn nextcloud_caps() -> Capabilities {
    Capabilities {
        delete_if_match: DeleteGuard::Honoured,
        folder_etags: FolderEtags::Follow,
        missing_parent: MissingParent::NotFound,
        depth_infinity: true,
        file_ids: true,
        checksums: Some(Checksum::Sha1),
        trash: Trash::Server,
        versions: Versions::Server,
        quota: Quota::Ocs,
        ..Capabilities::oxicloud()
    }
}

fn check_of(caps: Capabilities, version: &str, dav_url: &str) -> StoredCheck {
    StoredCheck {
        checked_at: "2026-11-18T10:00:00Z".into(),
        server: dav_url.into(),
        server_version: version.into(),
        measured: true,
        mode: mode_for(&caps),
        checks: checks(&caps),
        capabilities: Some(caps),
        ..StoredCheck::default()
    }
}

fn two_way_check() -> StoredCheck {
    check_of(nextcloud_caps(), "31.0.14.1", &account(Storage::Nextcloud).dav_url)
}

/// A server that ignores `If-None-Match: *` (OpenCloud, § 5): download only.
fn download_only_check() -> StoredCheck {
    check_of(Capabilities { create_if_absent: Guard::Ignored, quota: Quota::WebDavProps, ..nextcloud_caps() }, "", &account(Storage::Webdav).dav_url)
}

/// A server whose listing has no version tags: refused at step 3, with the steps that ran.
fn refused_check() -> StoredCheck {
    let step =
        |step: Step, result: &str, ok: bool| StepResult { step, number: step.number(), what: step.what().to_owned(), result: result.into(), ok };
    StoredCheck {
        checked_at: "2026-11-18T10:00:00Z".into(),
        server: account(Storage::Webdav).dav_url,
        measured: true,
        mode: Mode::Refused,
        steps: vec![
            step(Step::Listings, "listed (207), CraftCloud's own folder made", true),
            step(Step::ProbeFolder, "made (201)", true),
            step(Step::Create, "created (201), but the listing shows no version tag", false),
        ],
        refused_because: Some("the file is listed without a version tag (ETag), so a change could never be told from a copy".into()),
        ..StoredCheck::default()
    }
}

fn flow(events: impl IntoIterator<Item = Event>) -> Flow {
    let mut flow = Flow::default();
    for event in events {
        flow.on(event);
    }
    flow
}

fn found_events() -> Vec<Event> {
    vec![Event::Look, Event::News(News::Detected(Some(nextcloud())))]
}

fn form_events(kind: Storage) -> Vec<Event> {
    let mut events = found_events();
    events.extend([Event::PickOther, Event::Choose(kind), Event::Continue]);
    events
}

/// The way to a kind's form when the client found that kind at the address.
fn found_form_events(found: Found) -> Vec<Event> {
    vec![Event::Look, Event::News(News::Detected(Some(found))), Event::Continue]
}

fn checked_events(kind: Storage, mode: Mode) -> Vec<Event> {
    let mut events = form_events(kind);
    events.extend([
        Event::Continue,
        Event::News(News::SignedIn(account(kind))),
        Event::News(News::Checked { mode, folders: vec!["Documents".into(), "Photos".into()] }),
    ]);
    events
}

/// A client with other kinds of server switched on, at the stage these events lead to.
fn at(events: Vec<Event>) -> App {
    let mut app = DesktopApp::new(&egui::Context::default(), FakeDesktop::with_others(), ClientSettings::default(), None);
    app.form.server = SERVER.into();
    app.typed = craftcloud_core::ServerUrl::parse(SERVER).ok();
    app.flow = flow(events);
    app.screen = Screen::Server;
    app
}

/// [`at`], signed in to `kind` (the settings name it, as after [`News::SignedIn`]).
fn signed_in_at(kind: Storage, events: Vec<Event>, check: Option<StoredCheck>) -> App {
    let mut app = at(events);
    let account = account(kind);
    app.settings.server = account.server.clone();
    app.settings.storage = kind;
    app.settings.dav_url = account.dav_url;
    app.server = craftcloud_core::ServerUrl::parse(SERVER).ok();
    app.app_user = Some("john".into());
    app.host.check = check;
    app
}

fn fill(app: &mut App, kind: Storage) {
    if kind == Storage::Webdav {
        app.form.address = format!("{SERVER}/dav/");
    }
    app.form.user = "john".into();
    app.form.secret = "SECRET-app-pw".into();
    app.form.focused = true;
}

fn event(time: &str, kind: ActivityKind, path: &str, size: Option<u64>, detail: &str) -> ActivityEvent {
    ActivityEvent { at: 0, time: time.into(), date: "2026-11-13".into(), kind, path: path.into(), size, detail: detail.into() }
}

/// Syncing with another kind of server, in `mode`.
fn syncing(kind: Storage, mode: Mode, check: StoredCheck) -> App {
    let mut app = signed_in_at(kind, Vec::new(), Some(check));
    app.settings.local_folder = "/home/john/CraftCloud".into();
    app.screen = Screen::Main(Tab::Activity);
    let mut p = SyncProgress { state: SyncState::UpToDate, mode: Some(mode), cycles: 3, last_synced: Some(1_794_569_880), ..SyncProgress::default() };
    for e in [
        event("11:47", ActivityKind::Down, "Projects/Studio/Floorplan.dwg", Some(3_400_000), ""),
        event("12:05", ActivityKind::Down, "Photos/2026/IMG_2041.CR3", Some(28_600_000), ""),
        event("14:05", ActivityKind::Skipped, "Notes/Ideas.md", None, "changed on this computer, not uploaded: this server only syncs downwards"),
        event("14:20", ActivityKind::Down, "Design/Poster.psd", Some(42_100_000), ""),
        event("14:32", ActivityKind::Down, "Documents/Reports/Q3 report.docx", Some(248_000), ""),
    ] {
        p.record(e);
    }
    app.host.progress = p;
    app
}

/// The new screens, for the shots (`shots.rs` renders them after the existing ones).
pub(super) fn scenes() -> Vec<Scene> {
    vec![
        ("connect-other-kinds", || {
            let mut app = at(Vec::new());
            app.screen = Screen::Connect(crate::connect::ConnectScreen::new(SERVER));
            app
        }),
        ("connect-found", || at(found_events())),
        ("connect-kind", || {
            let mut events = found_events();
            events.extend([Event::PickOther, Event::Choose(Storage::Webdav)]);
            at(events)
        }),
        ("connect-webdav", || {
            let mut app = at(form_events(Storage::Webdav));
            fill(&mut app, Storage::Webdav);
            app
        }),
        ("connect-webdav-plain-http", || {
            let mut app = at(form_events(Storage::Webdav));
            fill(&mut app, Storage::Webdav);
            app.form.address = "http://cloud.example.org/dav/".into();
            app.error = Some(PLAIN_HTTP.into());
            app
        }),
        ("connect-webdav-refused", || {
            let mut app = at(form_events(Storage::Webdav));
            fill(&mut app, Storage::Webdav);
            app.error = Some(format!("{SERVER}/dav/ refused the user name or password."));
            app
        }),
        ("connect-webdav-signing-in", || {
            let mut events = form_events(Storage::Webdav);
            events.push(Event::Continue);
            let mut app = at(events);
            fill(&mut app, Storage::Webdav);
            app
        }),
        ("connect-found-owncloud", || at(vec![Event::Look, Event::News(News::Detected(Some(owncloud())))])),
        ("connect-found-opencloud", || at(vec![Event::Look, Event::News(News::Detected(Some(opencloud())))])),
        ("connect-owncloud", || {
            let mut app = at(found_form_events(owncloud()));
            fill(&mut app, Storage::Owncloud);
            app
        }),
        ("connect-opencloud", || {
            let mut app = at(found_form_events(opencloud()));
            fill(&mut app, Storage::Opencloud);
            app
        }),
        ("connect-opencloud-refused", || {
            let mut app = at(found_form_events(opencloud()));
            fill(&mut app, Storage::Opencloud);
            app.error = Some(format!("{SERVER} refused the user name or app token."));
            app
        }),
        ("connect-their-browser", || {
            let mut events = found_events();
            events.extend([Event::Continue, Event::News(News::Browser { url: format!("{SERVER}/login/v2/flow/k3Vd9sQ2"), opened: true })]);
            at(events)
        }),
        ("check-running", || {
            let mut events = form_events(Storage::Webdav);
            events.extend([
                Event::Continue,
                Event::News(News::SignedIn(account(Storage::Webdav))),
                Event::News(News::Checking { number: 5, of: 20, what: Step::ReplaceStale.what().into() }),
            ]);
            signed_in_at(Storage::Webdav, events, None)
        }),
        ("check-download-only", || signed_in_at(Storage::Webdav, checked_events(Storage::Webdav, Mode::DownloadOnly), Some(download_only_check()))),
        ("check-download-only-opencloud", || {
            signed_in_at(Storage::Opencloud, checked_events(Storage::Opencloud, Mode::DownloadOnly), Some(opencloud_measured_check()))
        }),
        ("check-download-only-opencloud-ceiling", || {
            signed_in_at(Storage::Opencloud, checked_events(Storage::Opencloud, Mode::DownloadOnly), Some(opencloud_ceiling_check()))
        }),
        ("check-not-possible", || signed_in_at(Storage::Webdav, checked_events(Storage::Webdav, Mode::Refused), Some(refused_check()))),
        ("check-not-possible-checked", || {
            let mut app = signed_in_at(Storage::Webdav, checked_events(Storage::Webdav, Mode::Refused), Some(refused_check()));
            app.checked_open = true;
            app
        }),
        ("activity-download-only", || syncing(Storage::Webdav, Mode::DownloadOnly, download_only_check())),
        ("settings-server", || {
            let mut app = syncing(Storage::Nextcloud, Mode::TwoWay, two_way_check());
            app.overlay = Some(Overlay::Settings);
            app
        }),
        ("settings-server-download-only", || {
            let mut app = syncing(Storage::Webdav, Mode::DownloadOnly, download_only_check());
            app.overlay = Some(Overlay::Settings);
            app
        }),
        ("settings-server-opencloud", || {
            let mut app = syncing(Storage::Opencloud, Mode::DownloadOnly, opencloud_ceiling_check());
            app.overlay = Some(Overlay::Settings);
            app
        }),
        ("settings-checked-opencloud", || {
            let mut app = syncing(Storage::Opencloud, Mode::DownloadOnly, opencloud_ceiling_check());
            app.overlay = Some(Overlay::Settings);
            app.checked_open = true;
            app
        }),
        ("settings-checked", || {
            let mut app = syncing(Storage::Nextcloud, Mode::TwoWay, two_way_check());
            app.overlay = Some(Overlay::Settings);
            app.checked_open = true;
            app
        }),
    ]
}

/// Every new scene draws (no panic, at the window's three sizes' smallest and its usual one).
#[test]
fn every_new_screen_draws() {
    for (name, make) in scenes() {
        for size in [egui::vec2(960.0, 640.0), egui::vec2(640.0, 480.0)] {
            let h = harness_at(make(), size, 3);
            assert!(h.root().children_recursive().count() > 5, "{name} drew nothing");
        }
    }
}

// --- Without the opt-in ---------------------------------------------------------------------------

/// What a screen is to a person and a screen reader: every widget's role, words, value, place
/// and size, in order.
fn dump(h: &H) -> String {
    let mut out = String::new();
    for node in h.root().children_recursive() {
        let n = node.accesskit_node();
        let place = n.bounding_box().map(|r| format!("{:.0},{:.0} {:.0}x{:.0}", r.x0, r.y0, r.width(), r.height())).unwrap_or_default();
        let off = if n.is_disabled() { " | disabled" } else { "" };
        out.push_str(&format!("{:?} | {} | {} | {place}{off}\n", n.role(), n.label().unwrap_or_default(), n.value().unwrap_or_default()));
    }
    out
}

/// Without `CRAFTCLOUD_EXPERIMENTAL_WEBDAV=1` the window is what it was: every screen 0.2.0 has
/// is drawn with the opt-in off and compared, widget by widget (role, words, place, size), with
/// what the code before this change drew (`tests/golden/desktop-screens/`, written from the
/// branch this builds on, 878330a, with the same harness and dump). A change to an existing
/// screen made on purpose rewrites them:
/// `CRAFTCLOUD_BLESS=1 cargo test -p craftcloud-ui-egui existing_screens`.
#[test]
fn the_existing_screens_are_unchanged_without_the_opt_in() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/desktop-screens");
    let bless = std::env::var_os("CRAFTCLOUD_BLESS").is_some();
    let mut differ = Vec::new();
    for (name, make) in super::shots::scenes() {
        let app = make();
        assert!(!app.host.others, "the scenes of 0.2.0 run without the opt-in");
        let h = harness_at(app, egui::vec2(960.0, 640.0), 4);
        let now = dump(&h);
        let path = dir.join(format!("{name}.txt"));
        if bless {
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(&path, &now).unwrap();
            continue;
        }
        let before = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        if before != now {
            let line = before.lines().zip(now.lines()).position(|(a, b)| a != b).unwrap_or(before.lines().count().min(now.lines().count()));
            differ.push(format!(
                "{name}, line {}:\n  before: {}\n  now:    {}",
                line + 1,
                before.lines().nth(line).unwrap_or("(nothing)"),
                now.lines().nth(line).unwrap_or("(nothing)")
            ));
        }
        assert!(h.state().host.asks.is_empty() && h.state().host.cancelled == 0, "{name}: nothing is asked of the host");
    }
    assert!(differ.is_empty(), "screens changed without the opt-in:\n{}", differ.join("\n"));
}

/// Without the opt-in an address that isn't CraftCloud's is told so, as before: nothing looks
/// what else it is, no link offers another kind, and Settings has no Server panel.
#[test]
fn nothing_new_shows_and_nothing_is_asked_without_the_opt_in() {
    let mut app = DesktopApp::new(&egui::Context::default(), FakeDesktop::default(), ClientSettings::default(), None);
    app.screen = Screen::Connect(crate::connect::ConnectScreen::new(SERVER));
    let mut h = harness(app);
    assert!(h.query_by_label("Another kind of server").is_none());
    h.get_by_label("Continue").click();
    h.run();
    // A Nextcloud answers 404 there.
    h.state_mut().host.net.answer("/craftcloud/config.json", Ok(HttpResponse::new(404, b"Not found".to_vec())));
    h.run();
    h.get_by_label("That address answers, but it isn't a CraftCloud server.");
    assert!(h.query_by_label("Another kind of server").is_none());
    assert!(h.state().host.asks.is_empty(), "detection never runs: {:?}", h.state().host.asks);
    assert!(matches!(h.state().screen, Screen::Connect(_)));

    // Signed in to CraftCloud: Settings as 0.2.0 has it.
    let mut app = DesktopApp::new(
        &egui::Context::default(),
        FakeDesktop::default(),
        ClientSettings { server: SERVER.into(), local_folder: "/home/john/CraftCloud".into(), ..ClientSettings::default() },
        Some(craftcloud_core::api::auth::Tokens { access_token: "a".into(), refresh_token: "r".into() }),
    );
    app.overlay = Some(Overlay::Settings);
    let h = harness(app);
    h.get_by_label(HOST);
    for new in ["What was checked", "Check again", "Open in the browser", "DOWNLOAD ONLY"] {
        assert!(h.query_by_label(new).is_none(), "{new}");
    }
    assert!(h.state().host.asks.is_empty());
}

/// Settings naming another kind of server on a build without the opt-in: the host refuses it
/// (`DesktopApp::refuse`), and the window says so on the Connect sheet, with nothing new around it.
#[test]
fn a_settings_file_naming_another_kind_shows_the_refusal_without_the_opt_in() {
    const REFUSED: &str = "This build syncs only with a CraftCloud server; set CRAFTCLOUD_EXPERIMENTAL_WEBDAV=1 to try other servers";
    let settings = ClientSettings {
        server: SERVER.into(),
        storage: Storage::Nextcloud,
        local_folder: "/home/john/CraftCloud".into(),
        ..ClientSettings::default()
    };
    let mut app = DesktopApp::waiting_for_keychain(&egui::Context::default(), FakeDesktop::default(), settings);
    app.refuse(REFUSED.into());
    let h = harness(app);
    h.get_by_label(REFUSED);
    h.get_by_label("Connect to CraftCloud");
    assert!(h.query_by_label("Another kind of server").is_none());
    let host = &h.state().host;
    assert!(host.asks.is_empty() && host.started_other.is_empty(), "nothing syncs, nothing is asked");
}

// --- With the opt-in ------------------------------------------------------------------------------

/// The whole way for a Nextcloud: the address isn't CraftCloud's, the client looks what it is and
/// says so, the way on is the browser, then the check with its steps, then the folders; the sync
/// starts with the sign-in the host kept (the window never held a password or a token).
#[test]
fn a_nextcloud_is_found_signed_in_to_in_the_browser_checked_and_synced() {
    let mut app = at(Vec::new());
    app.screen = Screen::Connect(crate::connect::ConnectScreen::new(SERVER));
    app.typed = None;
    let mut h = harness(app);
    h.get_by_label("Another kind of server");
    h.get_by_label("Continue").click();
    h.run();
    h.state_mut().host.net.answer("/craftcloud/config.json", Ok(HttpResponse::new(404, b"Not found".to_vec())));
    h.run();
    assert_eq!(h.state().host.asks, [Ask::Detect { address: SERVER.into() }]);
    h.get_by_label("Looking what answers at cloud.example.org…");

    h.state_mut().host.news.push(News::Detected(Some(nextcloud())));
    h.run();
    h.get_by_label("FOUND");
    h.get_by_label("Nextcloud 31.0.14 at cloud.example.org");
    h.get_by_label("Another kind of server");
    h.get_by_label("Sign in in the browser").click();
    h.run();
    assert_eq!(h.state().host.asks.last(), Some(&Ask::Browser { kind: Storage::Nextcloud, address: SERVER.into() }));

    let url = format!("{SERVER}/login/v2/flow/k3Vd9sQ2");
    h.state_mut().host.news.push(News::Browser { url: url.clone(), opened: true });
    h.run();
    h.get_by_label("Continue in your browser");
    h.get_by_label(url.as_str());
    h.get_by_label("Open browser again").click();
    h.run();
    assert_eq!(h.state().host.net.opened, [url]);

    h.state_mut().host.news.push(News::SignedIn(account(Storage::Nextcloud)));
    h.run();
    h.get_by_label("Checking the server");
    h.get_by_label("Signed in");
    let kept = h.state().host.prefs_saved().expect("the account is saved");
    assert_eq!(
        (kept.storage, kept.server.as_str(), kept.dav_url.as_str()),
        (Storage::Nextcloud, SERVER, "https://cloud.example.org/remote.php/dav/files/john/")
    );

    h.state_mut().host.news.push(News::Checking { number: 3, of: 20, what: Step::Create.what().into() });
    h.run();
    h.get_by_label("STEP 3 OF 20");
    h.get_by_label(Step::Create.what());

    h.state_mut().host.check = Some(two_way_check());
    h.state_mut().host.news.push(News::Checked { mode: Mode::TwoWay, folders: vec!["Documents".into(), "Photos".into()] });
    h.run();
    h.get_by_label("Choose what to sync");
    h.get_by_label("Documents");
    h.get_by_label_contains("SIGNED IN AS JOHN");
    h.get_by_label("Start syncing").click();
    h.run();
    let host = &h.state().host;
    let [(settings, true)] = &host.started_other[..] else { panic!("{:?}", host.started_other) };
    assert_eq!((settings.storage, settings.local_folder.as_str()), (Storage::Nextcloud, "/home/john/CraftCloud"));
    assert!(host.session_saved().is_none(), "no tokens: the sign-in is the host's, in the keychain");
    assert!(h.state().screen == Screen::Main(Tab::Activity));
}

/// "Another kind of server": the kinds this build syncs with and how one signs in to each (frame
/// `v2-desktop-connect-kind`), the one found marked, and a row chosen; Continue leads to its
/// form, Back to what was found.
#[test]
fn the_picker_lists_the_kinds_and_leads_to_their_forms() {
    let mut h = harness(at(found_events()));
    h.get_by_label("Another kind of server").click();
    h.run();
    h.get_by_label("KIND OF SERVER");
    for kind in ["CraftCloud", "Nextcloud", "ownCloud", "OpenCloud", "Other WebDAV server"] {
        h.get_by_role_and_label(Role::RadioButton, kind);
    }
    assert_eq!(h.query_all_by_label("Sign in in the browser").count(), 2, "CraftCloud and Nextcloud");
    h.get_by_label("An app password from Settings › Security");
    h.get_by_label("An app token from Account › App Tokens");
    h.get_by_label("The WebDAV address, a user name and a password");
    h.get_by_label("FOUND");
    h.get_by_role_and_label(Role::RadioButton, "Other WebDAV server").click();
    h.run();
    h.get_by_label("Continue").click();
    h.run();
    h.get_by_label("Your WebDAV server");
    for field in ["WEBDAV ADDRESS", "USER NAME", "APP OR WEBDAV PASSWORD"] {
        h.get_by_label(field);
    }
    h.get_by_label("An app password if the server makes them, else its WebDAV password. Where that is your account password, CraftCloud keeps it in this computer's keychain like an app password.");
    h.get_by_label("A password is never sent over plain http, except to this computer.");
    // The form's link and BACK both return to the picker, with the kind still chosen.
    h.get_by_label("Back").click();
    h.run();
    h.get_by_label("KIND OF SERVER");
    h.get_by_label("Back").click();
    h.run();
    h.get_by_label("Nextcloud 31.0.14 at cloud.example.org");
    assert!(h.state().host.asks.is_empty(), "choosing asks nothing of a server");
}

/// A kind other than plain WebDAV needs the server's address: the picker says so and stays.
#[test]
fn the_picker_needs_an_address_for_a_known_kind() {
    let mut app = at(vec![Event::PickOther, Event::Choose(Storage::Nextcloud)]);
    app.form.server = "ftp://cloud.example.org".into();
    app.typed = None;
    let mut h = harness(app);
    h.get_by_label("Continue").click();
    h.run();
    h.get_by_label("Use an http:// or https:// address, not ftp://.");
    h.get_by_label("KIND OF SERVER");
}

/// Every label on the screen that speaks of an account password says it is never asked for.
fn never_asks_for_the_account_password(h: &H) {
    for node in h.root().children_recursive() {
        let label = node.accesskit_node().label().unwrap_or_default().to_lowercase();
        if label.contains("account password") {
            assert!(label.contains("not your account password") || label.contains("never your account password"), "{label}");
        }
        assert_ne!(label, "password", "a bare password field");
    }
}

/// ownCloud and OpenCloud found at the address: the sheet names them, says what to make and
/// where, and goes on to their form, never to a browser. The form asks for the user name and the
/// app password (ownCloud) or app token (OpenCloud), never the account password, and sends the
/// server's address with what was typed, once.
#[test]
fn a_found_owncloud_or_opencloud_signs_in_with_an_app_password_or_token() {
    for (found, title, field, hint, note) in [
        (
            owncloud(),
            "Sign in to ownCloud",
            "APP PASSWORD",
            "Make one in ownCloud under Settings › Security and paste it here: an app password, not your account password.",
            "You sign in with an app password you make in ownCloud under Settings › Security, never your account password.",
        ),
        (
            opencloud(),
            "Sign in to OpenCloud",
            "APP TOKEN",
            "Make one in OpenCloud under Account › App Tokens and paste it here: an app token, not your account password.",
            "You sign in with an app token you make in OpenCloud under Account › App Tokens, never your account password.",
        ),
    ] {
        let kind = found.kind;
        let mut h = harness(at(vec![Event::Look, Event::News(News::Detected(Some(found.clone())))]));
        h.get_by_label("FOUND");
        let named = format!("{} at {HOST}", found.name);
        h.get_by_label(named.as_str());
        h.get_by_label(note);
        assert!(h.query_by_label("Sign in in the browser").is_none(), "{kind:?}: no browser sign-in");
        never_asks_for_the_account_password(&h);
        h.get_by_label("Continue").click();
        h.run();
        assert!(h.state().host.asks.is_empty(), "going to the form asks nothing of a server");

        h.get_by_label(title);
        h.get_by_label(named.as_str());
        h.get_by_label("USER NAME");
        h.get_by_label(field);
        h.get_by_label(hint);
        h.get_by_label("A password is never sent over plain http, except to this computer.");
        assert!(h.query_by_label("WEBDAV ADDRESS").is_none(), "the server's address is enough");
        never_asks_for_the_account_password(&h);

        let secret = if kind == Storage::Owncloud { "SECRET-app-pw" } else { "SECRET-app-token" };
        h.state_mut().form.user = "john".into();
        h.state_mut().form.secret = secret.into();
        h.run();
        h.get_by_label("Continue").click();
        h.run();
        let asks = h.state().host.asks.clone();
        let [Ask::Password { kind: asked, address, user, secret: sent }] = &asks[..] else { panic!("{asks:?}") };
        assert_eq!((*asked, address.as_str(), user.as_str(), sent.0.as_str()), (kind, SERVER, "john", secret));
        assert!(!format!("{asks:?}").contains(secret));
        assert!(h.state().host.net.opened.is_empty(), "no browser was opened");
        h.get_by_label("SIGNING IN…");

        let refused = format!("{SERVER} refused the user name or {}.", craftcloud_core::connect::secret_name(kind));
        h.state_mut().host.news.push(News::Failed(Failure::Refused(refused.clone())));
        h.run();
        h.get_by_label(refused.as_str());
        h.get_by_label(title);

        h.get_by_label("Continue").click();
        h.run();
        h.state_mut().host.news.push(News::SignedIn(account(kind)));
        h.run();
        assert!(h.state().form.secret.is_empty(), "the window forgets the secret once the host has kept it");
        let kept = h.state().host.prefs_saved().expect("the account is saved");
        assert_eq!((kept.storage, kept.dav_url.as_str()), (kind, account(kind).dav_url.as_str()));
        h.get_by_label("Checking the server");
    }
}

/// OpenCloud after the check: download only, with the reason the check found where it measured
/// one (the approved frame's sentence), and the profile's ceiling where it is the only reason;
/// the way on is to the folders, and "What was checked" has the ceiling's row.
#[test]
fn an_opencloud_is_download_only_and_says_why() {
    let app = signed_in_at(Storage::Opencloud, checked_events(Storage::Opencloud, Mode::DownloadOnly), Some(opencloud_measured_check()));
    let h = harness(app);
    h.get_by_label("DOWNLOAD ONLY");
    h.get_by_label("OpenCloud 9.1.1 at cloud.example.org");
    h.get_by_label(
        "This server overwrote a file it was asked to leave alone, so CraftCloud won't upload to it: files come down to this computer, and changes made here stay here.",
    );

    let app = signed_in_at(Storage::Opencloud, checked_events(Storage::Opencloud, Mode::DownloadOnly), Some(opencloud_ceiling_check()));
    let mut h = harness(app);
    h.get_by_label("DOWNLOAD ONLY");
    let words = format!("{OPENCLOUD_WHY}: files come down to this computer, and changes made here stay here.");
    h.get_by_label(words.as_str());
    h.get_by_role_and_label(Role::Button, "What was checked").click();
    h.run();
    h.get_by_label("Known about this kind of server");
    h.get_by_label("MODE: DOWNLOAD ONLY");
    h.get_by_label("Done").click();
    h.run();
    h.get_by_label("Continue with download only").click();
    h.run();
    h.get_by_label("Choose what to sync");
    h.get_by_label("Documents");

    // Settings › Server says the same, with the kind and its version.
    let mut app = syncing(Storage::Opencloud, Mode::DownloadOnly, opencloud_ceiling_check());
    app.overlay = Some(Overlay::Settings);
    let h = harness(app);
    h.get_by_label("OpenCloud 9.1.1");
    h.get_by_label_contains("OpenCloud's write guards don't hold under a race");
}

/// The WebDAV form sends what was typed, once; the password is never printed, a plain-http
/// address is refused in the session's own words, a wrong password says so, and both leave the
/// form as it was. Signed in, the form forgets the password.
#[test]
fn the_webdav_form_signs_in_and_says_why_when_it_cannot() {
    let mut app = at(form_events(Storage::Webdav));
    fill(&mut app, Storage::Webdav);
    app.form.address = "http://cloud.example.org/dav/".into();
    let mut h = harness(app);
    h.get_by_label("Continue").click();
    h.run();
    let asks = h.state().host.asks.clone();
    let [Ask::Password { kind: Storage::Webdav, address, user, secret }] = &asks[..] else { panic!("{asks:?}") };
    assert_eq!((address.as_str(), user.as_str(), secret.0.as_str()), ("http://cloud.example.org/dav/", "john", "SECRET-app-pw"));
    assert!(!format!("{asks:?}").contains("SECRET-app-pw"));
    h.get_by_label("SIGNING IN…");

    h.state_mut().host.news.push(News::Failed(Failure::Address(PLAIN_HTTP.into())));
    h.run();
    h.get_by_label(PLAIN_HTTP);
    h.get_by_label("Your WebDAV server");
    assert_eq!(h.state().form.user, "john", "what was typed stays");

    h.state_mut().form.address = format!("{SERVER}/dav/");
    h.get_by_label("Continue").click();
    h.run();
    let refused = format!("{SERVER}/dav/ refused the user name or password.");
    h.state_mut().host.news.push(News::Failed(Failure::Refused(refused.clone())));
    h.run();
    h.get_by_label(refused.as_str());
    h.get_by_label("Your WebDAV server");

    h.get_by_label("Continue").click();
    h.run();
    assert!(h.query_by_label(refused.as_str()).is_none(), "a new try clears the old error");
    h.state_mut().host.news.push(News::SignedIn(account(Storage::Webdav)));
    h.run();
    assert!(h.state().form.secret.is_empty(), "the window forgets the password once the host has kept it");
    h.get_by_label("Checking the server");
    assert_eq!(h.state().host.asks.len(), 3);
}

/// CONTINUE waits for all the fields.
#[test]
fn a_form_waits_for_its_fields() {
    let mut app = at(form_events(Storage::Webdav));
    app.form.address = format!("{SERVER}/dav/");
    app.form.user = "john".into();
    app.form.focused = true;
    let mut h = harness(app);
    h.get_by_label("Continue").click();
    h.run();
    assert!(h.state().host.asks.is_empty(), "no password typed: nothing is sent");
    h.get_by_label("Your WebDAV server");
}

/// A server that never answers: the job stays under way for as long as it likes, and the window
/// draws every frame, says what it waits for, and Cancel works at once.
#[test]
fn a_server_that_never_answers_never_freezes_the_window() {
    let mut app = at(form_events(Storage::Webdav));
    fill(&mut app, Storage::Webdav);
    let mut h = harness(app);
    h.get_by_label("Continue").click();
    for _ in 0..40 {
        h.run();
        h.get_by_label("SIGNING IN…");
    }
    assert_eq!(h.state().host.asks.len(), 1, "asked once, not on every frame");
    h.get_by_label("Cancel").click();
    h.run();
    assert_eq!(h.state().host.cancelled, 1);
    h.get_by_label("Your WebDAV server");
    assert!(h.query_by_label("SIGNING IN…").is_none());
    // What the job says after Cancel changes nothing.
    h.state_mut().host.news.push(News::SignedIn(account(Storage::Webdav)));
    h.run();
    h.get_by_label("Your WebDAV server");
    assert!(h.state().app_user.is_none() && h.state().host.prefs_saved().is_none());

    // The same while it looks what answers, and while the check runs.
    let mut app = at(vec![Event::Look]);
    app.screen = Screen::Connect(crate::connect::ConnectScreen::new(SERVER));
    app.server = craftcloud_core::ServerUrl::parse(SERVER).ok();
    let mut h = harness(app);
    for _ in 0..20 {
        h.run();
        h.get_by_label("Looking what answers at cloud.example.org…");
    }
    let mut events = form_events(Storage::Webdav);
    events.extend([Event::Continue, Event::News(News::SignedIn(account(Storage::Webdav)))]);
    let mut h = harness(signed_in_at(Storage::Webdav, events, None));
    for _ in 0..20 {
        h.run();
        h.get_by_label("STARTING THE CHECK…");
    }
    h.get_by_label("Cancel").click();
    h.run();
    assert_eq!(h.state().host.signed_out_times, 1, "a sign-in given up during the check is forgotten");
    h.get_by_label("Connect to CraftCloud");
}

/// Download only: the approved sentence, what was checked, and the way on to the folders.
#[test]
fn the_download_only_panel_says_why_and_leads_on() {
    let app = signed_in_at(Storage::Webdav, checked_events(Storage::Webdav, Mode::DownloadOnly), Some(download_only_check()));
    let mut h = harness(app);
    h.get_by_label("DOWNLOAD ONLY");
    h.get_by_label("WebDAV server at cloud.example.org");
    h.get_by_label(
        "This server overwrote a file it was asked to leave alone, so CraftCloud won't upload to it: files come down to this computer, and changes made here stay here.",
    );
    h.get_by_role_and_label(Role::Button, "What was checked").click();
    h.run();
    h.get_by_role_and_label(Role::Button, "Done");
    h.get_by_label("Create only where nothing is (If-None-Match: *)");
    h.get_by_label("ignored: the server wrote anyway when a file was already there");
    h.get_by_label("Done").click();
    h.run();
    assert!(h.query_by_label("Done").is_none(), "the sheet is closed");

    h.get_by_label("Check again").click();
    h.run();
    assert_eq!(h.state().host.asks, [Ask::Recheck]);
    h.get_by_label("Checking the server");
    h.state_mut().host.news.push(News::Checked { mode: Mode::DownloadOnly, folders: vec!["Documents".into()] });
    h.run();
    h.get_by_label("Continue with download only").click();
    h.run();
    h.get_by_label("Choose what to sync");
    h.get_by_label("Documents");

    // "Use another server" forgets the sign-in and returns to the address.
    let app = signed_in_at(Storage::Webdav, checked_events(Storage::Webdav, Mode::DownloadOnly), Some(download_only_check()));
    let mut h = harness(app);
    h.get_by_label("Use another server").click();
    h.run();
    assert_eq!((h.state().host.signed_out_times, h.state().host.cancelled), (1, 1));
    assert!(h.state().app_user.is_none());
    h.get_by_label("Connect to CraftCloud");
}

/// Not possible: the approved sentence, no way on, and a sheet with the reason and the steps
/// that ran (a refused server has no table of what it does).
#[test]
fn the_not_possible_panel_says_why_and_has_no_way_on() {
    let app = signed_in_at(Storage::Webdav, checked_events(Storage::Webdav, Mode::Refused), Some(refused_check()));
    let mut h = harness(app);
    h.get_by_label("NOT POSSIBLE");
    let words = "CraftCloud can't sync with this server safely: it lists files without a version tag, so a change can't be told from a copy. Ask your server's admin, or use a CraftCloud server.";
    h.get_by_label(words);
    assert!(h.query_by_label_contains("Continue").is_none(), "no way on");
    h.get_by_label("Quit");
    h.get_by_label("Use another server");
    h.get_by_role_and_label(Role::Button, "What was checked").click();
    h.run();
    h.get_by_label("3. Creating a file where nothing is (If-None-Match: *) and reading its version tag");
    h.get_by_label("created (201), but the listing shows no version tag");
    assert_eq!(h.query_all_by_label(words).count(), 2, "the reason is on the sheet too");
    h.get_by_label("3 STEPS");
    h.get_by_label("Done").click();
    h.run();
    h.get_by_label("Check again").click();
    h.run();
    assert_eq!(h.state().host.asks, [Ask::Recheck]);

    // A check that stopped for another reason says that reason, not the approved one's.
    let mut check = refused_check();
    check.refused_because = Some("no answer at step 3 (Creating a file): timed out".into());
    let h = harness(signed_in_at(Storage::Webdav, checked_events(Storage::Webdav, Mode::Refused), Some(check)));
    h.get_by_label(
        "CraftCloud can't sync with this server safely: no answer at step 3 (Creating a file): timed out. Ask your server's admin, or use a CraftCloud server.",
    );
}

/// Settings › Server on a two-way Nextcloud: kind, address, mode, the last check and the three
/// buttons; the address is in this panel only.
#[test]
fn settings_server_shows_the_kind_the_mode_and_the_last_check() {
    let mut app = syncing(Storage::Nextcloud, Mode::TwoWay, two_way_check());
    app.overlay = Some(Overlay::Settings);
    // Tall enough that the panel's buttons are in view without scrolling the Settings sheet.
    let mut h = harness_at(app, egui::vec2(960.0, 900.0), 4);
    // The keys (KIND, ADDRESS, MODE, LAST CHECK) are painted, as Account's are.
    h.get_by_label("Nextcloud 31.0.14.1");
    assert_eq!(h.query_all_by_label(SERVER).count(), 1, "the address is said once");
    assert!(h.query_by_label(HOST).is_none(), "and not in Account");
    h.get_by_label("Two-way");
    h.get_by_label("18 Nov 2026 at 10:00");
    h.get_by_label("john");

    h.get_by_label("Open in the browser").click();
    h.run();
    assert_eq!(h.state().host.net.opened, [SERVER]);

    h.get_by_role_and_label(Role::Button, "What was checked").click();
    h.run();
    h.get_by_role_and_label(Role::Button, "Done");
    h.get_by_label("18 CHECKS");
    h.get_by_label("MODE: TWO-WAY");
    h.get_by_label("Where a delete goes");
    h.get_by_label("the server's own trash");
    h.get_by_label("Done").click();
    h.run();

    // Check again: asked once, its steps shown, and the engine connects anew with the result.
    h.get_by_label("Check again").click();
    h.run();
    assert_eq!(h.state().host.asks, [Ask::Recheck]);
    h.state_mut().host.news.push(News::Checking { number: 4, of: 20, what: Step::CreateAgain.what().into() });
    h.run();
    h.get_by_label_contains("Step 4 of 20");
    assert!(h.state().host.started_other.is_empty());
    h.state_mut().host.news.push(News::Checked { mode: Mode::TwoWay, folders: Vec::new() });
    h.run();
    let [(settings, false)] = &h.state().host.started_other[..] else { panic!("{:?}", h.state().host.started_other) };
    assert_eq!(settings.storage, Storage::Nextcloud);
    assert!(h.state().screen == Screen::Main(Tab::Activity), "still in the main window");
}

/// Settings › Server under download only: the mode as the amber badge, and the reason.
#[test]
fn settings_server_under_download_only_says_so() {
    let mut app = syncing(Storage::Webdav, Mode::DownloadOnly, download_only_check());
    app.overlay = Some(Overlay::Settings);
    let h = harness(app);
    h.get_by_label("WebDAV server");
    assert_eq!(h.query_all_by_label("DOWNLOAD ONLY").count(), 2, "the header's badge and the Mode row's");
    h.get_by_label_contains("This server overwrote a file it was asked to leave alone, so CraftCloud won't upload to it");
}

/// On CraftCloud's own server with the opt-in on, the panel says what is known (nothing is
/// measured there), and offers no "Check again".
#[test]
fn settings_server_on_craftclouds_own_server() {
    let mut app = DesktopApp::new(
        &egui::Context::default(),
        FakeDesktop::with_others(),
        ClientSettings { server: SERVER.into(), local_folder: "/home/john/CraftCloud".into(), ..ClientSettings::default() },
        Some(craftcloud_core::api::auth::Tokens { access_token: "a".into(), refresh_token: "r".into() }),
    );
    app.overlay = Some(Overlay::Settings);
    let mut h = harness_at(app, egui::vec2(960.0, 900.0), 4);
    h.get_by_label("Not needed: known for CraftCloud");
    h.get_by_label("Two-way");
    assert!(h.query_by_label("Check again").is_none());
    h.get_by_role_and_label(Role::Button, "What was checked").click();
    h.run();
    h.get_by_label("18 CHECKS");
    h.get_by_label_contains("CraftCloud's own versions on the server");
    assert!(h.state().host.asks.is_empty());
}

/// The header under download only: the state, then the amber badge; none while signed out or
/// before the mode is known.
#[test]
fn the_header_has_the_download_only_badge() {
    let mut h = harness(syncing(Storage::Webdav, Mode::DownloadOnly, download_only_check()));
    h.get_by_label("Up to date");
    let badge = h.get_by_label("DOWNLOAD ONLY").rect();
    let state = h.get_by_label("Up to date").rect();
    assert!(badge.left() > state.right() && badge.top() < 48.0, "after the state, in the header: {badge:?} {state:?}");
    h.get_by_label_contains("not uploaded: this server only syncs downwards");
    h.state_mut().host.progress.state = SyncState::Paused;
    h.run();
    h.get_by_label("DOWNLOAD ONLY");
    h.state_mut().host.progress.state = SyncState::SignedOut;
    h.run();
    assert!(h.query_by_label("DOWNLOAD ONLY").is_none());
    h.state_mut().host.progress = SyncProgress { state: SyncState::UpToDate, ..SyncProgress::default() };
    h.run();
    assert!(h.query_by_label("DOWNLOAD ONLY").is_none(), "no mode yet, no badge");
}

/// A client that starts signed in to another kind: with a folder it syncs at once; without one
/// (signed in by `craftcloud login`) the server is checked, then the folders are chosen.
#[test]
fn a_saved_sign_in_to_another_kind_starts_syncing_or_is_checked_first() {
    let saved = |folder: &str| ClientSettings {
        server: SERVER.into(),
        storage: Storage::Webdav,
        dav_url: format!("{SERVER}/dav/"),
        local_folder: folder.into(),
        ..ClientSettings::default()
    };
    let host = || FakeDesktop::with_others();
    let mut app = DesktopApp::waiting_for_keychain(&egui::Context::default(), host(), saved("/home/john/CraftCloud"));
    app.keychain_answered_other(Some("john".into()));
    assert!(app.screen == Screen::Main(Tab::Activity));
    assert!(matches!(&app.host.started_other[..], [(s, false)] if s.storage == Storage::Webdav));
    assert!(app.host.asks.is_empty());

    let mut app = DesktopApp::waiting_for_keychain(&egui::Context::default(), host(), saved(""));
    app.keychain_answered_other(Some("john".into()));
    assert_eq!(app.host.asks, [Ask::Recheck]);
    let mut h = harness(app);
    h.get_by_label("Checking the server");
    h.state_mut().host.news.push(News::Checked { mode: Mode::TwoWay, folders: vec!["Documents".into()] });
    h.run();
    h.get_by_label("Choose what to sync");

    // No sign-in in the keychain any more: the Connect sheet says so.
    let mut app = DesktopApp::waiting_for_keychain(&egui::Context::default(), host(), saved("/home/john/CraftCloud"));
    app.keychain_answered_other(None);
    assert!(matches!(app.screen, Screen::Connect(_)) && app.host.started_other.is_empty());
}

/// The Folders tab on another kind of server lists through the host, once.
#[test]
fn the_folders_tab_lists_through_the_host() {
    let mut app = syncing(Storage::Nextcloud, Mode::TwoWay, two_way_check());
    app.settings.excluded = vec!["Photos".into()];
    app.screen = Screen::Main(Tab::Folders);
    let mut h = harness(app);
    h.run();
    assert_eq!(h.state().host.asks, [Ask::Folders], "asked once");
    assert!(h.state().host.net.sent.is_empty(), "never through CraftCloud's own WebDAV address");
    h.state_mut().host.news.push(News::Folders(Ok(vec!["Documents".into(), "Photos".into()])));
    h.run();
    h.get_by_label("Documents");
    h.get_by_label("Photos");
    let editing = h.state().editing.clone().expect("listed");
    assert_eq!(editing.folders, [("Documents".to_owned(), true), ("Photos".to_owned(), false)]);
}

/// SIGN OUT from an app password or token the person made: forgotten here, and the note says it
/// stays valid, and where it is removed. Nextcloud's is ended there by the host, so no note.
#[test]
fn signing_out_says_what_happens_to_the_app_password() {
    for (kind, note) in [
        (Storage::Webdav, Some("Signed out on this computer. The app password stays valid on the server until you remove it there.")),
        (
            Storage::Owncloud,
            Some("Signed out on this computer. The app password stays valid until you remove it in ownCloud under Settings › Security."),
        ),
        (
            Storage::Opencloud,
            Some("Signed out on this computer. The app token stays valid until you remove it in OpenCloud under Account › App Tokens."),
        ),
        (Storage::Nextcloud, None),
    ] {
        let mut app = syncing(kind, Mode::TwoWay, two_way_check());
        app.overlay = Some(Overlay::Settings);
        let mut h = harness(app);
        h.get_by_label("SIGN OUT").click();
        h.run();
        assert_eq!(h.state().host.signed_out_times, 1);
        assert!(h.state().host.net.sent.is_empty(), "no logout call of CraftCloud's own");
        assert_eq!(h.state().note.as_deref(), note, "{kind:?}");
        if let Some(note) = note {
            h.get_by_label(note);
        }
        assert!(h.query_by_label_contains("stays valid").is_some() == note.is_some(), "{kind:?}");
        h.get_by_label("Connect to CraftCloud");
    }
}

/// A check that fails after the sign-in was kept (here: no answer) forgets that sign-in and says
/// why. A sign-in to CraftCloud's own server afterwards syncs as before: through its tokens and
/// `start_sync`, with nothing of the other kind of server left in the settings.
#[test]
fn a_failed_check_leaves_nothing_of_that_server_behind() {
    let mut events = form_events(Storage::Webdav);
    events.extend([Event::Continue, Event::News(News::SignedIn(account(Storage::Webdav)))]);
    let mut h = harness(signed_in_at(Storage::Webdav, events, None));
    h.get_by_label("Checking the server");
    h.state_mut().host.news.push(News::Failed(Failure::Unreachable(format!("{SERVER}/dav/ didn't answer: timed out"))));
    h.run();
    h.get_by_label("Connect to CraftCloud");
    h.get_by_label("https://cloud.example.org/dav/ didn't answer: timed out");
    let app = h.state();
    assert_eq!(app.host.signed_out_times, 1, "the kept sign-in is forgotten");
    assert!(app.app_user.is_none());
    assert_eq!((app.settings.storage, app.settings.dav_url.as_str()), (Storage::Oxicloud, ""));

    // CraftCloud's own sign-in afterwards: the folder choice starts a sync of CraftCloud's own.
    let tokens = craftcloud_core::api::auth::Tokens { access_token: "a".into(), refresh_token: "r".into() };
    let state = h.state_mut();
    state.tokens = Some(tokens);
    state.screen = Screen::Choose {
        choice: super::Choice { folders: vec![("Documents".into(), true)], root_files: true },
        local: "/home/john/CraftCloud".into(),
        changing: false,
    };
    h.run();
    h.get_by_label("Start syncing").click();
    h.run();
    let host = &h.state().host;
    assert!(host.started_other.is_empty(), "never the other server's driver");
    assert_eq!(host.started.len(), 1);
    let (saved, _) = host.session_saved().expect("CraftCloud's own sign-in is saved");
    assert_eq!((saved.storage, saved.dav_url.as_str()), (Storage::Oxicloud, ""));
}

/// A sign-in saved by `craftcloud login` whose check fails (this computer is offline, say) is
/// left where it is: not forgotten here, not revoked on the server. The window lets go of it and
/// says why.
#[test]
fn a_failed_check_of_a_saved_sign_in_keeps_it() {
    let saved = ClientSettings {
        server: SERVER.into(),
        storage: Storage::Nextcloud,
        dav_url: account(Storage::Nextcloud).dav_url,
        ..ClientSettings::default()
    };
    let mut app = DesktopApp::waiting_for_keychain(&egui::Context::default(), FakeDesktop::with_others(), saved);
    app.keychain_answered_other(Some("john".into()));
    assert_eq!(app.host.asks, [Ask::Recheck]);
    let mut h = harness(app);
    h.get_by_label("Checking the server");
    h.state_mut().host.news.push(News::Failed(Failure::Unreachable(format!("{SERVER} didn't answer: timed out"))));
    h.run();
    h.get_by_label("Connect to CraftCloud");
    h.get_by_label("https://cloud.example.org didn't answer: timed out");
    let app = h.state();
    assert_eq!(app.host.signed_out_times, 0, "the saved sign-in stays");
    assert!(app.app_user.is_none());
    assert_eq!(app.settings.storage, Storage::Oxicloud);
}

/// The last check is said in this computer's own time, from the check's UTC stamp; a stamp that
/// isn't one is shown as it is.
#[test]
fn the_last_check_is_said_in_local_time() {
    use jiff::tz::{Offset, TimeZone};
    let stamp = "2026-11-18T10:00:00Z";
    assert_eq!(super::servers::check_date(stamp, &TimeZone::UTC), "18 Nov 2026 at 10:00");
    assert_eq!(super::servers::check_date(stamp, &TimeZone::fixed(Offset::constant(1))), "18 Nov 2026 at 11:00");
    assert_eq!(super::servers::check_date("2026-11-18T23:30:00Z", &TimeZone::fixed(Offset::constant(2))), "19 Nov 2026 at 01:30");
    assert_eq!(super::servers::check_date("2026-11-18T10:00:00Z", &TimeZone::fixed(Offset::constant(-5))), "18 Nov 2026 at 05:00");
    assert_eq!(super::servers::check_date("yesterday", &TimeZone::UTC), "yesterday");
}

/// Settings › Server and "What was checked" say the last check in the host's time zone.
#[test]
fn settings_server_says_the_last_check_in_this_computers_time() {
    let mut app = syncing(Storage::Nextcloud, Mode::TwoWay, two_way_check());
    app.host.zone = Some(jiff::tz::TimeZone::fixed(jiff::tz::Offset::constant(1)));
    app.overlay = Some(Overlay::Settings);
    let mut h = harness_at(app, egui::vec2(960.0, 900.0), 4);
    h.get_by_label("18 Nov 2026 at 11:00");
    assert!(h.query_by_label_contains("UTC").is_none());
    h.get_by_role_and_label(Role::Button, "What was checked").click();
    h.run();
    h.get_by_label("CHECKED 18 NOV 2026 AT 11:00");
}
