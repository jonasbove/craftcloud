# Working fully online: Craft web apps open, create and autosave cloud files

Status: design, approved approach A (2026-11-29). Planned for the release after 0.3.0. It builds the step that
[CRAFT-INTEGRATION.md § 6](../../CRAFT-INTEGRATION.md#6-the-craft-web-apps-in-the-browser) and ROADMAP M5 describe
("the page that frames an app"), and adds autosave and new documents to it.

## Intent

A person can use CraftCloud entirely in the browser, with nothing stored on the device they work on: browse in My
files, open a file in its Craft app, create a new document, and have every change land on the server by itself. The
cloud is the only place the work lives. Closing the tab never loses work, and nothing is left behind on the device
but the browser's cache of the app itself.

This is the browser only. A desktop client mode with no local copies ("online only", files on demand) is a separate,
later question ([FILES-ON-DEMAND.md](../../FILES-ON-DEMAND.md)).

## Goals

- **Open a cloud file in its app.** In the web file browser, opening a file whose type a switched-on Craft web app
  handles opens it in that app, in the browser, from the server's bytes. The app shown is the one in the "Opens in"
  column (`apps.toml` `default`).
- **Autosave, a write per registered edit.** Every edit the app registers is written back to the server: when the
  app reports unsaved changes (`dirty: true`), the page saves at once, with no timer,
  with the same guarded write as an upload: `PUT` with `If-Match` on the version it was last saved at, the old
  bytes kept in `.craftcloud/versions/<path>/<stamp>` (5 kept) by the snapshot rule below. A `412` (changed elsewhere) never overwrites: the save
  becomes a conflict copy beside the file, and the page says so.
- **New documents save themselves.** Starting a new document in a Craft app in the browser creates it on the server
  as "Untitled.<ext>" (the app's own default name and type) at the first save, never on open: opening an app and
  closing it leaves no empty file. A taken name becomes "Untitled 2.<ext>", "Untitled 3.<ext>" …; a new file is
  created with `If-None-Match: *` and never replaces one.
  - **Where:** the folder open in My files when the app was started from there; the top of My files when it was
    started without a folder (the header's Apps menu).
- **"New…" in My files,** next to New folder: pick an app, and an untitled document opens in it, saved into the
  folder being looked at.
- **Leaving with unsaved changes** (closing the editor or the tab before the last autosave landed) warns, through
  the app's `dirty` state.

## Non-goals

- Editing anything in CraftCloud's own UI. All editing is in the Craft apps.
- The desktop client, the sync folder, or any local copy.
- Apps without the `native` bridge (`bridge = "shim"`: VectorCraft, EffectCraft, PhotoCraft, DesignCraft,
  SoundCraft, TextureCraft, MaterialCraft; LightCraft's own bridge). The shim is handwritten JavaScript, a
  maintainer decision under the Rust-only rule; until then these apps keep opening from the Apps menu only, and
  their files keep downloading.
- Real-time co-editing.
- The slim image: without the `-apps` image (or with web apps off), My files behaves exactly as today.

## Anti-goals (a failure even if it works)

- A save that overwrites a change made elsewhere. Every write is guarded; a conflict is a copy, never a force.
- Work that lives only in the browser: a document with changes the server doesn't have, without the page saying so.
- A litter of empty "Untitled" files from apps opened and closed.
- Document bytes kept in browser storage (localStorage, IndexedDB, OPFS) by CraftCloud.

## Constraints

- **Rust only** (AGENTS.md rule 11): the editor page is CraftCloud's egui/wasm frontend; the iframe and the calls into
  it go through `web-sys`/`js-sys`, no handwritten JavaScript.
- **Never break wasm**; the web frontend's size is watched (`crates/ui-egui` builds for `wasm32-unknown-unknown`).
- **Same origin:** the `-apps` image serves the apps under `/apps/<id>/`, same-origin with the frontend, behind
  `craftcloud-admin`'s per-app gate. `craft-web-host` hears only a same-origin parent.
- **The protocol** is craft-libs `craft-web-host` version "1": `ready` (app → host), `host`, `open` (host → app,
  name + bytes), `save` (app → host: name, bytes, optional `id`, `saveAs`), `saved` (host → app, for a save with an
  `id`), `dirty`, `failed`, `handoff`. It has **no host → app "save now" message.**
- **Guards and versions** as the web upload already does them (`crates/ui-egui/src/web/files/upload.rs`).

## Approaches

**A. Trigger the app's own Save through its page API (chosen).** Most bridged apps also install craft-libs
`craft-web-api` on their window (`window.<app>.execute(command, params)`, same origin). The editor page calls
`execute("file.save", {})` on the framed app as soon as it reports `dirty: true`;
the app saves as if the person pressed Save, which in hosted mode posts `<app>:save` with the bytes; the page writes
them to the server. Works with today's apps and needs nothing upstream. Risk: each app's command name and its
behaviour for an untitled document (a name prompt?) must be checked per app; it relies on `window.<app>` being
reachable from the parent.

**B. A "save now" message in `craft-web-host`, upstream (follow-up).** A `save-request` host → app message is the
clean contract, but needs a craft-libs pull request (asked for before opening) and every app moving its craft-libs
pin. Proposed later to replace A's command call; A's page keeps working on apps that don't have it.

**C. Save only when the app saves (dropped).** The web builds have no autosave of their own, so in practice nothing
would be saved until the person pressed Save. That defeats the goal.

## Decided

- Approach A, browser only, after 0.3.0.
- **A write per registered edit** (owner, 2026-11-29): no autosave timer; each `dirty: true` from the app triggers a
  save.
- **The snapshot rule:** an autosave keeps the old bytes as a version on the first save of an editing session (the
  file as it was when opened), then at most once every 10 minutes while editing goes on. Other autosaves overwrite
  with the guard but keep no version, so the 5 kept versions span the session instead of its last minute.
- New documents go to the open folder, else the top of My files.
- Names: the app's default name, "Untitled" style, numbered on a clash; created at the first save, not on open.

## Calls made in writing this up (the owner can overrule)

- **A save under another name or format** (`.doc` saved as `.docx`, `.csv` as `.xlsx`, an untitled deck as
  `<title>.deckcraft`; GridCraft and CADCraft send `saveAs: false` even then, UPSTREAM.md A3) follows the standing
  rule that a save changing the name or format makes a sibling copy: the first such save creates the sibling (with
  `If-None-Match: *`), the editor is bound to it from then on, and the page says "Saved as report.xlsx beside
  report.csv". A save is an overwrite of the opened file only when its name equals the opened file's name; a
  differently named save never overwrites anything. Files whose app can't write their format back open the same
  way, never read-only.
- **After a conflict (412):** the save is written as a conflict copy, the editor is bound to that copy, and autosave
  carries on there; the page says so and links both. One conflict copy per conflict, never one per save. A new
  document's create that loses a name race retries with the next number; the document is bound to the name that
  landed.
- **Apps not yet verified:** `apps.toml` gets an `autosave` flag per app, set only for apps the spike (or a later
  check) verified. A bridged app without it opens its files with manual Save and a plain "Not saved automatically:
  press Save" marker; files of shim apps keep downloading.
- **The apps' own browser storage:** CraftCloud stores no document bytes in the browser; what each Craft app keeps
  for itself (recent files, recovery copies) is checked per app in the spike and recorded in UPSTREAM.md where it
  keeps documents. The intent's "nothing left behind" is CraftCloud's promise; the apps' share is reported, not
  enforced.

## Left to the builder

- **Spike first** (throwaway): host WordCraft in a page from the `-apps` image, call `execute("file.save")` from the
  parent, and record: the `save` message for an opened file and for a new document (its name, `saveAs`), whether a
  dialog appears, and the `dirty` sequence. Repeat for one more app (GridCraft) before building.
- How edits made while a save is in flight are written: at most one save in flight, and one more right after it
  when the app is still dirty, so no registered edit is left unwritten and saves never pile up. What the page shows
  (saving / saved / conflict / failed).
- How an app's default name maps to "Untitled.<ext>" when the app names it differently (WordCraft's is
  `Document.docx`): keep the app's name, or rename to "Untitled" at the first save. Proposal: keep the app's own
  name stem, numbered on a clash, so the design doesn't fight each app.
- The editor's URL (e.g. `/edit/<file id>` and `/new/<app>?in=<folder id>`), so a reload reopens the file.
- What "Open" does for a file whose default app is off or has no native bridge: download, as today.
- Tests: egui_kittest for the page states and the open/new paths; the guarded write and the clash naming as unit
  tests; `cargo xtask e2e-web` extended with an open-edit-autosave round trip in headless Chromium on the `-apps`
  image.
