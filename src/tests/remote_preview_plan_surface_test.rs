//! A paired crab's previews and plan strip (#3321).
//!
//! Two surfaces read files that live on the HOST: a document the transcript
//! points at, and the plan file behind the strip. Both used to be opened with
//! this machine's paths, which is a preview of nothing. The wire is `blob/fetch`
//! (the download half of #3319's upload) and `session/plan` (the host's own
//! loader, so the client never grows a second copy of the normalization rules).
//!
//! The GUI views cannot be driven in a unit test, so the window side is pinned
//! by source: the structural claims (who fetches before decoding, where the
//! cache lands) hold or the test fails.

use crate::a2a::handler::blob::{MAX_FETCH_BYTES, named_by_session, read_named_file};

fn handler(name: &str) -> &'static str {
    match name {
        "blob" => include_str!("../a2a/handler/blob.rs"),
        "sessions" => include_str!("../a2a/handler/sessions.rs"),
        "dispatch" => include_str!("../a2a/handler/dispatch.rs"),
        "client" => include_str!("../remote/instance_client.rs"),
        "crab_source" => include_str!("../ui_core/crab_source.rs"),
        "cache" => include_str!("../ui_core/remote_cache.rs"),
        "panel" => include_str!("../gui/remote_panel.rs"),
        "sessions_gui" => include_str!("../gui/dashboard_sessions.rs"),
        "instances_gui" => include_str!("../gui/dashboard_instances.rs"),
        "strip" => include_str!("../gui/plan_strip.rs"),
        "render" => include_str!("../gui/dashboard_render.rs"),
        "turns" => include_str!("../gui/dashboard_turns.rs"),
        other => panic!("unknown source {other}"),
    }
}

/// The permission model is the conversation: a path this session's rows never
/// named is refused, and the refusal says so instead of answering "not found".
#[test]
fn a_file_the_session_never_named_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let photo = dir.path().join("photo.png");
    std::fs::write(&photo, b"\x89PNG\r\n").unwrap();
    let photo = photo.to_str().unwrap();
    let marker = format!("<<IMG:{photo}>>");
    let named = named_by_session([marker.as_str()]);
    let err = read_named_file(&named, "/home/host/secrets.env").expect_err("must refuse");
    assert!(err.contains("never named"), "{err}");
    assert!(read_named_file(&named, photo).is_ok());
}

/// A marker of any kind counts, because a document or a clip is as much a row
/// of the conversation as a picture is.
#[test]
fn every_marker_kind_names_its_file() {
    let named = named_by_session([
        "<<IMG:/a/one.png>>",
        "<<VID:/a/two.mov>>",
        "<<AUD:/a/three.m4a>>",
    ]);
    for path in ["/a/one.png", "/a/two.mov", "/a/three.m4a"] {
        assert!(named.contains(path), "{path} missing from {named:?}");
    }
}

/// A directory, a missing file and an oversized one are three different
/// answers: a single "could not read" would leave the reader guessing which.
#[test]
fn a_refusal_says_which_kind_of_no_it_is() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path().join("folder");
    std::fs::create_dir(&dir).expect("mkdir");
    let mut named = std::collections::HashSet::new();
    named.insert(dir.display().to_string());

    let err = read_named_file(&named, &dir.display().to_string()).expect_err("a dir is not a file");
    assert!(err.contains("is not a file"), "{err}");

    let big = tmp.path().join("huge.bin");
    let file = std::fs::File::create(&big).expect("create");
    file.set_len(MAX_FETCH_BYTES + 1).expect("set_len");
    named.insert(big.display().to_string());
    let err = read_named_file(&named, &big.display().to_string()).expect_err("over the ceiling");
    assert!(err.contains("at most"), "{err}");

    named.insert(tmp.path().join("gone.pdf").display().to_string());
    let err = read_named_file(&named, &tmp.path().join("gone.pdf").display().to_string())
        .expect_err("missing");
    assert!(err.contains("No such file"), "{err}");
}

/// The bytes that come back are the bytes on disk, base64 for the wire, with
/// the size the caller uses to prove nothing was truncated.
#[test]
fn a_named_file_travels_whole() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let path = tmp.path().join("nota.md");
    std::fs::write(&path, b"# titulo\n\ncorpo").expect("write");
    let named = named_by_session([format!("<<IMG:{}>>", path.display()).as_str()]);
    let (name, size, encoded) = read_named_file(&named, &path.display().to_string()).expect("read");
    assert_eq!(name, "nota.md");
    assert_eq!(size, 15);
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .expect("decode");
    assert_eq!(bytes, b"# titulo\n\ncorpo");
}

/// One loader, on the side that owns the file: the host parses with
/// `load_plan_from_path`, so legacy statuses and the #20 approval demotion are
/// applied once. A second parser in the client would drift from it.
#[test]
fn the_host_parses_the_plan_with_its_own_loader() {
    let sessions = handler("sessions");
    let body = sessions
        .split_once("pub async fn handle_session_plan")
        .expect("the handler exists")
        .1;
    assert!(
        body.contains("crate::utils::plan_files::load_plan_from_path(&path)"),
        "the handler must use the loader the window uses"
    );
    assert!(
        !body.contains("serde_json::from_str"),
        "hand-parsing the plan here would be a second loader"
    );
    assert!(
        body.contains("\"plan\":"),
        "the document travels under its own key"
    );
    assert!(
        body.contains("project_session_dir"),
        "the host resolves the project binding, which the client cannot"
    );
}

/// Both methods exist on the wire, are dispatched, and sit on the side of the
/// scope wall their capability warrants: reading a document the host already
/// showed is `read`, writing a copy into it is `manage`.
#[test]
fn the_two_methods_are_wired_and_scoped() {
    let dispatch = handler("dispatch");
    assert!(dispatch.contains("\"blob/fetch\" => blob::handle_blob_fetch("));
    assert!(dispatch.contains("\"session/plan\" => sessions::handle_session_plan("));

    let scopes = include_str!("../remote/scopes.rs");
    let read_arm = scopes
        .split_once("=> Some(SCOPE_READ)")
        .expect("the read arm exists")
        .0;
    assert!(
        read_arm.contains("\"session/plan\""),
        "session/plan is a read"
    );
    let manage_arm = scopes
        .split_once("=> Some(SCOPE_MANAGE)")
        .expect("the manage arm exists")
        .0;
    assert!(
        manage_arm.contains("\"blob/fetch\""),
        "blob/fetch is manage"
    );
}

/// The client speaks both methods and keeps the long timeout: a document over
/// a slow link is still one call, and the short probe timeout would cut it.
#[test]
fn the_client_calls_the_two_methods_with_the_long_timeout() {
    let client = handler("client");
    let fetch = client
        .split_once("pub async fn fetch_blob")
        .expect("fetch_blob exists")
        .1;
    assert!(fetch.contains("\"blob/fetch\""));
    assert!(fetch.contains("UPLOAD_TIMEOUT"));
    let plan = client
        .split_once("pub async fn session_plan")
        .expect("session_plan exists")
        .1;
    assert!(plan.contains("\"session/plan\""));
    assert!(plan.contains("\"plan\""));
}

/// The copy lands under a directory keyed by the host, so two paired crabs that
/// both hold `/home/x/a.pdf` never show each other's file.
#[test]
fn the_cache_is_keyed_by_the_host() {
    let cache = handler("cache");
    assert!(cache.contains("pub const CACHE_DIR: &str = \"remote_cache\";"));
    assert!(
        cache
            .split_once("pub fn host_dir")
            .expect("host_dir")
            .1
            .contains("host_key(base_url)"),
        "the cache directory is the host's"
    );
    let crab = handler("crab_source");
    let fetch = crab
        .split_once("pub async fn fetch_attachment")
        .expect("fetch_attachment exists")
        .1;
    assert!(fetch.contains("remote.target().base_url"));
    assert!(fetch.contains("remote_cache::store"));
}

/// The window fetches BEFORE it decodes: the fetch result is what the local
/// open receives. A click over a paired crab must never reach the decoder with
/// the host's path.
#[test]
fn the_window_fetches_before_it_draws() {
    let gui = handler("sessions_gui");
    let body = gui
        .split_once("pub(crate) fn open_preview(")
        .expect("open_preview exists")
        .1;
    let remote_branch = body
        .split_once("fn open_preview_local(")
        .expect("the split")
        .0;
    let fetch = remote_branch
        .find("crab.fetch_attachment(session, &source)")
        .expect("the remote branch fetches");
    let draw = remote_branch
        .find("this.open_preview_local(cache, cx)")
        .expect("the copy is what gets drawn");
    assert!(fetch < draw, "the fetch must come first");
    assert!(
        !remote_branch.contains("preview_document::parse(&source"),
        "the host's path must never reach a local parser"
    );
}

/// The strip gets the host's document, and stops stating anything: no path, so
/// `refresh` has nothing to read and cannot resurrect a local plan.
#[test]
fn the_strip_reads_the_host_document_and_stops_stat_ing() {
    let strip = handler("strip");
    let refresh = strip
        .split_once("pub fn refresh(&mut self)")
        .expect("refresh exists")
        .1;
    let guard = refresh
        .find("if self.remote.is_some()")
        .expect("refresh must stop for a remote document");
    let stat = refresh
        .find("file_stamp_at")
        .expect("the stat call is below");
    assert!(guard < stat, "the guard has to come before the stat");
    assert!(
        strip.contains("pub fn set_remote_document"),
        "the strip needs a way to take the wire document"
    );
    let set_path = strip
        .split_once("pub fn set_path(&mut self, path: Option<PathBuf>)")
        .expect("set_path exists")
        .1;
    assert!(
        set_path
            .split_once("self.refresh();")
            .expect("body")
            .0
            .contains("self.remote = None"),
        "a local path must clear the host's document"
    );
}

/// The strip is fed from the panel's reads, so opening a host conversation and
/// every tail reload carry the plan, and a swap drops it.
#[test]
fn the_panel_carries_the_plan_and_a_swap_drops_it() {
    let gui = handler("instances_gui");
    assert!(
        gui.contains("crab.plan_document(session_id).await"),
        "the panel asks the host for its plan"
    );
    assert_eq!(
        gui.matches("this.plan.set_remote_document(Some((plan_key, plan)))")
            .count(),
        2,
        "both the open and the tail reload install the document"
    );
    let clear = gui
        .split_once("fn clear_crab_stores(&mut self)")
        .expect("clear_crab_stores exists")
        .1;
    let clear_body = clear.split_once("\n    }").expect("body").0;
    assert!(
        clear_body.contains("self.plan.set_remote_document(None)"),
        "the crab that left keeps no plan on screen"
    );
    let render = handler("render");
    assert!(
        render.contains("if self.instance_remote_open() {\n            self.plan_for = None;"),
        "the local plan lookup must stay off a host conversation"
    );
}

/// The local lookup can answer AFTER the host's document landed, because the
/// answer comes off the DB and the document comes off the wire. When it does,
/// the path it names is a file on THIS machine and the strip is drawing a
/// conversation that lives THERE: painting it would put this machine's plan
/// under the host's conversation. The strip's own state decides, not the
/// window's, because the window's state is one frame behind the strip's.
#[test]
fn a_local_lookup_never_repaints_the_host_strip() {
    let turns = handler("turns");
    let branch = turns
        .split_once("TurnEvent::PlanPath { session, path }")
        .expect("the plan path branch exists")
        .1;
    let guard = branch
        .find("!self.plan.is_remote()")
        .expect("the strip's own state guards the local answer");
    let paint = branch
        .find("self.plan.set_path(path)")
        .expect("the path is painted below");
    assert!(guard < paint, "the guard has to come before the paint");
    assert!(
        !branch.contains("self.instance_remote_open()"),
        "the window's state is one frame behind the strip's"
    );
    let strip = handler("strip");
    assert!(
        strip.contains("pub fn is_remote(&self) -> bool"),
        "the strip has to be able to say whose plan it draws"
    );
}

/// The remote panel builds its rows with `remote: true`, which is what keeps
/// the tiles off this machine (#3320) and what tells #3321's preview path that
/// the file is not here.
#[test]
fn the_panel_declares_its_rows_remote() {
    let panel = handler("panel");
    let hooks = panel
        .split_once("fn read_only_hooks")
        .expect("read_only_hooks exists")
        .1;
    assert!(hooks.contains("remote: true"));
}
