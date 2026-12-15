//! A session's live events on `GET /gui/events` (SSE) and
//! `GET /gui/events/ws` (WebSocket), #3246.
//!
//! The hub hands an event to its own session's subscribers only, and a
//! session's channel lives exactly as long as somebody watches it. Both
//! routes sit behind the bearer and need `a2a:read`; the socket also refuses
//! a browser page. Over a real TCP socket each event arrives while the
//! connection is still open, which is what a quick tunnel needs from it.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use axum::Extension;
use axum::body::Body;
use axum::extract::ws::WebSocketUpgrade;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, Request, StatusCode, header};
use futures::StreamExt;
use tower::ServiceExt;
use uuid::Uuid;

use crate::a2a::handler;
use crate::a2a::handler::gui_stream::{
    CAPACITY, EventsQuery, Hub, Subscription, handle_events, handle_events_ws, hub, publish,
    stream_events,
};
use crate::a2a::server::{A2aState, GrantedScopes, build_router};
use crate::a2a::types::{JsonRpcResponse, error_codes};
use crate::brain::agent::ProgressEvent;
use crate::remote::events::Event;
use crate::remote::scopes::{SCOPE_READ, SCOPE_SEND};

fn turn(session_id: Uuid, text: &str) -> Event {
    Event::Turn {
        session_id,
        progress: ProgressEvent::StreamingChunk { text: text.into() },
    }
}

/// The events already waiting for `sub`, without waiting for more.
async fn drain(sub: &mut Subscription) -> Vec<Event> {
    let mut out = Vec::new();
    while let Ok(Some(event)) = tokio::time::timeout(Duration::from_millis(50), sub.next()).await {
        out.push(event);
    }
    out
}

#[tokio::test]
async fn a_session_event_reaches_only_that_sessions_subscribers() {
    let hub = Arc::new(Hub::default());
    let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
    let mut on_a = hub.subscribe(a);
    let mut on_b = hub.subscribe(b);
    let event = turn(a, "for a");
    assert_eq!(hub.publish(&event), 1);
    assert_eq!(drain(&mut on_a).await, vec![event]);
    assert_eq!(
        drain(&mut on_b).await,
        Vec::<Event>::new(),
        "b saw a's turn"
    );
}

#[tokio::test]
async fn every_subscriber_of_a_session_gets_the_same_event() {
    let hub = Arc::new(Hub::default());
    let session = Uuid::new_v4();
    let mut first = hub.subscribe(session);
    let mut second = hub.subscribe(session);
    let event = Event::TurnFailed {
        session_id: session,
        message: "provider: timeout".into(),
    };
    assert_eq!(hub.publish(&event), 2);
    assert_eq!(drain(&mut first).await, vec![event.clone()]);
    assert_eq!(drain(&mut second).await, vec![event]);
}

#[test]
fn an_unwatched_session_reaches_nobody() {
    let hub = Arc::new(Hub::default());
    let session = Uuid::new_v4();
    assert_eq!(hub.publish(&turn(session, "nobody")), 0);
    assert!(!hub.is_watched(session), "publishing opened a channel");
}

#[tokio::test]
async fn the_last_subscriber_to_leave_closes_the_session() {
    let hub = Arc::new(Hub::default());
    let session = Uuid::new_v4();
    let first = hub.subscribe(session);
    let second = hub.subscribe(session);
    drop(first);
    assert!(hub.is_watched(session), "one subscriber is still there");
    assert_eq!(hub.publish(&turn(session, "still")), 1);
    drop(second);
    assert!(
        !hub.is_watched(session),
        "the channel outlived its subscribers"
    );
    let mut again = hub.subscribe(session);
    let event = turn(session, "reopened");
    assert_eq!(hub.publish(&event), 1);
    assert_eq!(drain(&mut again).await, vec![event]);
}

#[tokio::test]
async fn a_subscriber_that_fell_behind_is_told_to_reload() {
    let hub = Arc::new(Hub::default());
    let session = Uuid::new_v4();
    let mut sub = hub.subscribe(session);
    for i in 0..=CAPACITY {
        hub.publish(&turn(session, &i.to_string()));
    }
    assert_eq!(
        sub.next().await,
        Some(Event::TranscriptChanged {
            session_id: session
        })
    );
    assert_eq!(sub.next().await, Some(turn(session, "1")));
}

async fn router_state(dir: &Path, api_key: Option<&str>) -> A2aState {
    use crate::a2a::test_helpers::helpers;
    A2aState {
        task_store: handler::new_task_store(),
        cancel_store: handler::new_cancel_store(),
        host: "127.0.0.1".to_string(),
        port: 18790,
        agent_service: helpers::placeholder_agent_service().await,
        service_context: helpers::placeholder_service_context().await,
        api_key: api_key.map(str::to_string),
        pairing: crate::remote::pairing::PairingStore::new(dir.join("pairing")),
        pair_hits: crate::a2a::pairing_http::new_pair_hits(),
        remote_state_dir: dir.join("remote"),
    }
}

fn events_request(session: &str) -> Request<Body> {
    Request::builder()
        .method("GET")
        .uri(format!("/gui/events?session={session}"))
        .body(Body::empty())
        .expect("request")
}

/// Read `n` events off an SSE body, skipping keep-alive comments.
async fn read_events(body: Body, n: usize) -> Vec<Event> {
    let mut frames = body.into_data_stream();
    let mut text = String::new();
    let mut events = Vec::new();
    while events.len() < n {
        let chunk = tokio::time::timeout(Duration::from_secs(5), frames.next())
            .await
            .expect("an event within 5s")
            .expect("the stream stays open")
            .expect("a body chunk");
        text.push_str(std::str::from_utf8(&chunk).expect("SSE is UTF-8"));
        while let Some((block, rest)) = text.split_once("\n\n") {
            for line in block.lines() {
                if let Some(data) = line.strip_prefix("data:") {
                    let event = serde_json::from_str(data.trim_start()).expect("an Event");
                    events.push(event);
                }
            }
            text = rest.to_string();
        }
    }
    events
}

/// Through the real router: a turn's events come off the SSE stream as the
/// same values, in the same order, as they were published.
#[tokio::test]
async fn a_turn_crosses_the_stream_unchanged_and_in_order() {
    let dir = tempfile::tempdir().expect("tempdir");
    let app = build_router(router_state(dir.path(), None).await, &[]);
    let session = Uuid::new_v4();
    let resp = app
        .oneshot(events_request(&session.to_string()))
        .await
        .expect("response");
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(hub().is_watched(session), "the GET subscribed");

    let other = Uuid::new_v4();
    let turn_events = vec![
        Event::Turn {
            session_id: session,
            progress: ProgressEvent::Thinking,
        },
        turn(session, "hel"),
        turn(session, "lo"),
        Event::TurnFailed {
            session_id: session,
            message: "provider: no provider configured".into(),
        },
    ];
    for event in &turn_events {
        publish(&turn(other, "not yours"));
        assert_eq!(publish(event), 1);
    }
    assert_eq!(
        read_events(resp.into_body(), turn_events.len()).await,
        turn_events
    );
    assert!(
        !hub().is_watched(session),
        "dropping the stream closed the session"
    );
}

/// The refusal a caller without `a2a:read` gets: a 403 carrying the same
/// JSON-RPC scope error as `/a2a/v1`.
async fn assert_scope_refusal(resp: axum::response::Response) {
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .expect("body");
    let body: JsonRpcResponse = serde_json::from_slice(&bytes).expect("JSON-RPC");
    let error = body.error.expect("an error");
    assert_eq!(error.code, error_codes::INSUFFICIENT_SCOPE);
    assert!(error.message.contains(SCOPE_READ), "{}", error.message);
}

#[tokio::test]
async fn a_caller_without_read_is_refused_and_subscribes_nothing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let state = router_state(dir.path(), None).await;
    let session = Uuid::new_v4();
    let resp = handle_events(
        State(state),
        Extension(GrantedScopes {
            scopes: vec![SCOPE_SEND.to_string()],
            selection: crate::remote::pairing::Selection::All,
        }),
        HeaderMap::new(),
        Query(EventsQuery { session }),
    )
    .await;
    assert!(!hub().is_watched(session));
    assert_scope_refusal(resp).await;
}

/// A stream whose credential stops holding ends, and its subscription goes
/// with it.
#[tokio::test]
async fn the_stream_ends_once_its_credential_no_longer_holds() {
    let session = Uuid::new_v4();
    let allowed = Arc::new(AtomicBool::new(true));
    let flag = Arc::clone(&allowed);
    let resp = stream_events(
        hub().subscribe(session),
        Duration::from_millis(10),
        move || flag.load(Ordering::SeqCst),
    );
    let mut frames = resp.into_body().into_data_stream();
    let event = turn(session, "while allowed");
    assert_eq!(publish(&event), 1);
    let chunk = tokio::time::timeout(Duration::from_secs(5), frames.next())
        .await
        .expect("the event within 5s")
        .expect("the stream is open")
        .expect("a body chunk");
    assert!(
        std::str::from_utf8(&chunk)
            .expect("UTF-8")
            .contains("while allowed")
    );
    allowed.store(false, Ordering::SeqCst);
    let end = tokio::time::timeout(Duration::from_secs(5), frames.next())
        .await
        .expect("the stream ends within 5s");
    assert!(end.is_none(), "the stream outlived its credential");
    drop(frames);
    assert!(!hub().is_watched(session));
}

#[tokio::test]
async fn the_stream_is_behind_the_bearer() {
    let dir = tempfile::tempdir().expect("tempdir");
    let app = build_router(router_state(dir.path(), Some("secret")).await, &[]);
    let session = Uuid::new_v4();
    let resp = app
        .oneshot(events_request(&session.to_string()))
        .await
        .expect("response");
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    assert!(!hub().is_watched(session));
}

/// The payload of the next server frame off `stream`: server frames are
/// unmasked, so the header is the opcode byte and a length.
async fn read_frame(stream: &mut tokio::net::TcpStream) -> (u8, Vec<u8>) {
    use tokio::io::AsyncReadExt;
    let mut head = [0u8; 2];
    stream.read_exact(&mut head).await.expect("a frame header");
    let len = match head[1] & 0x7f {
        126 => {
            let mut ext = [0u8; 2];
            stream.read_exact(&mut ext).await.expect("a length");
            usize::from(u16::from_be_bytes(ext))
        }
        127 => panic!("no event is that large"),
        n => usize::from(n),
    };
    let mut payload = vec![0u8; len];
    stream.read_exact(&mut payload).await.expect("a payload");
    (head[0] & 0x0f, payload)
}

/// Through the real router on a real socket: the handshake upgrades, and
/// each published event arrives as its own text message while the
/// connection stays open. Nothing waits for the response to end, which is
/// what a quick tunnel needs from this route.
#[tokio::test]
async fn a_turn_crosses_the_socket_unchanged_and_in_order() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let dir = tempfile::tempdir().expect("tempdir");
    let app = build_router(router_state(dir.path(), None).await, &[]);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move { axum::serve(listener, app).await });

    let session = Uuid::new_v4();
    let mut stream = tokio::net::TcpStream::connect(addr).await.expect("connect");
    let handshake = format!(
        "GET /gui/events/ws?session={session} HTTP/1.1\r\nHost: {addr}\r\n\
         Upgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
         Sec-WebSocket-Version: 13\r\n\r\n"
    );
    stream
        .write_all(handshake.as_bytes())
        .await
        .expect("handshake");
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        let mut byte = [0u8; 1];
        stream.read_exact(&mut byte).await.expect("the reply head");
        head.push(byte[0]);
    }
    let head = String::from_utf8_lossy(&head);
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    assert!(hub().is_watched(session), "the handshake subscribed");

    let turn_events = vec![
        Event::Turn {
            session_id: session,
            progress: ProgressEvent::Thinking,
        },
        turn(session, "hel"),
        turn(session, "lo"),
    ];
    for event in &turn_events {
        publish(&turn(Uuid::new_v4(), "not yours"));
        assert_eq!(publish(event), 1);
        let (opcode, payload) =
            tokio::time::timeout(Duration::from_secs(5), read_frame(&mut stream))
                .await
                .expect("the event within 5s, before anything ends");
        assert_eq!(opcode, 0x1, "an event is a text message");
        let got: Event = serde_json::from_slice(&payload).expect("an Event");
        assert_eq!(&got, event);
    }
}

/// The upgrade extractor's result for a plain request, as the router would
/// hand it to the handler.
async fn upgrade_of_plain_request()
-> Result<WebSocketUpgrade, axum::extract::ws::rejection::WebSocketUpgradeRejection> {
    let (mut parts, ()) = Request::builder()
        .uri("/gui/events/ws")
        .body(())
        .expect("request")
        .into_parts();
    <WebSocketUpgrade as axum::extract::FromRequestParts<()>>::from_request_parts(&mut parts, &())
        .await
}

/// A handshake from a browser page (it carries `Origin`) is refused even on
/// a gateway with no key, where the bearer gate lets it in.
#[tokio::test]
async fn a_socket_from_a_browser_page_is_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    let state = router_state(dir.path(), None).await;
    let session = Uuid::new_v4();
    let mut headers = HeaderMap::new();
    headers.insert(
        header::ORIGIN,
        HeaderValue::from_static("https://evil.example"),
    );
    let resp = handle_events_ws(
        State(state),
        Extension(GrantedScopes {
            scopes: vec![SCOPE_READ.to_string()],
            selection: crate::remote::pairing::Selection::All,
        }),
        headers,
        Query(EventsQuery { session }),
        upgrade_of_plain_request().await,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    assert!(!hub().is_watched(session));
}

#[tokio::test]
async fn the_socket_is_behind_the_bearer() {
    let dir = tempfile::tempdir().expect("tempdir");
    let app = build_router(router_state(dir.path(), Some("secret")).await, &[]);
    let session = Uuid::new_v4();
    let resp = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/gui/events/ws?session={session}"))
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("response");
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    assert!(!hub().is_watched(session));
}

/// The socket route refuses a caller without `a2a:read` before any upgrade,
/// with the same 403 as the SSE route, even when the request is no
/// handshake at all.
#[tokio::test]
async fn a_socket_caller_without_read_is_refused_and_subscribes_nothing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let state = router_state(dir.path(), None).await;
    let session = Uuid::new_v4();
    let resp = handle_events_ws(
        State(state),
        Extension(GrantedScopes {
            scopes: vec![SCOPE_SEND.to_string()],
            selection: crate::remote::pairing::Selection::All,
        }),
        HeaderMap::new(),
        Query(EventsQuery { session }),
        upgrade_of_plain_request().await,
    )
    .await;
    assert!(!hub().is_watched(session));
    assert_scope_refusal(resp).await;
}

#[tokio::test]
async fn a_session_that_is_no_uuid_is_a_bad_request() {
    let dir = tempfile::tempdir().expect("tempdir");
    let app = build_router(router_state(dir.path(), None).await, &[]);
    let resp = app
        .oneshot(events_request("not-a-session"))
        .await
        .expect("response");
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}
