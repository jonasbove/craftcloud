//! Other kinds of server on the built program, with nothing to switch on (docs/WEBDAV-STORAGE.md
//! § 16: 0.3.0 lifted the opt-in `CRAFTCLOUD_EXPERIMENTAL_WEBDAV=1`): `--kind` and `--user` are in
//! `--help`, `login --kind webdav|nextcloud|owncloud|opencloud` reaches the server, and a settings
//! file naming another kind of server is used (each command fails further on, since nothing
//! listens on the address it names). The old variable, set or not, changes nothing.

use std::path::Path;
use std::process::{Command, Output, Stdio};

use serde_json::Value;

/// The variable that switched other kinds of server on before 0.3.0; nothing reads it now.
const OLD_OPT_IN: &str = "CRAFTCLOUD_EXPERIMENTAL_WEBDAV";

/// Runs `craftcloud <args> --json` with the settings in `config` and the old variable set to
/// `old` (unset for `None`); tokens in a file, never the keychain.
fn run(config: &Path, old: Option<&str>, args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_craftcloud"));
    command
        .args(args)
        .arg("--json")
        .env("CRAFTCLOUD_CONFIG_DIR", config)
        .env("CRAFTCLOUD_KEYCHAIN", "off")
        .env("CRAFTCLOUD_APP_PASSWORD", "not-a-real-password")
        .env_remove("CRAFTCLOUD_SERVER")
        .stdin(Stdio::null());
    match old {
        Some(value) => command.env(OLD_OPT_IN, value),
        None => command.env_remove(OLD_OPT_IN),
    };
    command.output().unwrap()
}

/// The JSON error on stderr.
fn error(out: &Output) -> Value {
    let text = String::from_utf8_lossy(&out.stderr);
    serde_json::from_str(text.lines().last().unwrap_or("null")).unwrap_or_else(|e| panic!("not JSON ({e}): {text}"))
}

/// A settings folder whose file names another WebDAV server, and the sync folder it names; both
/// with nothing else in them.
fn webdav_settings() -> (tempfile::TempDir, tempfile::TempDir) {
    let config = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(
        config.path().join("config.toml"),
        format!(
            "schema_version = 1\nserver = \"http://127.0.0.1:1\"\nlocal_folder = {:?}\nstorage = \"webdav\"\ndav_url = \"http://127.0.0.1:1/remote.php/dav/files/john/\"\n",
            folder.path().display().to_string()
        ),
    )
    .unwrap();
    (config, folder)
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

/// The old variable unset, set to its old switch-on value, and set to something else: every
/// test below gives the same answers for each.
const OLD: [Option<&str>; 3] = [None, Some("1"), Some("0")];

/// What a build before 0.3.0 said without the opt-in; no answer carries it any more.
const OLD_REFUSAL: &str = "This build syncs only with a CraftCloud server";

#[test]
fn kind_and_user_are_in_the_help() {
    for old in OLD {
        let out = run(tempfile::tempdir().unwrap().path(), old, &["login", "--help"]);
        let help = String::from_utf8_lossy(&out.stdout);
        assert!(help.contains("--kind") && help.contains("--user") && help.contains("webdav"), "{old:?}: {help}");
        assert!(!help.contains(OLD_OPT_IN), "{old:?}: {help}");
    }
}

#[test]
fn login_reaches_every_kind_of_server() {
    for old in OLD {
        let fresh = tempfile::tempdir().unwrap();
        // Nothing listens there: each reaches the server (8, unreachable), never a usage error or
        // the old refusal, and a sign-in that didn't work saves nothing.
        for (address, kind) in [
            ("http://127.0.0.1:1/remote.php/dav/files/john/", "webdav"),
            ("http://127.0.0.1:1", "nextcloud"),
            ("http://127.0.0.1:1", "owncloud"),
            ("http://127.0.0.1:1", "opencloud"),
        ] {
            let out = run(fresh.path(), old, &["login", address, "--kind", kind, "--user", "john"]);
            let e = error(&out);
            assert_eq!((out.status.code(), e["error"]["kind"].as_str()), (Some(8), Some("unreachable")), "{old:?} {kind}: {e}");
            assert!(!String::from_utf8_lossy(&out.stderr).contains("not-a-real-password"), "the password never reaches the output");
            assert!(!e["error"]["message"].as_str().unwrap_or_default().contains(OLD_REFUSAL), "{old:?} {kind}: {e}");
            assert_eq!(names(fresh.path()), Vec::<String>::new(), "{old:?} {kind}: nothing saved");
        }
        // CraftCloud's own server as before (to the browser sign-in, which fails here: 8), and an
        // unknown kind is still a usage error.
        assert_eq!(run(fresh.path(), old, &["login", "http://127.0.0.1:1", "--kind", "oxicloud"]).status.code(), Some(8), "{old:?}");
        assert_eq!(run(fresh.path(), old, &["login", "http://127.0.0.1:1", "--kind", "dropbox"]).status.code(), Some(2), "{old:?}");
    }
}

#[test]
fn a_settings_file_naming_another_kind_is_used() {
    for old in OLD {
        let (config, folder) = webdav_settings();
        // Nothing listens on the address, so each fails further on, for its own reason: not with
        // the old refusal, and never as a usage error.
        let expected = [
            (&["status"][..], 6, "no_client"),
            (&["ls"], 3, "signed_out"),
            (&["sync", "--once"], 3, "signed_out"),
            (&["server", "check"], 3, "signed_out"),
        ];
        for (args, code, kind) in expected {
            let out = run(config.path(), old, args);
            let e = error(&out);
            assert_eq!(out.status.code(), Some(code), "{old:?} {args:?}: {e}");
            assert_eq!(e["error"]["kind"].as_str(), Some(kind), "{old:?} {args:?}: {e}");
            assert!(!e["error"]["message"].as_str().unwrap_or_default().contains(OLD_REFUSAL), "{old:?} {args:?}: {e}");
        }
        // The sync's own `.craftcloud/` may be made; none of the person's files came down.
        let synced: Vec<String> = names(folder.path()).into_iter().filter(|n| n != ".craftcloud").collect();
        assert_eq!(synced, Vec::<String>::new(), "{old:?}: nothing was synced into the folder");
    }
}

#[test]
fn login_still_checks_what_it_is_given() {
    let fresh = tempfile::tempdir().unwrap();
    // Without --user, a usage error that says so.
    let out = run(fresh.path(), None, &["login", "http://127.0.0.1:1/remote.php/dav/files/john/", "--kind", "webdav"]);
    assert_eq!(out.status.code(), Some(2), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(error(&out)["error"]["message"].as_str().unwrap().contains("--user"));
    let out = run(fresh.path(), None, &["login", "http://127.0.0.1:1", "--kind", "owncloud"]);
    assert_eq!(out.status.code(), Some(2), "{}", String::from_utf8_lossy(&out.stderr));
    let message = error(&out)["error"]["message"].as_str().unwrap().to_owned();
    assert!(message.contains("--user") && message.contains("Settings › Security"), "{message}");
    let out = run(fresh.path(), None, &["login", "http://192.0.2.1", "--kind", "nextcloud"]);
    assert_eq!(out.status.code(), Some(2), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(error(&out)["error"]["message"].as_str().unwrap().contains("isn't https"));
    // OpenCloud without --user: a usage error that says where the token is made.
    let out = run(fresh.path(), None, &["login", "http://127.0.0.1:1", "--kind", "opencloud"]);
    assert_eq!(out.status.code(), Some(2), "{}", String::from_utf8_lossy(&out.stderr));
    let message = error(&out)["error"]["message"].as_str().unwrap().to_owned();
    assert!(message.contains("--user") && message.contains("App Tokens"), "{message}");
    let out = run(fresh.path(), None, &["login", "http://192.0.2.1", "--kind", "opencloud", "--user", "john"]);
    assert_eq!(out.status.code(), Some(2), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(error(&out)["error"]["message"].as_str().unwrap().contains("isn't https"));
    // A password over plain http to another computer is refused before anything is sent.
    let out = run(fresh.path(), None, &["login", "http://192.0.2.1/dav/john/", "--kind", "webdav", "--user", "john"]);
    assert_eq!(out.status.code(), Some(2), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(error(&out)["error"]["message"].as_str().unwrap().contains("isn't https"));
}
