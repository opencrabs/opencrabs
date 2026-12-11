//! The switch between this machine's crab and a paired one answers the same
//! for the same ledger (#3245, part of #3210).
//!
//! `ui_core::crab_source::CrabSource` is the one door the window asks
//! through: `Local` delegates to `services` over a database path, `Remote`
//! to `remote::instance_client` over the A2A gateway. Both hand back
//! `db::models` rows, so a remote session is painted by the local painter.
//! What that costs is the risk of the two arms drifting: a remote read that
//! drops a column, or a remote write that leaves the ledger in another state
//! than the local one.
//!
//! These tests serve one file-backed ledger through the real router on a
//! loopback socket and read it through both arms. Reads compare the rows
//! field by field; writes run once per arm on two ledgers seeded alike and
//! compare what the ledger holds afterwards.

use std::time::Duration;

use tempfile::TempDir;
use uuid::Uuid;

use crate::a2a::handler::{self, gui_stream};
use crate::a2a::pairing_http::new_pair_hits;
use crate::a2a::server::{A2aState, build_router};
use crate::a2a::test_helpers::helpers;
use crate::brain::agent::ProgressEvent;
use crate::db::Database;
use crate::db::models::{Message, Session, TitleSource};
use crate::db::repository::SessionRepository;
use crate::remote::events::Event;
use crate::remote::instance_client::{
    Failure, RemoteMessage, RemoteSession, events_url, failure_of, parse_sse_line, websocket_base,
};
use crate::remote::pairing::PairingStore;
use crate::services::{MessageService, ServiceContext, SessionService};
use crate::ui_core::crab_source::{CrabSource, message_from_remote, session_from_remote};

/// The gateway's api key. It grants every scope, `a2a:manage` included, so
/// the write arm is not refused before it reaches the service.
const KEY: &str = "crab-source-parity-key";

/// One ledger, served, and both doors onto it.
struct Crab {
    _dir: TempDir,
    ctx: ServiceContext,
    url: String,
    local: CrabSource,
    remote: CrabSource,
}

async fn crab() -> Crab {
    crab_in_home(None).await
}

/// [`crab`], with the host's `opencrabs_home()` pointed at `home` for every
/// request it serves (#3401). The override is a task-local, so it is set
/// around each request's handler, the future that reads the home: the
/// served host then decides proposals in its own scratch home, never in the
/// home of the machine running the test.
async fn crab_in_home(home: Option<std::path::PathBuf>) -> Crab {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("crab.db");
    let db = Database::connect(&db_path).await.expect("connect");
    db.run_migrations().await.expect("migrate");
    let ctx = ServiceContext::new(db.pool().clone());
    let state = A2aState {
        task_store: handler::new_task_store(),
        cancel_store: handler::new_cancel_store(),
        host: "127.0.0.1".to_string(),
        port: 18790,
        agent_service: helpers::placeholder_agent_service().await,
        service_context: ctx.clone(),
        api_key: Some(KEY.to_string()),
        pairing: PairingStore::new(dir.path().join("pairing.json")),
        pair_hits: new_pair_hits(),
        remote_state_dir: dir.path().to_path_buf(),
    };
    let app = build_router(state, &[]);
    let app = match home {
        Some(home) => app.layer(axum::middleware::from_fn(
            move |req: axum::extract::Request, next: axum::middleware::Next| {
                let home = home.clone();
                async move {
                    crate::config::profile::with_home_override_async(home, next.run(req)).await
                }
            },
        )),
        None => app,
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move { axum::serve(listener, app).await });
    Crab {
        _dir: dir,
        ctx,
        url: format!("http://{addr}"),
        local: CrabSource::local(db_path),
        remote: CrabSource::remote(
            "parity-host".to_string(),
            format!("http://{addr}"),
            Some(KEY.to_string()),
        ),
    }
}

/// A session with a plain user row, an assistant row that measured
/// everything a settled turn measures, and a continuation row, so every
/// optional column is non-empty and a column one arm drops shows up as a
/// mismatch rather than as two `None`s.
async fn seeded(ctx: &ServiceContext, title: &str) -> Uuid {
    let sessions = SessionService::new(ctx.clone());
    let session = sessions
        .create_session(Some(title.to_string()))
        .await
        .expect("session");
    let messages = MessageService::new(ctx.clone());
    messages
        .create_message(session.id, "user".to_string(), "olá 🦀".to_string())
        .await
        .expect("user row");
    let mut answer = messages
        .create_message(session.id, "assistant".to_string(), String::new())
        .await
        .expect("assistant row");
    answer.content = "resposta".to_string();
    answer.thinking = Some("pensei".to_string());
    answer.input_tokens = Some(1234);
    answer.duration_secs = Some(7);
    answer.ctx_window = Some(200_000);
    answer.tokens_per_sec = Some(42.5);
    answer.tool_calls = Some(3);
    messages.update_message(&answer).await.expect("settle");
    messages
        .create_continuation_message(session.id, "user".to_string(), "e mais".to_string())
        .await
        .expect("continuation row");
    session.id
}

/// What the rail reads off a session row. The wire carries only these, so
/// these are what both arms must agree on; stamps at the second, the wire's
/// resolution.
fn rail_view(s: &Session) -> (Uuid, Option<String>, Option<String>, i64, i64) {
    (
        s.id,
        s.title.clone(),
        s.model.clone(),
        s.created_at.timestamp(),
        s.updated_at.timestamp(),
    )
}

/// What the transcript painter reads off a row, destructured from the wire
/// type so a field added to `RemoteMessage` does not compile here until
/// someone states what it must equal on the local row.
fn assert_row_matches(remote: &Message, local: &Message) {
    // Exhaustive on purpose: a field added to the wire row does not compile
    // here until it is compared below.
    let RemoteMessage {
        id: _,
        role: _,
        content: _,
        created_at: _,
        thinking: _,
        tool_calls: _,
        duration_secs: _,
        ctx_window: _,
        tokens_per_sec: _,
        input_tokens: _,
        continuation: _,
        // Reactions are not a column of the row: both arms hand them back
        // beside the rows, keyed by id, and `transcript_reactions` compares
        // them there (#3367).
        reactions: _,
    } = RemoteMessage::default();
    assert_eq!(remote.id, local.id);
    assert_eq!(remote.session_id, local.session_id);
    assert_eq!(remote.role, local.role);
    assert_eq!(remote.content, local.content);
    assert_eq!(remote.created_at.timestamp(), local.created_at.timestamp());
    assert_eq!(remote.thinking, local.thinking);
    assert_eq!(remote.tool_calls, local.tool_calls);
    assert_eq!(remote.duration_secs, local.duration_secs);
    assert_eq!(remote.ctx_window, local.ctx_window);
    assert_eq!(remote.tokens_per_sec, local.tokens_per_sec);
    assert_eq!(remote.input_tokens, local.input_tokens);
    assert_eq!(remote.continuation, local.continuation);
}

// ── reads ──────────────────────────────────────────────────────────────────

#[tokio::test]
async fn crab_source_lists_the_same_sessions_local_and_remote() {
    let crab = crab().await;
    seeded(&crab.ctx, "primeira, ação").await;
    seeded(&crab.ctx, "segunda").await;

    let local = crab.local.list_sessions(50).await.expect("local list");
    let remote = crab.remote.list_sessions(50).await.expect("remote list");

    assert_eq!(local.len(), 2, "two sessions seeded, two listed");
    let local: Vec<_> = local.iter().map(rail_view).collect();
    let remote: Vec<_> = remote.iter().map(rail_view).collect();
    assert_eq!(remote, local, "same rows, same order");
}

/// The rail groups a topic under its parent (#2701), so the parent of every
/// listed row has to come through the remote arm too. Without it a remote
/// rail painted every topic as one more loose row (#3393).
#[tokio::test]
async fn crab_source_lists_the_same_topic_parents_local_and_remote() {
    let crab = crab().await;
    let parent = seeded(&crab.ctx, "pai").await;
    let child = seeded(&crab.ctx, "filho").await;
    seeded(&crab.ctx, "solta").await;
    SessionRepository::new(crab.ctx.pool())
        .attach_topic(child, parent)
        .await
        .expect("attach");

    let local = crab.local.list_rail(50).await.expect("local rail").parents;
    let remote = crab
        .remote
        .list_rail(50)
        .await
        .expect("remote rail")
        .parents;

    assert_eq!(
        local.get(&child),
        Some(&parent),
        "the topic names its parent"
    );
    assert_eq!(local.len(), 1, "only the topic has a parent");
    assert_eq!(remote, local, "the remote arm reads the same family");
}

/// The rail draws a pinned row's pin and lifts it to the top (#2353), so the
/// pinned set has to come with the page from either crab. A paired crab's row
/// used to be drawn unpinned whatever its host held, and its Pin wrote this
/// machine's sidecar under the host's id (#3409).
#[tokio::test]
async fn crab_source_lists_the_same_pins_local_and_remote() {
    let crab = crab().await;
    let pinned = seeded(&crab.ctx, "fixa").await;
    seeded(&crab.ctx, "solta").await;
    SessionService::new(crab.ctx.clone())
        .set_favorite(pinned, true)
        .await
        .expect("pin");

    let local = crab.local.list_rail(50).await.expect("local rail").pinned;
    let remote = crab.remote.list_rail(50).await.expect("remote rail").pinned;

    assert_eq!(
        local,
        std::collections::HashSet::from([pinned]),
        "only the pinned row"
    );
    assert_eq!(remote, local, "the remote arm reads the host's sidecar");
}

/// Pin and unpin through either arm leave the same sidecar (#3409): the
/// local arm writes this machine's, the remote arm the host's over
/// `session/pin`, both through `SessionService::set_favorite`.
#[tokio::test]
async fn crab_source_pins_the_same_local_and_remote() {
    let by_local = crab().await;
    let by_remote = crab().await;
    for (crab, source) in [
        (&by_local, &by_local.local),
        (&by_remote, &by_remote.remote),
    ] {
        let kept = seeded(&crab.ctx, "fica").await;
        let dropped = seeded(&crab.ctx, "sai").await;
        source.set_favorite(kept, true).await.expect("pin");
        source.set_favorite(dropped, true).await.expect("pin");
        source.set_favorite(dropped, false).await.expect("unpin");
        let pins = SessionService::new(crab.ctx.clone())
            .session_favorites()
            .await
            .expect("favorites");
        assert_eq!(pins, vec![kept.to_string()], "{dropped} was unpinned");
    }
}

/// A pin is a host write: a pairing without `a2a:manage` is refused, and the
/// switch names the refusal as the pairing's (#3409).
#[tokio::test]
async fn a_pin_needs_manage() {
    let crab = crab().await;
    let id = seeded(&crab.ctx, "só leitura").await;
    let store = PairingStore::new(crab._dir.path().join("pairing.json"));
    let scopes = vec!["a2a:read".to_string(), "a2a:send".to_string()];
    let code = store.mint_code(&scopes).expect("mint");
    let (token, _) = store.verify_code(&code, "read-only").expect("redeem");
    let read_only = CrabSource::remote("read-only".to_string(), crab.url.clone(), Some(token));

    let refused = read_only
        .set_favorite(id, true)
        .await
        .expect_err("a read-only pairing may not pin");
    assert_eq!(failure_of(&refused), Some(Failure::Unauthorized));
    assert!(
        SessionService::new(crab.ctx.clone())
            .session_favorites()
            .await
            .expect("favorites")
            .is_empty(),
        "the refusal wrote nothing"
    );
}

/// A read-only pairing for `crab`, the default `opencrabs connect` mints.
fn read_send_pairing(crab: &Crab) -> CrabSource {
    let store = PairingStore::new(crab._dir.path().join("pairing.json"));
    let scopes = vec!["a2a:read".to_string(), "a2a:send".to_string()];
    let code = store.mint_code(&scopes).expect("mint");
    let (token, _) = store.verify_code(&code, "read-send").expect("redeem");
    CrabSource::remote("read-send".to_string(), crab.url.clone(), Some(token))
}

/// The topic info panel reads the same through either arm (#3410), and a
/// pairing that may only read still opens it: the panel is a look, like the
/// topic grouping the strip already reads.
#[tokio::test]
async fn crab_source_reads_the_same_topic_info_local_and_remote() {
    let crab = crab().await;
    let parent = seeded(&crab.ctx, "pai").await;
    let topic = SessionService::new(crab.ctx.clone())
        .create_topic(parent, "tema")
        .await
        .expect("topic");

    let local = crab.local.topic_info(topic).await.expect("local info");
    let remote = crab.remote.topic_info(topic).await.expect("remote info");
    assert_eq!(remote, local, "same panel from either arm");
    let info = local.expect("the topic exists");
    assert_eq!(info.parent_title.as_deref(), Some("pai"));

    let read_only = read_send_pairing(&crab);
    assert_eq!(
        read_only
            .topic_info(topic)
            .await
            .expect("a read pairing reads"),
        Some(info)
    );
    assert_eq!(
        crab.remote
            .topic_info(Uuid::new_v4())
            .await
            .expect("a missing session is no panel"),
        None
    );
}

/// Close and reopen through either arm leave the same closed set (#3410):
/// the local arm writes this machine's ledger, the remote arm the host's over
/// `session/close`, both through `SessionService::set_closed`.
#[tokio::test]
async fn crab_source_closes_the_same_local_and_remote() {
    let by_local = crab().await;
    let by_remote = crab().await;
    for (crab, source) in [
        (&by_local, &by_local.local),
        (&by_remote, &by_remote.remote),
    ] {
        let parent = seeded(&crab.ctx, "pai").await;
        let sessions = SessionService::new(crab.ctx.clone());
        let kept = sessions.create_topic(parent, "fica").await.expect("topic");
        let reopened = sessions.create_topic(parent, "volta").await.expect("topic");
        source.set_closed(kept, true).await.expect("close");
        source.set_closed(reopened, true).await.expect("close");
        source.set_closed(reopened, false).await.expect("reopen");
        let closed = SessionRepository::new(crab.ctx.pool())
            .closed_ids()
            .await
            .expect("closed");
        assert_eq!(closed, vec![kept], "{reopened} was reopened");
    }
}

/// Closing is a host write: a pairing without `a2a:manage` is refused, and
/// the switch names the refusal as the pairing's (#3410).
#[tokio::test]
async fn a_close_needs_manage() {
    let crab = crab().await;
    let parent = seeded(&crab.ctx, "pai").await;
    let topic = SessionService::new(crab.ctx.clone())
        .create_topic(parent, "tema")
        .await
        .expect("topic");

    let refused = read_send_pairing(&crab)
        .set_closed(topic, true)
        .await
        .expect_err("a read-only pairing may not close");
    assert_eq!(failure_of(&refused), Some(Failure::Unauthorized));
    assert!(
        SessionRepository::new(crab.ctx.pool())
            .closed_ids()
            .await
            .expect("closed")
            .is_empty(),
        "the refusal wrote nothing"
    );
}

#[tokio::test]
async fn crab_source_reads_the_same_transcript_local_and_remote() {
    let crab = crab().await;
    let id = seeded(&crab.ctx, "conversa").await;

    let local = crab.local.transcript(id, 40).await.expect("local read");
    let remote = crab.remote.transcript(id, 40).await.expect("remote read");

    assert_eq!(local.title.as_deref(), Some("conversa"));
    assert_eq!(remote.title, local.title);
    assert_eq!(remote.context_id, local.context_id);
    assert_eq!(local.messages.len(), 3, "the seed wrote three rows");
    assert_eq!(remote.messages.len(), local.messages.len());
    for (r, l) in remote.messages.iter().zip(&local.messages) {
        assert_row_matches(r, l);
    }
    // The seed only guards the emitter if it really measured something.
    assert!(remote.messages[1].thinking.is_some());
    assert!(remote.messages[2].continuation);
}

#[tokio::test]
async fn crab_source_pages_keep_the_newest_rows_on_both_arms() {
    let crab = crab().await;
    let id = seeded(&crab.ctx, "página").await;

    let local = crab.local.transcript(id, 2).await.expect("local page");
    let remote = crab.remote.transcript(id, 2).await.expect("remote page");

    assert_eq!(local.messages.len(), 2);
    assert_eq!(remote.messages.len(), 2);
    for (r, l) in remote.messages.iter().zip(&local.messages) {
        assert_row_matches(r, l);
    }
    assert_eq!(
        local.messages[1].content, "e mais",
        "the newest row is kept"
    );
}

#[tokio::test]
async fn crab_source_refuses_a_missing_session_on_both_arms() {
    let crab = crab().await;
    let missing = Uuid::new_v4();
    assert!(crab.local.transcript(missing, 40).await.is_err());
    assert!(crab.remote.transcript(missing, 40).await.is_err());
}

// ── writes ─────────────────────────────────────────────────────────────────

/// Everything a write may change in the ledger, per session, keyed by title
/// so two ledgers seeded alike compare without their ids.
#[derive(Debug, PartialEq)]
struct Row {
    title: Option<String>,
    title_source: TitleSource,
    archived: bool,
    parent_title: Option<String>,
    topics_enabled: bool,
}

async fn ledger(ctx: &ServiceContext) -> Vec<Row> {
    let repo = SessionRepository::new(ctx.pool());
    let all = SessionService::new(ctx.clone())
        .list_sessions(crate::db::repository::SessionListOptions {
            include_archived: true,
            ..Default::default()
        })
        .await
        .expect("list");
    let parents = repo.topic_parents().await.expect("parents");
    let enabled = repo.topic_enabled_ids().await.expect("topics flag");
    let title_of = |id: Uuid| {
        all.iter()
            .find(|s| s.id == id)
            .and_then(|s| s.title.clone())
    };
    let mut rows: Vec<Row> = all
        .iter()
        .map(|s| Row {
            title: s.title.clone(),
            title_source: s.title_source,
            archived: s.archived_at.is_some(),
            parent_title: parents
                .iter()
                .find(|(child, _)| *child == s.id)
                .and_then(|(_, parent)| title_of(*parent)),
            topics_enabled: enabled.contains(&s.id),
        })
        .collect();
    rows.sort_by(|a, b| a.title.cmp(&b.title));
    rows
}

/// Run the same writes through one arm: rename, open a topic, attach a
/// session as a topic, switch topics on and off, fold, and delete.
async fn writes(source: &CrabSource, ctx: &ServiceContext) -> usize {
    let parent = seeded(ctx, "pai").await;
    let child = seeded(ctx, "filho").await;
    let doomed = seeded(ctx, "apagar").await;

    source
        .rename_session(parent, "pai renomeado")
        .await
        .expect("rename");
    let topic = source
        .create_topic(parent, "tópico")
        .await
        .expect("create topic");
    assert_ne!(topic, parent);
    source.attach_topic(child, parent).await.expect("attach");
    source
        .set_topics_enabled(doomed, true)
        .await
        .expect("topics on");
    let folded = source.merge_topics(parent).await.expect("fold");
    source.delete_session(doomed).await.expect("delete");
    folded
}

#[tokio::test]
async fn crab_source_writes_leave_the_same_ledger_local_and_remote() {
    let by_local = crab().await;
    let by_remote = crab().await;

    let local_folded = writes(&by_local.local, &by_local.ctx).await;
    let remote_folded = writes(&by_remote.remote, &by_remote.ctx).await;

    assert_eq!(
        remote_folded, local_folded,
        "the fold brought the same home"
    );
    assert_eq!(local_folded, 2, "the topic and the attached session");
    let local = ledger(&by_local.ctx).await;
    assert_eq!(ledger(&by_remote.ctx).await, local);
    let renamed = local
        .iter()
        .find(|r| r.title.as_deref() == Some("pai renomeado"))
        .expect("the rename landed");
    assert_eq!(
        renamed.title_source,
        TitleSource::Manual,
        "the name is the human's"
    );
}

/// New on either arm opens one empty "New Chat" row (#3396): the window's New
/// on a paired crab makes the same session the local New makes here.
#[tokio::test]
async fn crab_source_new_opens_the_same_session_local_and_remote() {
    let by_local = crab().await;
    let by_remote = crab().await;

    let local_id = by_local
        .local
        .create_session(None)
        .await
        .expect("local new");
    let remote_id = by_remote
        .remote
        .create_session(None)
        .await
        .expect("remote new");

    let local = ledger(&by_local.ctx).await;
    assert_eq!(local.len(), 1, "one session, made by New");
    assert_eq!(local[0].title.as_deref(), Some("New Chat"));
    assert_eq!(ledger(&by_remote.ctx).await, local);
    for (source, id) in [(&by_local.local, local_id), (&by_remote.remote, remote_id)] {
        let read = source
            .transcript(id, 10)
            .await
            .expect("the new session reads");
        assert!(read.messages.is_empty(), "New opens an empty conversation");
    }
}

/// New on a paired crab, over the `read,send` pairing the window holds, opens
/// a session the first message then lands in (#3396). The window used to send
/// with no session at all: the host opened one the window never learned, and
/// the panel stayed blank. Now the send names the session New made, the host
/// binds the turn's context to it, and the transcript read the panel does
/// next hands that context back, so the second send joins the same session.
#[tokio::test]
async fn a_new_remote_session_receives_the_first_message() {
    let crab = crab().await;
    let store = PairingStore::new(crab._dir.path().join("pairing.json"));
    let scopes = vec!["a2a:read".to_string(), "a2a:send".to_string()];
    let code = store.mint_code(&scopes).expect("mint");
    let (token, _) = store.verify_code(&code, "window").expect("redeem");
    let window = CrabSource::remote("window".to_string(), crab.url.clone(), Some(token));

    let id = window
        .create_session(None)
        .await
        .expect("a send-scoped pairing may open a session");
    let sid = id.to_string();
    let sent = window
        .require_remote()
        .expect("remote arm")
        .send_turn("olá do outro lado", None, Some(&sid))
        .await
        .expect("the first message goes out");
    let context = sent.context_id.expect("the host names the turn's context");

    assert_eq!(
        crate::a2a::persistence::lookup_session_for_context(&crab.ctx.pool(), &context).await,
        Some(id),
        "the first message lands in the session New opened"
    );
    assert_eq!(
        ledger(&crab.ctx).await.len(),
        1,
        "the send must not open a second session beside it"
    );
    let read = window.transcript(id, 10).await.expect("the panel's read");
    assert_eq!(read.context_id.as_deref(), Some(context.as_str()));
}

#[tokio::test]
async fn crab_source_reports_a_refused_attach_on_both_arms() {
    let crab = crab().await;
    let id = seeded(&crab.ctx, "sozinho").await;
    assert!(crab.local.attach_topic(id, id).await.is_err());
    assert!(crab.remote.attach_topic(id, id).await.is_err());
}

/// A pairing minted without `a2a:manage` is refused a write by the gateway's
/// scope gate, and the switch names that as the pairing's refusal, not as a
/// transport error. The gate answers HTTP 200 with `INSUFFICIENT_SCOPE`, so a
/// client that only looks for 401/403 would call it `Other`.
#[tokio::test]
async fn crab_source_names_a_write_without_manage_as_a_refusal() {
    let crab = crab().await;
    let id = seeded(&crab.ctx, "só leitura").await;
    let store = PairingStore::new(crab._dir.path().join("pairing.json"));
    let scopes = vec!["a2a:read".to_string(), "a2a:send".to_string()];
    let code = store.mint_code(&scopes).expect("mint");
    let (token, _) = store.verify_code(&code, "read-only").expect("redeem");
    let read_only = CrabSource::remote("read-only".to_string(), crab.url.clone(), Some(token));

    let refused = read_only
        .rename_session(id, "não deve pegar")
        .await
        .expect_err("a read-only pairing may not write");
    assert_eq!(failure_of(&refused), Some(Failure::Unauthorized));
}

/// What the menu's move and icon writes leave behind: each row's title, its
/// parent's title and its icon.
async fn families(ctx: &ServiceContext) -> Vec<(Option<String>, Option<String>, Option<String>)> {
    let repo = SessionRepository::new(ctx.pool());
    let all = SessionService::new(ctx.clone())
        .list_sessions(crate::db::repository::SessionListOptions {
            include_archived: true,
            ..Default::default()
        })
        .await
        .expect("list");
    let parents = repo.topic_parents().await.expect("parents");
    let icons = repo.topic_icons().await.expect("icons");
    let title_of = |id: Uuid| {
        all.iter()
            .find(|s| s.id == id)
            .and_then(|s| s.title.clone())
    };
    let mut rows: Vec<_> = all
        .iter()
        .map(|s| {
            (
                s.title.clone(),
                parents
                    .iter()
                    .find(|(child, _)| *child == s.id)
                    .and_then(|(_, parent)| title_of(*parent)),
                icons
                    .iter()
                    .find(|(id, _)| *id == s.id)
                    .map(|(_, icon)| icon.clone()),
            )
        })
        .collect();
    rows.sort();
    rows
}

/// The rail menu's move and icon through one arm (#3376): a topic leaves its
/// group for the top level, another takes an icon, a third has its icon
/// cleared.
async fn move_and_icon(source: &CrabSource, ctx: &ServiceContext) {
    let parent = seeded(ctx, "pai").await;
    let leaving = source.create_topic(parent, "sai").await.expect("topic");
    let staying = source.create_topic(parent, "fica").await.expect("topic");
    source
        .move_topic(leaving, None)
        .await
        .expect("move to the top level");
    source
        .set_session_icon(staying, Some("\u{1f980}"))
        .await
        .expect("icon");
    source
        .set_session_icon(parent, Some("\u{1f4a1}"))
        .await
        .expect("icon");
    source
        .set_session_icon(parent, None)
        .await
        .expect("clear the icon");
}

#[tokio::test]
async fn crab_source_moves_and_sets_icons_the_same_local_and_remote() {
    let by_local = crab().await;
    let by_remote = crab().await;

    move_and_icon(&by_local.local, &by_local.ctx).await;
    move_and_icon(&by_remote.remote, &by_remote.ctx).await;

    let local = families(&by_local.ctx).await;
    assert_eq!(families(&by_remote.ctx).await, local);
    let row = |title: &str| {
        local
            .iter()
            .find(|r| r.0.as_deref() == Some(title))
            .unwrap_or_else(|| panic!("{title} is on the ledger"))
            .clone()
    };
    assert_eq!(row("sai").1, None, "the moved topic sits at the top level");
    assert_eq!(row("fica").1.as_deref(), Some("pai"), "its sibling stays");
    assert_eq!(
        row("fica").2.as_deref(),
        Some("\u{1f980}"),
        "the icon landed"
    );
    assert_eq!(row("pai").2, None, "the cleared icon is gone");
}

// ── row actions (#3367) ────────────────────────────────────────────────────

/// The row ids of one session, oldest first.
async fn row_ids(ctx: &ServiceContext, session: Uuid) -> Vec<Uuid> {
    MessageService::new(ctx.clone())
        .list_messages_for_session(session)
        .await
        .expect("rows")
        .iter()
        .map(|m| m.id)
        .collect()
}

/// A transcript's reactions, keyed by the row's place in the session rather
/// than its id, so two ledgers seeded alike compare.
fn reactions_by_place(
    ids: &[Uuid],
    reactions: &std::collections::HashMap<Uuid, Vec<(String, usize)>>,
) -> Vec<(usize, Vec<(String, usize)>)> {
    let mut out: Vec<(usize, Vec<(String, usize)>)> = reactions
        .iter()
        .map(|(id, list)| {
            let place = ids
                .iter()
                .position(|known| known == id)
                .expect("a reaction names a row of the session");
            (place, list.clone())
        })
        .collect();
    out.sort();
    out
}

/// The row menu's reactions through one arm: a crab on the question, two on
/// the answer, and the first answer crab taken back. Answers which way each
/// toggle went.
async fn reactions(source: &CrabSource, ctx: &ServiceContext) -> (Uuid, Vec<bool>) {
    let session = seeded(ctx, "reações").await;
    let ids = row_ids(ctx, session).await;
    let mut went = Vec::new();
    for (row, name) in [
        (ids[0], "crab_heart"),
        (ids[1], "crab_party"),
        (ids[1], "crab_think"),
        (ids[1], "crab_party"),
    ] {
        went.push(
            source
                .toggle_reaction(row, name)
                .await
                .expect("a reaction on a stored row lands"),
        );
    }
    (session, went)
}

/// A reaction toggled on a paired crab's row lands on the host's ledger
/// exactly as one toggled here lands on this one (#3367), and the next
/// transcript read hands the chips back on both arms.
#[tokio::test]
async fn crab_source_reacts_the_same_local_and_remote() {
    let by_local = crab().await;
    let by_remote = crab().await;

    let (local_session, local_went) = reactions(&by_local.local, &by_local.ctx).await;
    let (remote_session, remote_went) = reactions(&by_remote.remote, &by_remote.ctx).await;

    assert_eq!(
        local_went,
        vec![true, true, true, false],
        "add, add, add, take back"
    );
    assert_eq!(remote_went, local_went, "each toggle went the same way");

    let local_ids = row_ids(&by_local.ctx, local_session).await;
    let remote_ids = row_ids(&by_remote.ctx, remote_session).await;
    let local = by_local
        .local
        .transcript(local_session, 40)
        .await
        .expect("local read");
    let remote = by_remote
        .remote
        .transcript(remote_session, 40)
        .await
        .expect("remote read");
    let local_chips = reactions_by_place(&local_ids, &local.reactions);
    assert_eq!(
        local_chips,
        vec![
            (0, vec![("crab_heart".to_string(), 1)]),
            (1, vec![("crab_think".to_string(), 1)]),
        ],
        "the question keeps its crab, the answer keeps the one not taken back"
    );
    assert_eq!(
        reactions_by_place(&remote_ids, &remote.reactions),
        local_chips,
        "the host's ledger holds the same chips"
    );
}

/// One ledger read through both doors hands back the same chips (#3367): the
/// remote arm reads them off `session/transcript`, the local arm off the
/// sidecar table, keyed by the same row ids.
#[tokio::test]
async fn crab_source_reads_the_same_reactions_local_and_remote() {
    let crab = crab().await;
    let (session, _) = reactions(&crab.local, &crab.ctx).await;

    let local = crab
        .local
        .transcript(session, 40)
        .await
        .expect("local read");
    let remote = crab
        .remote
        .transcript(session, 40)
        .await
        .expect("remote read");

    assert_eq!(local.reactions.len(), 2, "two rows carry chips");
    assert_eq!(remote.reactions, local.reactions);
}

/// A reaction is the reader's own mark on a row, the same class of write as
/// the message that row answers: a `read,send` pairing may toggle one, and a
/// read-only one is refused by the gate (#3367).
#[tokio::test]
async fn a_reaction_rides_the_send_scope() {
    let crab = crab().await;
    let session = seeded(&crab.ctx, "com pares").await;
    let row = row_ids(&crab.ctx, session).await[1];

    let sender = read_send_pairing(&crab, "sender");
    assert!(
        sender
            .toggle_reaction(row, "crab_heart")
            .await
            .expect("a send-scoped pairing may react"),
        "the reaction landed"
    );

    let store = PairingStore::new(crab._dir.path().join("pairing.json"));
    let code = store.mint_code(&["a2a:read".to_string()]).expect("mint");
    let (token, _) = store.verify_code(&code, "reader").expect("redeem");
    let reader = CrabSource::remote("reader".to_string(), crab.url.clone(), Some(token));
    let refused = reader
        .toggle_reaction(row, "crab_party")
        .await
        .expect_err("a read-only pairing may not react");
    assert_eq!(failure_of(&refused), Some(Failure::Unauthorized));
}

/// A row that does not exist is refused on both arms, and nothing is written:
/// a chip has to belong to a message someone can read.
#[tokio::test]
async fn crab_source_refuses_a_reaction_on_a_missing_row_on_both_arms() {
    let crab = crab().await;
    let missing = Uuid::new_v4();
    assert!(
        crab.local
            .toggle_reaction(missing, "crab_heart")
            .await
            .is_err()
    );
    assert!(
        crab.remote
            .toggle_reaction(missing, "crab_heart")
            .await
            .is_err()
    );
    let session = seeded(&crab.ctx, "em branco").await;
    let row = row_ids(&crab.ctx, session).await[0];
    assert!(
        crab.remote.toggle_reaction(row, "  ").await.is_err(),
        "a blank picture is no reaction"
    );
    let read = crab.local.transcript(session, 40).await.expect("read");
    assert!(read.reactions.is_empty(), "no refused toggle wrote a chip");
}

/// What a session holds after an edit: each row's role and text, in order.
async fn conversation(ctx: &ServiceContext, session: Uuid) -> Vec<(String, String)> {
    MessageService::new(ctx.clone())
        .list_messages_for_session(session)
        .await
        .expect("rows")
        .into_iter()
        .map(|m| (m.role, m.content))
        .collect()
}

/// The pencil's cut on a paired crab (#3367): the edited row stays and every
/// row after it goes, on the host's ledger exactly as on this one (#2826).
/// The rewrite itself then travels as the next message, like any send.
#[tokio::test]
async fn crab_source_truncates_after_the_same_row_local_and_remote() {
    let by_local = crab().await;
    let by_remote = crab().await;
    let local_session = seeded(&by_local.ctx, "editar").await;
    let remote_session = seeded(&by_remote.ctx, "editar").await;
    let local_row = row_ids(&by_local.ctx, local_session).await[0];
    let remote_row = row_ids(&by_remote.ctx, remote_session).await[0];

    let local_cut = by_local
        .local
        .truncate_after(local_session, local_row)
        .await
        .expect("local cut");
    let remote_cut = by_remote
        .remote
        .truncate_after(remote_session, remote_row)
        .await
        .expect("remote cut");

    assert_eq!(local_cut, 2, "the answer and the row after it go");
    assert_eq!(remote_cut, local_cut);
    let local = conversation(&by_local.ctx, local_session).await;
    assert_eq!(
        local,
        vec![("user".to_string(), "olá 🦀".to_string())],
        "the edited row stays"
    );
    assert_eq!(conversation(&by_remote.ctx, remote_session).await, local);
}

/// A cut names a row of the session it cuts: a row of another session, or no
/// row at all, is refused on both arms and nothing goes.
#[tokio::test]
async fn crab_source_refuses_a_cut_at_a_row_of_another_session() {
    let crab = crab().await;
    let session = seeded(&crab.ctx, "esta").await;
    let other = seeded(&crab.ctx, "outra").await;
    let foreign = row_ids(&crab.ctx, other).await[0];
    let before = conversation(&crab.ctx, session).await;
    for source in [&crab.local, &crab.remote] {
        assert!(
            source.truncate_after(session, foreign).await.is_err(),
            "a row of another session"
        );
        assert!(
            source
                .truncate_after(session, Uuid::new_v4())
                .await
                .is_err(),
            "no row at all"
        );
    }
    assert_eq!(conversation(&crab.ctx, session).await, before);
    assert_eq!(conversation(&crab.ctx, other).await.len(), 3);
}

/// The cut deletes the host's rows, the answers included: the class of write
/// `session/delete` sits in, so a `read,send` pairing is refused it by the
/// gate and the ledger keeps every row (#3367).
#[tokio::test]
async fn a_cut_needs_manage() {
    let crab = crab().await;
    let session = seeded(&crab.ctx, "intacta").await;
    let row = row_ids(&crab.ctx, session).await[0];
    let sender = read_send_pairing(&crab, "sender");

    let refused = sender
        .truncate_after(session, row)
        .await
        .expect_err("a send-scoped pairing may not cut the host's history");
    assert_eq!(failure_of(&refused), Some(Failure::Unauthorized));
    assert_eq!(conversation(&crab.ctx, session).await.len(), 3);
}

// ── screens (#3394) ────────────────────────────────────────────────────────

/// A cron job on the served ledger, so the schedule panel has a row whose
/// every field must survive the wire.
async fn seeded_cron(ctx: &ServiceContext) {
    let job = crate::db::models::CronJob::new(
        "relatório".to_string(),
        "0 9 * * *".to_string(),
        "UTC".to_string(),
        "resume o dia".to_string(),
        None,
        None,
        "off".to_string(),
        true,
        Some("telegram:1".to_string()),
        None,
    );
    crate::db::repository::CronJobRepository::new(ctx.pool())
        .insert(&job)
        .await
        .expect("cron job");
}

/// A pairing minted with `a2a:read` and `a2a:send` only: what a window gets
/// from a code that did not ask for `manage`.
fn read_send_pairing(crab: &Crab, name: &str) -> CrabSource {
    let store = PairingStore::new(crab._dir.path().join("pairing.json"));
    let scopes = vec!["a2a:read".to_string(), "a2a:send".to_string()];
    let code = store.mint_code(&scopes).expect("mint");
    let (token, _) = store.verify_code(&code, name).expect("redeem");
    CrabSource::remote(name.to_string(), crab.url.clone(), Some(token))
}

/// `/mission-control` on a paired crab paints the host's panels (#3394). The
/// host runs the window's own loader on its pool and answers the same struct,
/// so the two arms agree on every field: compared as JSON, the whole
/// snapshot, so a field one side drops fails here.
#[tokio::test]
async fn crab_source_reads_the_same_mission_control_local_and_remote() {
    use crate::brain::mission_control::TimeWindow;
    let crab = crab().await;
    seeded(&crab.ctx, "com uso").await;
    seeded_cron(&crab.ctx).await;

    let local = crab
        .local
        .mission_control(TimeWindow::All)
        .await
        .expect("local snapshot");
    let remote = crab
        .remote
        .mission_control(TimeWindow::All)
        .await
        .expect("remote snapshot");

    assert_eq!(local.schedule.len(), 1, "the seeded cron job is listed");
    assert_eq!(remote.window, TimeWindow::All);
    assert_eq!(
        serde_json::to_value(&remote).expect("encodes"),
        serde_json::to_value(&local).expect("encodes"),
        "the host's snapshot is the local one, field for field"
    );

    // The window travels: a narrower window is the one the host read.
    let week = crab
        .remote
        .mission_control(TimeWindow::Week)
        .await
        .expect("remote week");
    assert_eq!(week.window, TimeWindow::Week);
}

/// Mission Control carries the owner's crons, spend and RSI journal, so the
/// host serves it only to `a2a:manage`, the owner bar of the slash path. A
/// read-and-send pairing is refused by the scope gate, and the line the
/// screen prints names the scope and the way out instead of an empty panel.
#[tokio::test]
async fn crab_source_names_a_mission_control_read_without_manage_as_a_refusal() {
    use crate::brain::mission_control::TimeWindow;
    let crab = crab().await;
    let window = read_send_pairing(&crab, "sem-manage");

    let refused = window
        .mission_control(TimeWindow::All)
        .await
        .expect_err("a pairing without manage may not read the owner's panels");
    assert_eq!(failure_of(&refused), Some(Failure::Unauthorized));
    let line = crate::ui_core::crab_source::refusal_line("mission control", &refused);
    assert!(line.contains("a2a:manage"), "{line}");
    assert!(line.contains("mission control"), "{line}");
}

/// `/usage` on a paired crab paints the host's ledger (#3394): the host runs
/// the window's own `usage_view` on its pool and answers the same view, so the
/// two arms agree cell for cell, compared as JSON over the whole view.
#[tokio::test]
async fn crab_source_reads_the_same_usage_local_and_remote() {
    use crate::ui_core::usage::data::Period;
    let crab = crab().await;
    let id = seeded(&crab.ctx, "gastou").await;
    SessionService::new(crab.ctx.clone())
        .update_session_usage(id, 1_234, 0.5678, "zai", "glm-5.3-flash", None, None)
        .await
        .expect("record usage");

    for period in [Period::Today, Period::AllTime] {
        let local = crab.local.usage(period).await.expect("local usage");
        let remote = crab.remote.usage(period).await.expect("remote usage");
        assert_eq!(local.models.len(), 1, "the recorded model is listed");
        assert_eq!(remote.period_label, period.label());
        assert_eq!(
            serde_json::to_value(&remote).expect("encodes"),
            serde_json::to_value(&local).expect("encodes"),
            "the host's {period:?} ledger is the local one, cell for cell"
        );
    }
}

/// The usage ledger is the owner's spend: a read-and-send pairing is refused
/// by the host's scope gate, and the screen's line names the scope.
#[tokio::test]
async fn crab_source_names_a_usage_read_without_manage_as_a_refusal() {
    use crate::ui_core::usage::data::Period;
    let crab = crab().await;
    let window = read_send_pairing(&crab, "sem-manage-uso");

    let refused = window
        .usage(Period::AllTime)
        .await
        .expect_err("a pairing without manage may not read the owner's spend");
    assert_eq!(failure_of(&refused), Some(Failure::Unauthorized));
    let line = crate::ui_core::crab_source::refusal_line("usage", &refused);
    assert!(line.contains("a2a:manage"), "{line}");
}

/// `/skills` on a paired crab lists the host's skills (#3399): the host runs
/// the window's own loader (`brain::skills::load_all_skills`) and answers the
/// same rows, so the two arms agree on every field, compared as JSON over the
/// whole list. The body travels too: a pick runs the host's prompt.
#[tokio::test]
async fn crab_source_lists_the_same_skills_local_and_remote() {
    let crab = crab().await;
    let local = crab.local.skills().await.expect("local skills");
    let remote = crab.remote.skills().await.expect("remote skills");

    assert!(
        local
            .iter()
            .any(|s| s.source == crate::brain::skills::SkillSource::Builtin),
        "the shipped skills are listed"
    );
    assert_eq!(
        serde_json::to_value(&remote).expect("encodes"),
        serde_json::to_value(&local).expect("encodes"),
        "the host's skills are the local ones, row for row"
    );
}

/// The skills list is a look, like the transcripts a read pairing already
/// reads: a read-and-send pairing lists it and runs a pick through its send,
/// so the screen opens without the owner bar.
#[tokio::test]
async fn crab_source_lists_skills_on_a_pairing_without_manage() {
    let crab = crab().await;
    let window = read_send_pairing(&crab, "sem-manage-skills");
    let rows = window.skills().await.expect("a read pairing lists skills");
    assert!(!rows.is_empty(), "the host's skills reached the window");
}

/// `/projects` on a paired crab reads the host's ledger (#3400): the host runs
/// the organizer's own executor (`services::project_screen`) on its pool and
/// answers the same snapshot, so the two arms agree on every field, compared
/// as JSON: the list, a project's detail, and both session pickers.
#[tokio::test]
async fn crab_source_reads_the_same_projects_local_and_remote() {
    use crate::services::ProjectService;
    use crate::services::project_screen::ProjectAction;
    let crab = crab().await;
    let assigned = seeded(&crab.ctx, "no projeto").await;
    seeded(&crab.ctx, "solta").await;
    // A create ensures the projects directory: in a throwaway home, never the
    // live one (#1399).
    let home = tempfile::tempdir().expect("a temp home");
    let project = crate::config::profile::with_home_override_async(
        home.path().to_path_buf(),
        ProjectService::new(crab.ctx.clone()).create_project("paridade".to_string(), None),
    )
    .await
    .expect("project");
    ProjectService::new(crab.ctx.clone())
        .assign_session(assigned, project.id)
        .await
        .expect("assign");

    for detail in [None, Some(project.id)] {
        let local = crab
            .local
            .projects(ProjectAction::Refresh { detail })
            .await
            .expect("local projects");
        let remote = crab
            .remote
            .projects(ProjectAction::Refresh { detail })
            .await
            .expect("remote projects");
        assert_eq!(local.rows.len(), 1, "the seeded project is listed");
        assert_eq!(local.unassigned.len(), 1, "the loose session is listed");
        assert_eq!(
            serde_json::to_value(&remote).expect("encodes"),
            serde_json::to_value(&local).expect("encodes"),
            "the host's organizer ({detail:?}) is the local one, field for field"
        );
    }
}

/// What the organizer's writes may change, keyed by name so two ledgers
/// seeded alike compare without their ids: every project, and per session
/// its project's name and whether it is archived.
async fn project_ledger(
    ctx: &ServiceContext,
) -> (Vec<String>, Vec<(String, Option<String>, bool)>) {
    use crate::services::ProjectService;
    let service = ProjectService::new(ctx.clone());
    let projects = service.list_projects().await.expect("projects");
    let mut names: Vec<String> = projects.iter().map(|p| p.name.clone()).collect();
    names.sort();
    let all = SessionService::new(ctx.clone())
        .list_sessions(crate::db::repository::SessionListOptions {
            include_archived: true,
            ..Default::default()
        })
        .await
        .expect("list");
    let mut sessions: Vec<(String, Option<String>, bool)> = all
        .iter()
        .map(|s| {
            let project = s
                .project_id
                .and_then(|id| projects.iter().find(|p| p.id == id))
                .map(|p| p.name.clone());
            (
                s.title.clone().unwrap_or_default(),
                project,
                s.archived_at.is_some(),
            )
        })
        .collect();
    sessions.sort();
    (names, sessions)
}

/// Run the organizer's writes through one arm: create two projects, assign
/// one session, assign two in bulk, take one back out, archive one, and
/// delete the second project.
async fn project_writes(source: &CrabSource, ctx: &ServiceContext, tag: &str) {
    use crate::services::project_screen::ProjectAction;
    let a = seeded(ctx, "um").await;
    let b = seeded(ctx, "dois").await;
    let c = seeded(ctx, "três").await;

    let kept = format!("fica-{tag}");
    let created = source
        .projects(ProjectAction::Create { name: kept.clone() })
        .await
        .expect("create");
    let project = created
        .rows
        .iter()
        .find(|row| row.project.name == kept)
        .expect("the created project is listed")
        .project
        .id;
    let doomed_name = format!("vai-{tag}");
    let doomed = source
        .projects(ProjectAction::Create {
            name: doomed_name.clone(),
        })
        .await
        .expect("create the doomed one")
        .rows
        .iter()
        .find(|row| row.project.name == doomed_name)
        .expect("listed")
        .project
        .id;
    source
        .projects(ProjectAction::Assign {
            project_id: project,
            session_id: a,
        })
        .await
        .expect("assign");
    source
        .projects(ProjectAction::AssignMany {
            project_id: project,
            session_ids: vec![b, c],
        })
        .await
        .expect("assign many");
    source
        .projects(ProjectAction::Unassign {
            project_id: project,
            session_id: b,
        })
        .await
        .expect("unassign");
    source
        .projects(ProjectAction::ArchiveMany {
            project_id: project,
            session_ids: vec![c],
        })
        .await
        .expect("archive");
    source
        .projects(ProjectAction::Delete { id: doomed })
        .await
        .expect("delete");
}

/// The organizer's writes leave the same ledger on either arm (#3400): the
/// host runs the same executor over `projects/update` on its own pool.
#[tokio::test]
async fn crab_source_project_writes_leave_the_same_ledger_local_and_remote() {
    // Each arm creates projects, and a create ensures the projects
    // directory: the local arm runs under its own throwaway home, the served
    // host under another, never the live one (#1399).
    let local_home = tempfile::tempdir().expect("local home");
    let remote_home = tempfile::tempdir().expect("remote home");
    let by_local = crab().await;
    let by_remote = crab_in_home(Some(remote_home.path().to_path_buf())).await;
    // One name for both arms, so the ledgers compare.
    let tag = Uuid::new_v4().to_string();

    crate::config::profile::with_home_override_async(
        local_home.path().to_path_buf(),
        project_writes(&by_local.local, &by_local.ctx, &tag),
    )
    .await;
    project_writes(&by_remote.remote, &by_remote.ctx, &tag).await;

    let local = project_ledger(&by_local.ctx).await;
    assert_eq!(local.0, vec![format!("fica-{tag}")], "the delete landed");
    assert!(
        local
            .1
            .iter()
            .any(|(title, project, archived)| title == "três" && project.is_some() && *archived),
        "the archive landed: {:?}",
        local.1
    );
    assert_eq!(project_ledger(&by_remote.ctx).await, local);
}

/// The organizer carries each session's spend and working directory and
/// writes the owner's ledger, so the host serves it, read and write, only to
/// `a2a:manage`. A read-and-send pairing is refused, and the line the screen
/// prints names the scope.
#[tokio::test]
async fn crab_source_names_a_projects_read_without_manage_as_a_refusal() {
    use crate::services::project_screen::ProjectAction;
    // The create below must be refused before it runs; if it ever ran, it
    // would ensure the projects directory in this throwaway home (#1399).
    let home = tempfile::tempdir().expect("a temp home");
    let crab = crab_in_home(Some(home.path().to_path_buf())).await;
    let window = read_send_pairing(&crab, "sem-manage-projetos");

    let refused = window
        .projects(ProjectAction::Refresh { detail: None })
        .await
        .expect_err("a pairing without manage may not read the owner's projects");
    assert_eq!(failure_of(&refused), Some(Failure::Unauthorized));
    let line = crate::ui_core::crab_source::refusal_line("projects", &refused);
    assert!(line.contains("a2a:manage"), "{line}");

    let refused = window
        .projects(ProjectAction::Create {
            name: "não".to_string(),
        })
        .await
        .expect_err("a pairing without manage may not write the owner's projects");
    assert_eq!(failure_of(&refused), Some(Failure::Unauthorized));
}

/// A home holding the same two RSI proposals any other home seeded by this
/// gets: a command to apply and a tool to reject. `tools.toml` is seeded so
/// the tool path resolves inside the home, never to the live one.
fn seeded_proposals(home: &std::path::Path) -> (String, String) {
    std::fs::write(home.join("tools.toml"), "").expect("tools.toml");
    let store = crate::brain::rsi_proposals::ProposalsStore::with_dir(home.join("rsi"));
    let command = store
        .add_command_proposal(
            "rsi-cycle",
            "asked every morning",
            crate::brain::commands::UserCommand {
                name: "/resumo".to_string(),
                description: "resume o dia".to_string(),
                action: "prompt".to_string(),
                prompt: "resume o dia de ontem".to_string(),
            },
        )
        .expect("a command proposal");
    let tool = store
        .add_tool_proposal(
            "rsi-cycle",
            "repetitive work",
            crate::brain::tools::dynamic::DynamicToolDef {
                name: "ola_tool".to_string(),
                description: "say hello".to_string(),
                executor: crate::brain::tools::dynamic::ExecutorType::Shell,
                enabled: true,
                requires_approval: false,
                method: None,
                url: None,
                headers: std::collections::HashMap::new(),
                timeout_secs: 5,
                command: Some("echo ola".to_string()),
                params: Vec::new(),
            },
        )
        .expect("a tool proposal");
    (command, tool)
}

/// What the decisions left in a home: proposals still pending, and the
/// commands `commands.toml` now holds.
fn rsi_state(home: &std::path::Path) -> (usize, Vec<String>) {
    let pending =
        crate::brain::rsi_proposals::ProposalsStore::with_dir(home.join("rsi")).pending_count();
    let mut commands: Vec<String> = crate::brain::CommandLoader::from_brain_path(home)
        .load()
        .into_iter()
        .map(|c| c.name)
        .collect();
    commands.sort();
    (pending, commands)
}

/// Apply and reject from a paired crab's inbox decide the HOST's proposals
/// (#3401): the host runs the window's own `decide` on its own registry and
/// paths over `mission/decide`. Two homes seeded alike, one decided by each
/// arm, end alike, and the tool's message is the same line on both.
#[tokio::test]
async fn crab_source_decides_the_same_proposal_local_and_remote() {
    use crate::brain::mission_control::McInboxKind;
    use crate::brain::mission_control::decide::Decision;
    let local_home = tempfile::tempdir().expect("local home");
    let remote_home = tempfile::tempdir().expect("remote home");
    let (local_cmd, local_tool) = seeded_proposals(local_home.path());
    let (remote_cmd, remote_tool) = seeded_proposals(remote_home.path());
    let crab = crab_in_home(Some(remote_home.path().to_path_buf())).await;
    let registry = std::sync::Arc::new(crate::brain::tools::ToolRegistry::new());

    let local =
        crate::config::profile::with_home_override_async(local_home.path().to_path_buf(), async {
            let applied = crab
                .local
                .decide_proposal(
                    Some(registry.clone()),
                    &local_cmd,
                    McInboxKind::ProposedCommand,
                    Decision::Apply,
                )
                .await
                .expect("local apply");
            let rejected = crab
                .local
                .decide_proposal(
                    Some(registry.clone()),
                    &local_tool,
                    McInboxKind::ProposedTool,
                    Decision::Reject,
                )
                .await
                .expect("local reject");
            (applied, rejected)
        })
        .await;
    let applied = crab
        .remote
        .decide_proposal(
            None,
            &remote_cmd,
            McInboxKind::ProposedCommand,
            Decision::Apply,
        )
        .await
        .expect("remote apply");
    let rejected = crab
        .remote
        .decide_proposal(
            None,
            &remote_tool,
            McInboxKind::ProposedTool,
            Decision::Reject,
        )
        .await
        .expect("remote reject");

    assert_eq!(
        applied.replace(&remote_cmd, "<id>"),
        local.0.replace(&local_cmd, "<id>"),
        "the tool's own line, whichever arm asked"
    );
    assert_eq!(
        rejected.replace(&remote_tool, "<id>"),
        local.1.replace(&local_tool, "<id>")
    );
    let decided = rsi_state(local_home.path());
    assert_eq!(decided.0, 0, "both proposals left the inbox");
    assert_eq!(decided.1, vec!["/resumo".to_string()], "the command landed");
    assert_eq!(
        rsi_state(remote_home.path()),
        decided,
        "the host's home ends as the local one"
    );
}

/// A decision installs code on the host, so `mission/decide` is the owner
/// bar's: a read-and-send pairing is refused, and the line names the scope.
#[tokio::test]
async fn crab_source_names_a_decision_without_manage_as_a_refusal() {
    use crate::brain::mission_control::McInboxKind;
    use crate::brain::mission_control::decide::Decision;
    let crab = crab().await;
    let window = read_send_pairing(&crab, "sem-manage-rsi");

    let refused = window
        .decide_proposal(
            None,
            "prop_cmd_nenhuma",
            McInboxKind::ProposedCommand,
            Decision::Reject,
        )
        .await
        .expect_err("a pairing without manage may not decide the owner's proposals");
    assert_eq!(failure_of(&refused), Some(Failure::Unauthorized));
    let line = crate::ui_core::crab_source::refusal_line("proposal decisions", &refused);
    assert!(line.contains("a2a:manage"), "{line}");
}

/// The local arm owns no agent: without the window's registry it says so
/// instead of installing a tool no running agent would see.
#[tokio::test]
async fn a_local_decision_without_the_agents_registry_is_refused() {
    use crate::brain::mission_control::McInboxKind;
    use crate::brain::mission_control::decide::Decision;
    let crab = crab().await;
    let refused = crab
        .local
        .decide_proposal(
            None,
            "prop_cmd_nenhuma",
            McInboxKind::ProposedCommand,
            Decision::Apply,
        )
        .await
        .expect_err("no registry, no decision");
    assert!(format!("{refused:#}").contains("agent"), "{refused:#}");
}

/// Two files tracked on one session and one on another, straight on the
/// served ledger: the rows the write and edit tools leave. The tracked rows
/// carry a `content` the Files card never shows, so a leak of that column
/// shows up as the word below on the wire.
async fn seeded_files(ctx: &ServiceContext) -> Uuid {
    use crate::services::FileService;
    let files = FileService::new(ctx.clone());
    let tracked = seeded(ctx, "com ficheiros").await;
    let other = seeded(ctx, "outra").await;
    for path in ["/projeto/src/main.rs", "/projeto/LEIAME.md"] {
        files
            .track_file(
                tracked,
                std::path::PathBuf::from(path),
                Some("conteúdo-secreto".to_string()),
            )
            .await
            .expect("track");
    }
    files
        .track_file(other, std::path::PathBuf::from("/outro/alheio.txt"), None)
        .await
        .expect("track the other session's file");
    tracked
}

/// The rail's Files card on a paired crab lists the host's tracked files
/// (#3367): the host runs the window's own reader
/// (`services::session_files`) on its pool, so the two arms agree row for
/// row. Only the session asked for is listed, and a session with nothing
/// tracked is an empty list on both arms, not an error.
#[tokio::test]
async fn crab_source_lists_the_same_session_files_local_and_remote() {
    let crab = crab().await;
    let tracked = seeded_files(&crab.ctx).await;

    let local = crab
        .local
        .session_files(tracked)
        .await
        .expect("local files");
    let remote = crab
        .remote
        .session_files(tracked)
        .await
        .expect("remote files");
    assert_eq!(local.len(), 2, "the session's own files, and only those");
    assert!(
        local.iter().all(|f| f.path.starts_with("/projeto")),
        "another session's file is not this session's: {local:?}"
    );
    assert_eq!(
        serde_json::to_value(&remote).expect("encodes"),
        serde_json::to_value(&local).expect("encodes"),
        "the host's files are the local ones, row for row"
    );

    let empty = seeded(&crab.ctx, "sem ficheiros").await;
    assert!(
        crab.local
            .session_files(empty)
            .await
            .expect("local")
            .is_empty()
    );
    assert!(
        crab.remote
            .session_files(empty)
            .await
            .expect("remote")
            .is_empty()
    );
}

/// What travels is a path and a size: the tracked row's `content` column
/// stays on the host, and the host reads no file off its disk for the
/// answer. A session that is not a UUID is refused as bad params, so the
/// listing is always one session's rows and nothing else.
#[tokio::test]
async fn session_files_carry_paths_and_sizes_and_nothing_else() {
    use crate::remote::instance_client::{Target, call};
    let crab = crab().await;
    let tracked = seeded_files(&crab.ctx).await;
    let target = Target::new(&crab.url, Some(KEY));

    let answer = call(
        &target,
        "session/files",
        serde_json::json!({ "session": tracked.to_string() }),
    )
    .await
    .expect("session/files answers");
    let rows = answer
        .get("files")
        .and_then(|f| f.as_array())
        .expect("a files array");
    assert_eq!(rows.len(), 2);
    for row in rows {
        let mut keys: Vec<&str> = row
            .as_object()
            .expect("a row is an object")
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort();
        assert_eq!(keys, vec!["path", "size"], "{row}");
    }
    assert!(
        !answer.to_string().contains("conteúdo-secreto"),
        "a tracked file's content never leaves the host: {answer}"
    );

    let refused = call(
        &target,
        "session/files",
        serde_json::json!({ "session": "../../etc" }),
    )
    .await
    .expect_err("a session that is not a UUID is refused");
    assert!(format!("{refused:#}").contains("UUID"), "{refused:#}");
}

/// The Files card is a look at what one session touched, less than the
/// transcript a read pairing already reads (the tool calls there carry the
/// same paths and their contents): a read-and-send pairing lists it.
#[tokio::test]
async fn crab_source_lists_session_files_on_a_pairing_without_manage() {
    let crab = crab().await;
    let tracked = seeded_files(&crab.ctx).await;
    let window = read_send_pairing(&crab, "sem-manage-ficheiros");
    let rows = window
        .session_files(tracked)
        .await
        .expect("a read pairing lists the session's files");
    assert_eq!(rows.len(), 2, "the host's files reached the window");
}

// ── the remote-only side: turns and live events ────────────────────────────

/// A stop for a task the gateway never ran reaches `tasks/cancel` and is
/// refused there, not for want of the method.
#[tokio::test]
async fn crab_source_stop_reaches_tasks_cancel() {
    let crab = crab().await;
    let remote = crab.remote.require_remote().expect("remote arm");
    let err = remote
        .stop_turn("no-such-task")
        .await
        .expect_err("an unknown task cannot be stopped");
    assert_ne!(failure_of(&err), Some(Failure::MethodNotFound));
    assert!(
        crab.local.require_remote().is_err(),
        "the local arm has no turns"
    );
}

#[tokio::test]
async fn crab_source_watch_delivers_a_session_event() {
    let crab = crab().await;
    let session = Uuid::new_v4();
    let watch = crab
        .remote
        .require_remote()
        .expect("remote arm")
        .watch(session);
    assert_eq!(watch.session_id(), session);

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !gui_stream::hub().is_watched(session) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the watch never subscribed"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let event = Event::Turn {
        session_id: session,
        progress: ProgressEvent::StreamingChunk {
            text: "olá".into()
        },
    };
    assert_eq!(gui_stream::publish(&event), 1);

    let mut got = Vec::new();
    while got.is_empty() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the event never arrived"
        );
        let (events, open) = watch.drain();
        assert!(open, "the stream stays open while the watch lives");
        got.extend(events);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(got, vec![event]);
}

/// The host's follow-up options reach a paired window on the event stream
/// (#3367), every label and style intact, so the window draws the same
/// buttons the host's own chat draws under the answer.
#[tokio::test]
async fn crab_source_watch_delivers_the_hosts_follow_up_options() {
    use crate::brain::tools::suggest_options::{SuggestionItem, SuggestionStyle};
    let crab = crab().await;
    let session = Uuid::new_v4();
    let watch = crab
        .remote
        .require_remote()
        .expect("remote arm")
        .watch(session);

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !gui_stream::hub().is_watched(session) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the watch never subscribed"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let event = Event::Turn {
        session_id: session,
        progress: ProgressEvent::SuggestedOptions(vec![
            SuggestionItem::new("Sim, avança 🦀", SuggestionStyle::Primary),
            SuggestionItem::new("Não", SuggestionStyle::Danger),
            SuggestionItem::default_styled("Explica melhor"),
        ]),
    };
    assert_eq!(gui_stream::publish(&event), 1);

    let mut got = Vec::new();
    while got.is_empty() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the offer never arrived"
        );
        let (events, open) = watch.drain();
        assert!(open, "the stream stays open while the watch lives");
        got.extend(events);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(got, vec![event], "the offer arrives as the host made it");
}

/// Dropping the watch closes the socket, and the host's subscription goes
/// with it. Only the WebSocket path notices a quiet close; SSE learns it on
/// its next write.
#[cfg(feature = "slack")]
#[tokio::test]
async fn crab_source_watch_closes_when_dropped() {
    let crab = crab().await;
    let session = Uuid::new_v4();
    let watch = crab
        .remote
        .require_remote()
        .expect("remote arm")
        .watch(session);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !gui_stream::hub().is_watched(session) {
        assert!(tokio::time::Instant::now() < deadline, "never subscribed");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    drop(watch);
    while gui_stream::hub().is_watched(session) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the host still holds the subscription"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

// ── the conversions, without a socket ──────────────────────────────────────

#[test]
fn a_remote_session_row_keeps_what_the_rail_reads() {
    let id = Uuid::new_v4();
    let project = Uuid::new_v4();
    let row = session_from_remote(&RemoteSession {
        id: id.to_string(),
        title: "plano".to_string(),
        updated_at: 1_795_183_391,
        created_at: 1_795_176_000,
        model: Some("m".to_string()),
        parent_id: None,
        pinned: true,
        project_id: Some(project.to_string()),
    })
    .expect("a UUID id converts");
    assert_eq!(row.id, id);
    assert_eq!(row.title.as_deref(), Some("plano"));
    assert_eq!(row.model.as_deref(), Some("m"));
    assert_eq!(row.updated_at.timestamp(), 1_795_183_391);
    assert_eq!(row.created_at.timestamp(), 1_795_176_000);
    assert_eq!(
        row.project_id,
        Some(project),
        "the host's project rides the row (#3409)"
    );

    let untitled = session_from_remote(&RemoteSession {
        id: id.to_string(),
        title: String::new(),
        updated_at: 0,
        created_at: 0,
        model: None,
        parent_id: None,
        pinned: false,
        project_id: None,
    })
    .expect("converts");
    assert_eq!(untitled.title, None, "an empty title is no title");

    assert!(
        session_from_remote(&RemoteSession {
            id: "not-a-uuid".to_string(),
            title: "x".to_string(),
            updated_at: 0,
            created_at: 0,
            model: None,
            parent_id: None,
            pinned: false,
            project_id: None,
        })
        .is_none(),
        "a row the rail cannot key is dropped"
    );
}

#[test]
fn remote_rows_without_a_uuid_still_get_distinct_ids() {
    let session = Uuid::new_v4();
    let row = |content: &str| RemoteMessage {
        id: "not-a-uuid".to_string(),
        role: "user".to_string(),
        content: content.to_string(),
        ..Default::default()
    };
    let a = message_from_remote(session, 0, &row("um"));
    let b = message_from_remote(session, 1, &row("dois"));
    assert_ne!(a.id, b.id);
    assert_eq!(a.session_id, session);
}

#[test]
fn a_remote_crab_does_not_print_its_token() {
    let crab = CrabSource::remote(
        "h".to_string(),
        "http://h:1".to_string(),
        Some("ocpair_secret".to_string()),
    );
    let printed = format!("{crab:?}");
    assert!(!printed.contains("ocpair_secret"), "{printed}");
    assert_eq!(crab.host_id(), Some("h"));
    assert_eq!(CrabSource::local("/tmp/x.db".into()).host_id(), None);
}

#[test]
fn the_event_routes_and_their_sse_lines() {
    let session = Uuid::from_u128(7);
    assert_eq!(websocket_base("https://a.example"), "wss://a.example");
    assert_eq!(websocket_base("http://10.0.0.2:8080"), "ws://10.0.0.2:8080");
    assert_eq!(
        events_url("http://h:1/", "/gui/events", session),
        format!("http://h:1/gui/events?session={session}")
    );
    let event = Event::TurnDone {
        session_id: session,
    };
    let line = format!(
        "data: {}\r\n",
        serde_json::to_string(&event).expect("encodes")
    );
    assert_eq!(parse_sse_line(&line), Some(event));
    assert_eq!(parse_sse_line(": keep-alive\n"), None);
    assert_eq!(parse_sse_line("\n"), None);
}
