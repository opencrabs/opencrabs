//! `GET /gui/events?session=<id>`: one session's live events, as SSE, and
//! `GET /gui/events/ws?session=<id>`: the same events over a WebSocket.
//!
//! A surface that has a session open subscribes to it and sees every turn
//! in that session, whoever started it. That is the fan-out: one
//! [`broadcast`] channel per session, kept in a [`Hub`], and every
//! subscriber of the session holds a receiver on it. A producer hands an
//! [`Event`] to [`publish`]; it reaches that session's subscribers only, so
//! a subscriber of A never sees B's turn.
//!
//! A question a turn waits on ([`Event::ApprovalRequested`]) is published
//! with [`Hub::publish_waiting`] and held until [`Hub::settled`] drops it. A
//! surface that subscribes while it is held gets it first, stamped with the
//! wait that is left, so a surface that left the session and came back sees
//! the question again instead of a turn hanging until the crab gives up. A
//! subscriber that was already there when it was published gets it once, on
//! its receiver, never again from the hold.
//!
//! A subscription cleans up after itself: when the stream drops (the client
//! went away), the last receiver of a session removes the session's channel.
//! There is no reaper.
//!
//! The WebSocket exists because a Cloudflare quick tunnel
//! (`*.trycloudflare.com`, what `opencrabs connect` opens) holds an SSE body
//! back until the response ends, so a turn's progress reached a surface
//! behind it only once the turn was over; a WebSocket crosses the same
//! tunnel frame by frame. SSE stays for clients that speak only that. Both
//! routes share the scope gate, the recheck and the hub, so neither can see
//! what the other cannot.
//!
//! A surface in this same process (the desktop window, the TUI) does not go
//! through the routes: it reads [`Hub::echo`], a copy of every event of every
//! session plus the [`Echo::Started`] a remote turn opens with (#3456). The
//! echo opens no session channel, so a local surface never counts as a
//! watcher: [`Hub::publish`] reports the same reach, and a remote turn's
//! question is still refused at once when no remote surface could answer it.
//!
//! The routes are GETs rather than JSON-RPC methods because SSE is a GET in
//! every client that speaks it, and because the scope gate then lives here,
//! next to the stream. They sit behind `require_bearer` like every other
//! protected route and need `a2a:read`: watching a session changes nothing.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use axum::Extension;
use axum::extract::ws::{
    Message, WebSocket, WebSocketUpgrade, rejection::WebSocketUpgradeRejection,
};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json, Response, Sse, sse};
use futures::stream;
use serde::Deserialize;
use tokio::sync::broadcast;
use uuid::Uuid;

use crate::a2a::server::{A2aState, GrantedScopes, bearer_from_headers, credential_scopes};
use crate::a2a::types::{JsonRpcResponse, error_codes};
use crate::remote::events::Event;
use crate::remote::scopes::{SCOPE_READ, allows};

/// How many events a slow subscriber may fall behind before it skips ahead.
/// A turn streams a chunk per token, so this is sized for a burst of those.
pub const CAPACITY: usize = 1024;

/// What a surface in this process sees of the turns the hub carries (#3456).
#[derive(Debug, Clone, PartialEq)]
pub enum Echo {
    /// A remote caller started a turn on `session_id`. `text` is what the
    /// user row will hold and `origin` the channel it came in on, so a window
    /// can draw the question before the agent has written it.
    Started {
        session_id: Uuid,
        text: String,
        origin: String,
    },
    /// An event the hub published, exactly as its watchers got it.
    Event(Event),
}

impl Echo {
    /// The session this echo belongs to.
    pub fn session_id(&self) -> Uuid {
        match self {
            Echo::Started { session_id, .. } => *session_id,
            Echo::Event(event) => event.session_id(),
        }
    }
}

/// The session channels: one sender per session somebody is watching.
pub struct Hub {
    channels: Mutex<HashMap<Uuid, broadcast::Sender<Event>>>,
    /// Questions a turn still waits on, by request id: the event and when
    /// the wait runs out. Touched only while `channels` is held, so a
    /// question is either in a new subscriber's backlog or on its receiver,
    /// never both and never neither.
    waiting: Mutex<HashMap<Uuid, (Event, Instant)>>,
    /// Every event of every session, for surfaces in this process. See
    /// [`Hub::echo`].
    echo: broadcast::Sender<Echo>,
}

impl Default for Hub {
    fn default() -> Self {
        Self {
            channels: Mutex::default(),
            waiting: Mutex::default(),
            echo: broadcast::channel(CAPACITY).0,
        }
    }
}

impl Hub {
    /// Every event this hub publishes, for any session, plus the
    /// [`Echo::Started`] of each remote turn (#3456). Meant for a surface in
    /// this process that shows sessions itself. Opens no session channel, so
    /// it is never counted by [`publish`](Self::publish) or
    /// [`is_watched`](Self::is_watched).
    pub fn echo(&self) -> broadcast::Receiver<Echo> {
        self.echo.subscribe()
    }

    /// Copy `event` to the echo. Skips the clone when no local surface
    /// listens, which is every daemon.
    fn echo_event(&self, event: &Event) {
        if self.echo.receiver_count() > 0 {
            let _ = self.echo.send(Echo::Event(event.clone()));
        }
    }

    /// Tell this process's surfaces a remote turn started on `session_id`
    /// with `text`, sent over `origin`. Remote watchers are not told: the
    /// wire has no such event and the caller already holds its own text.
    pub fn started(&self, session_id: Uuid, text: &str, origin: &str) {
        let _ = self.echo.send(Echo::Started {
            session_id,
            text: text.to_string(),
            origin: origin.to_string(),
        });
    }

    /// Watch `session`. The first subscriber opens the session's channel,
    /// later ones share it.
    ///
    /// The questions the session's turns still wait on come first, oldest
    /// deadline first, each with the wait that is left.
    pub fn subscribe(self: &Arc<Self>, session: Uuid) -> Subscription {
        let mut channels = lock(&self.channels);
        let rx = channels
            .entry(session)
            .or_insert_with(|| broadcast::channel(CAPACITY).0)
            .subscribe();
        let now = Instant::now();
        let mut held: Vec<(Instant, Event)> = lock(&self.waiting)
            .values()
            .filter(|(event, deadline)| event.session_id() == session && *deadline > now)
            .map(|(event, deadline)| {
                (
                    *deadline,
                    with_time_left(event, deadline.saturating_duration_since(now)),
                )
            })
            .collect();
        drop(channels);
        held.sort_by_key(|(deadline, _)| *deadline);
        Subscription {
            hub: Arc::clone(self),
            session,
            rx,
            backlog: held.into_iter().map(|(_, event)| event).collect(),
        }
    }

    /// [`publish`](Self::publish) a question a turn waits on for `wait`, and
    /// hold it for whoever subscribes before it is [`settled`](Self::settled)
    /// or the wait runs out. Only [`Event::ApprovalRequested`] is held; any
    /// other event is published as is. Returns how many subscribers the live
    /// copy reached.
    pub fn publish_waiting(&self, event: &Event, wait: Duration) -> usize {
        let channels = lock(&self.channels);
        let event = with_time_left(event, wait);
        if let Event::ApprovalRequested { request_id, .. } = &event {
            lock(&self.waiting).insert(*request_id, (event.clone(), Instant::now() + wait));
        }
        self.echo_event(&event);
        channels
            .get(&event.session_id())
            .map_or(0, |tx| tx.send(event).unwrap_or(0))
    }

    /// The question `request_id` no longer waits: answered, timed out, or
    /// gone with its turn. A later subscriber is not asked it.
    pub fn settled(&self, request_id: Uuid) {
        let _channels = lock(&self.channels);
        lock(&self.waiting).remove(&request_id);
    }

    /// Whether the question `request_id` is still held for replay.
    pub fn is_waiting(&self, request_id: Uuid) -> bool {
        lock(&self.waiting).contains_key(&request_id)
    }

    /// Hand `event` to everyone watching its session. Returns how many
    /// subscribers it reached: zero when nobody has the session open, which
    /// is not an error.
    pub fn publish(&self, event: &Event) -> usize {
        self.echo_event(event);
        lock(&self.channels)
            .get(&event.session_id())
            .map_or(0, |tx| tx.send(event.clone()).unwrap_or(0))
    }

    /// Whether anybody is watching `session` right now.
    pub fn is_watched(&self, session: Uuid) -> bool {
        lock(&self.channels).contains_key(&session)
    }
}

/// One subscriber's hold on a session. Dropping the last one for a session
/// closes the session's channel.
pub struct Subscription {
    hub: Arc<Hub>,
    session: Uuid,
    rx: broadcast::Receiver<Event>,
    /// The questions still waiting when the subscription opened, handed out
    /// before anything live.
    backlog: VecDeque<Event>,
}

impl Subscription {
    /// The next event for this session, or `None` once the channel is gone.
    ///
    /// A subscriber that fell more than [`CAPACITY`] events behind lost some.
    /// It gets `TranscriptChanged` in their place, the event that already
    /// tells a surface to reload the session rather than patch it.
    pub async fn next(&mut self) -> Option<Event> {
        if let Some(event) = self.backlog.pop_front() {
            return Some(event);
        }
        match self.rx.recv().await {
            Ok(event) => Some(event),
            Err(broadcast::error::RecvError::Lagged(missed)) => {
                tracing::warn!(
                    "gui/events: subscriber of {} missed {missed} events",
                    self.session
                );
                Some(Event::TranscriptChanged {
                    session_id: self.session,
                })
            }
            Err(broadcast::error::RecvError::Closed) => None,
        }
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        let mut channels = lock(&self.hub.channels);
        // Our own receiver is still alive here, so one left means only us.
        // While it lives nobody else can remove the entry, so the sender in
        // the map is the one we subscribed to.
        let last = channels
            .get(&self.session)
            .is_some_and(|tx| tx.receiver_count() <= 1);
        if last {
            channels.remove(&self.session);
        }
    }
}

/// `event` stamped with `left` as the wait still ahead of it. Every other
/// event comes back as it was.
fn with_time_left(event: &Event, left: Duration) -> Event {
    let mut event = event.clone();
    if let Event::ApprovalRequested { expires_in_ms, .. } = &mut event {
        *expires_in_ms = u64::try_from(left.as_millis()).unwrap_or(u64::MAX);
    }
    event
}

/// The channel map. A subscriber that panicked while holding the lock left
/// the map itself intact, so a poisoned lock is read through.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// This process's hub: every surface and every producer meet here.
static HUB: LazyLock<Arc<Hub>> = LazyLock::new(|| Arc::new(Hub::default()));

/// This process's hub.
pub fn hub() -> &'static Arc<Hub> {
    &HUB
}

/// Hand `event` to every surface watching on this process. See
/// [`Hub::publish`].
pub fn publish(event: &Event) -> usize {
    hub().publish(event)
}

/// The query of both routes.
#[derive(Debug, Deserialize)]
pub struct EventsQuery {
    /// The session to watch.
    pub session: Uuid,
}

/// How often an open stream asks again whether its credential still holds.
const RECHECK: Duration = Duration::from_secs(30);

/// `GET /gui/events?session=<id>`: the session's events as SSE, one
/// [`Event`] as JSON per `data:` line.
///
/// The stream can stay open for hours, longer than the pairing behind it.
/// Every [`RECHECK`] it presents the same bearer again, the way
/// `require_bearer` did at connect, and ends once that no longer carries
/// `a2a:read`: a revoked or expired token stops seeing events.
pub async fn handle_events(
    State(state): State<A2aState>,
    Extension(granted): Extension<GrantedScopes>,
    headers: HeaderMap,
    Query(query): Query<EventsQuery>,
) -> Response {
    crate::remote::tunnel::note_traffic(&state.remote_state_dir);
    if !allows(&granted.scopes, SCOPE_READ) {
        return forbidden();
    }
    let token = bearer_from_headers(&headers).map(str::to_string);
    let still_allowed = move || {
        credential_scopes(&state, token.as_deref())
            .is_some_and(|scopes| allows(&scopes, SCOPE_READ))
    };
    stream_events(hub().subscribe(query.session), RECHECK, still_allowed)
}

/// `GET /gui/events/ws?session=<id>`: the same events as [`handle_events`],
/// one [`Event`] as JSON per WebSocket text message.
///
/// The scope gate runs before the upgrade, so a caller without `a2a:read`
/// gets the same 403 as on the SSE route and never holds a socket. The
/// upgrade is taken as a `Result` for that reason: a request that is no
/// WebSocket handshake is still refused for its scope first.
pub async fn handle_events_ws(
    State(state): State<A2aState>,
    Extension(granted): Extension<GrantedScopes>,
    headers: HeaderMap,
    Query(query): Query<EventsQuery>,
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Response {
    crate::remote::tunnel::note_traffic(&state.remote_state_dir);
    if !allows(&granted.scopes, SCOPE_READ) {
        return forbidden();
    }
    // A browser sends `Origin` on every WebSocket handshake, and unlike a
    // fetch of the SSE route the socket is not held to CORS. On a gateway
    // with no key (loopback only), any page open in this machine's browser
    // could otherwise read the session's turns. A surface's reader sends no
    // `Origin`, so the route refuses every handshake that has one.
    if headers.contains_key(axum::http::header::ORIGIN) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let upgrade = match upgrade {
        Ok(upgrade) => upgrade,
        Err(rejection) => return rejection.into_response(),
    };
    let token = bearer_from_headers(&headers).map(str::to_string);
    let still_allowed = move || {
        credential_scopes(&state, token.as_deref())
            .is_some_and(|scopes| allows(&scopes, SCOPE_READ))
    };
    // Subscribed before the handshake answers, so nothing published after
    // the client sees `101` is lost.
    let subscription = hub().subscribe(query.session);
    upgrade.on_upgrade(move |socket| pump_socket(socket, subscription, RECHECK, still_allowed))
}

/// Forward one subscription onto a WebSocket until the client leaves, the
/// channel closes, or `still_allowed`, asked every `recheck`, says no. The
/// same tick sends a ping, which keeps an idle socket alive through a tunnel
/// that drops quiet connections.
async fn pump_socket(
    mut socket: WebSocket,
    mut subscription: Subscription,
    recheck: Duration,
    still_allowed: impl Fn() -> bool + Send + 'static,
) {
    let mut timer = tokio::time::interval_at(tokio::time::Instant::now() + recheck, recheck);
    loop {
        tokio::select! {
            event = subscription.next() => {
                let Some(event) = event else { break };
                let text = match serde_json::to_string(&event) {
                    Ok(text) => text,
                    Err(e) => {
                        tracing::warn!("gui/events/ws: an event did not encode: {e}");
                        continue;
                    }
                };
                if socket.send(Message::Text(text.into())).await.is_err() {
                    break;
                }
            }
            _ = timer.tick() => {
                if !still_allowed() {
                    break;
                }
                if socket.send(Message::Ping(Default::default())).await.is_err() {
                    break;
                }
            }
            incoming = socket.recv() => match incoming {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                Some(Ok(_)) => {}
            },
        }
    }
    let _ = socket.send(Message::Close(None)).await;
}

/// The SSE body for one subscription. The subscription lives in the stream,
/// so it drops, and cleans up, when the client goes away or when
/// `still_allowed`, asked every `recheck`, says no.
pub fn stream_events(
    subscription: Subscription,
    recheck: Duration,
    still_allowed: impl Fn() -> bool + Send + 'static,
) -> Response {
    let timer = tokio::time::interval_at(tokio::time::Instant::now() + recheck, recheck);
    let events = stream::unfold(
        (subscription, timer, still_allowed),
        |(mut subscription, mut timer, still_allowed)| async move {
            loop {
                tokio::select! {
                    event = subscription.next() => {
                        let frame = sse::Event::default().json_data(&event?);
                        return Some((frame, (subscription, timer, still_allowed)));
                    }
                    _ = timer.tick() => {
                        if !still_allowed() {
                            return None;
                        }
                    }
                }
            }
        },
    );
    Sse::new(events)
        .keep_alive(sse::KeepAlive::default())
        .into_response()
}

/// The 403 a caller without `a2a:read` gets, worded like the scope refusal
/// of `/a2a/v1`.
fn forbidden() -> Response {
    let body = JsonRpcResponse::error(
        serde_json::Value::Null,
        error_codes::INSUFFICIENT_SCOPE,
        format!("insufficient scope: {SCOPE_READ} required"),
    );
    (StatusCode::FORBIDDEN, Json(body)).into_response()
}
