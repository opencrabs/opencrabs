//! The GUI's bridge into the live agent core (`brain::agent`).
//!
//! Phase-1 scope, mirroring the TUI's send path: bootstrap one
//! [`AgentService`] on a dedicated 4 MB thread (the same stack rule every
//! DB/provider path here follows), route `EditorEvent::Sent` through
//! `send_message_with_tools_and_mode` on the selected session, and fan the
//! service's [`ProgressEvent`]s back to the UI through a channel the window
//! polls on its executor.
//!
//! Progress callback registration is service-global
//! (`with_progress_callback`), so the callback only forwards
//! `(session_id, event)` pairs into the channel; which pane cares is the
//! window's business.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::Duration;

use opencrabs::brain::agent::AgentService;
use opencrabs::brain::agent::service::MessageEnqueueCallback;
use opencrabs::brain::agent::{ProgressCallback, ProgressEvent, QueuedUserMessage};
use opencrabs::brain::prompt_builder::{BrainLoader, RuntimeInfo};
use opencrabs::brain::tools::ToolRegistry;
use opencrabs::brain::tools::suggest_options::SuggestionItem;
use opencrabs::config::Config;
use opencrabs::db::Database;
use opencrabs::services::ServiceContext;
use opencrabs::ui_core::crab_source::CrabSource;
use std::path::{Path, PathBuf};
use uuid::Uuid;

/// A turn outcome the worker thread hands back to the UI thread.
pub enum TurnEvent {
    /// Output of a `!cmd` the user ran, with the conversation that ran it
    /// (#3160).
    ///
    /// The id is what keeps the output in the conversation that asked for it.
    /// The event used to carry the text alone, and the window painted it on
    /// whichever conversation happened to be on screen when the command came
    /// back: in a split, pane A's output landed in pane B's chat, and
    /// switching conversations while a command ran put the output in the
    /// conversation the reader had already moved to. The id travels with the
    /// output, and the arrival is routed to its owner, the same door a
    /// command reply takes (#3036).
    BangOutput {
        /// The conversation the command was run in.
        session: Option<Uuid>,
        /// The command's output, already formatted the way the terminal
        /// prints it.
        text: String,
    },
    /// An editor the user asked for with `!vi`, `!nano`, and the
    /// conversation that asked for it (#3163).
    ///
    /// The window opens a built-in buffer instead of handing the editor to
    /// Terminal.app. The request travels with the id of the conversation that
    /// ran it, so the dialog opens on the pane that asked for it: a split
    /// shows a pane per conversation and each one owns its own working
    /// directory, so the id is what decides which pane answers and which
    /// directory a relative path is read from.
    EditorRequest {
        /// The conversation the editor was asked for in.
        session: Option<Uuid>,
        /// The editor invocation: program, file, line, read-only.
        command: opencrabs::ui_core::bang::EditorCommand,
    },
    /// Boot re-applied the persisted `/cd` rows of the sessions it opened
    /// (#3305). The tool loop used to be their only reader, so between boot
    /// and each conversation's first turn the footer and the directory
    /// pickers fell back to the process launch directory. The handles are
    /// set now; the window repaints so they show it.
    CwdRestored,
    /// One conversation's saved `/cd` and provider/model pair landed in the
    /// per-session handles (#3441). The open path used to load only the
    /// transcript, so the footer and the pickers showed the launch directory
    /// and the global default model until the first turn. The handles are
    /// set now; the window repaints so they show it.
    SessionHydrated,
    /// ctrl+k cleared this session's messages; the transcript empties (#2430).
    MessagesCleared(Uuid),
    /// ctrl+k could not clear the session: the reason, for the notices.
    ClearFailed(String),
    /// The saved voice receipt is in this conversation's durable history.
    VoiceConfirmationSaved { id: Uuid, session: Uuid },
    /// The receipt could not be stored. The id routes the failure and the
    /// reason stays visible beside the original confirmation.
    VoiceConfirmationFailed { id: Uuid, error: String },
    /// A newer release exists; carries its version (#2406).
    UpdateAvailable(String),
    /// `/evolve` finished: the text to show in the chat notices (#2406).
    EvolveDone(String),
    /// `/evolve` produced a new binary and the desktop hot-reloads in place
    /// (#3564). Carries the exact path the producer wrote, or `None` when the
    /// running exe was replaced in place. The window execs into it with no
    /// args: the GUI binary refuses the TUI's `chat --session`, and the saved
    /// layout restores the conversation.
    EvolveRestart {
        /// The binary to exec, or `None` to resolve the running exe.
        binary_path: Option<PathBuf>,
    },
    /// Progress straight from the agent service, with the session it came
    /// from. The id matters: sub-agents run their own sessions and their
    /// tool rows and token counts must never be painted into the
    /// conversation the user is reading.
    ProgressFor(Uuid, ProgressEvent, std::time::Instant),
    /// The turn finished; carries the final response content and the
    /// context size the provider reported for it (the footer's ctx budget).
    /// The session travels with it: a split pane runs its own turn, and the
    /// window has to know which leaf to settle (#2614).
    Done {
        session: Uuid,
        content: String,
        /// Prompt tokens the model saw on the final call. Same number the
        /// TUI reads from `response.context_tokens`.
        context_tokens: u32,
        /// The service's own output rate for this turn: provider-reported
        /// tokens over summed active streaming windows, which is the number
        /// the Telegram card prints. `None` when the provider or the CLI
        /// path could not measure it.
        tokens_per_second: Option<f64>,
        /// Whether this turn's own input was a recording (#3096). The settle
        /// reads it from the event, never from a set keyed by session: a
        /// voice turn whose settle never arrived left its session flagged, so
        /// the next TYPED turn of that conversation was answered aloud. A turn
        /// can only speak for itself.
        voice: bool,
    },
    /// The turn failed; carries the user-facing message the channels use
    /// and the session it belonged to, for the same reason as `Done` (#2614).
    Failed { session: Uuid, text: String },
    /// A spoken reply for a voice-originated turn started (#3092). Sent after
    /// the `Done` that settled the turn and before the synthesis call, because
    /// making the clip is a network round trip per chunk: the answer is on
    /// screen and the ear is still waiting. The window holds the session while
    /// this is in flight and the settled card says the reply is being spoken,
    /// instead of the card freezing and a clip appearing out of nowhere
    /// seconds later.
    VoiceReplyPending { session: Uuid },
    /// The attempt ended, spoken or not (#3092). Always follows the pending
    /// one, on every failure path, so a card can never keep claiming a clip is
    /// on the way.
    VoiceReplyDone { session: Uuid },
    /// A voice reply could not be synthesized or saved; keep the reason in its conversation.
    VoiceReplyFailed { session: Uuid, text: String },
    /// A spoken reply for a voice-originated turn is on disk and its marker is
    /// in the assistant row (#3044). Sent after the `Done` that settled the
    /// turn, because synthesis is a network call the settle must not wait on:
    /// the answer is drawn as text first, and the clip appears under it when
    /// the audio lands.
    ///
    /// It carries the file so the window can start it without waiting for the
    /// row to reload and hand the path back (#3092): the clip the reader just
    /// waited for plays itself.
    VoiceReplySaved { session: Uuid, path: PathBuf },
    /// The user stopped this turn and the stop dropped it where it stood
    /// (#2657). No `Done` and no `Failed` follows a dropped future, so this is
    /// the only thing that tells the window the turn is gone. It carries no
    /// text on purpose: whoever asked for the stop already said so, and this
    /// just settles a card that would otherwise claim work forever.
    Cancelled { session: Uuid },
    /// A detached background task finished: the resumed-turn payload, not a UI
    /// notice. The row it settles is drawn and closed by the progress events;
    /// this is what tells the agent the command it backgrounded is done.
    ///
    /// `context_text` is what the model reads (the command, its status and its
    /// output); `display_text` is the one-line receipt the user sees.
    BackgroundTaskDone {
        session_id: Uuid,
        context_text: String,
        display_text: String,
    },
    /// Bootstrap finished: the service is live. It owns no session: every
    /// turn runs on the conversation the window has open, so the agent and
    /// the pane can never disagree about which session is being written.
    Ready,
    /// A new conversation was created for the window to open.
    SessionCreated(Uuid),
    /// Creating a conversation failed; the pane says why.
    SessionCreateFailed(String),
    /// A conversation was deleted (the session row is soft-deleted, exactly
    /// like the TUI's `SessionService::delete_session`: archived, not
    /// dropped, so usage history stays intact).
    SessionDeleted(Uuid),
    /// Deleting failed; the pane says why.
    SessionDeleteFailed(String),
    /// The resolved plan-file path for a conversation. `None` only when the
    /// lookup machinery itself died; a session without a project binding
    /// still resolves to the profile's `session/` fallback, matching what
    /// `plan_json_path` writes.
    PlanPath {
        session: Uuid,
        path: Option<std::path::PathBuf>,
    },
    /// Bootstrap itself died; carries the error text.
    BootstrapFailed(String),
    /// A model switch finished; carries the session that asked and the line
    /// the terminal prints for it.
    ModelSwitched { session: Uuid, line: String },
    /// A model switch could not be attempted; carries the session that asked
    /// and the reason.
    ModelSwitchFailed { session: Uuid, error: String },
    /// A scope-all pick has been counted and waits for its second tap
    /// (#3035): the pair, and how many other sessions it would change.
    ModelScopeCounted {
        session: Uuid,
        pair: String,
        count: usize,
    },
    /// A stopped turn's rows are gone: reload the conversation without the
    /// user bubble that was handed back to the composer (#2635).
    TurnReverted { session: Uuid },
    /// A turn the previous process died in the middle of is running again
    /// (#2627). The message travels with it because the card has to show what
    /// is being answered, and the cancel handle because a resumed turn is a
    /// turn: the stop button has to be able to end it.
    TurnResumed {
        session: Uuid,
        /// The message the killed process was answering.
        user_message: String,
        /// The handle that stops it, exactly like one the composer started.
        cancel: tokio_util::sync::CancellationToken,
    },
    /// A text command answered off the UI thread; the line goes to the
    /// notices (#2469).
    CommandReply { session: Option<Uuid>, text: String },
    /// A text command asking for one visible turn to be dispatched on the UI
    /// thread: `/plan <query>`, `/execute` seeding the checklist, or `/clear`
    /// asking the agent to acknowledge the cut. The turn belongs to the
    /// session that ran the command, so it carries that id with it (#2672).
    ///
    /// `display` is the line the user sees when the text is scaffolding the
    /// model needs and the user does not (#2756). `/execute` is the case that
    /// matters: the model reads a full `[SYSTEM: PLAN APPROVED]` prompt, the
    /// window shows the receipt, and history keeps the receipt.
    CommandTurn {
        session: Uuid,
        text: String,
        display: Option<String>,
    },
    /// A remote caller started a turn on `session` (#3456): an A2A
    /// `message/send` from a paired app. It runs on this process's agent, so
    /// the window learns of it here and opens the same card a send opens.
    RemoteTurnStarted {
        session: Uuid,
        /// The question, as the user row will hold it.
        text: String,
        /// The channel it came in on (`a2a`).
        origin: String,
    },
    /// A step of a remote turn. Reaches a card only when that card took the
    /// turn on [`TurnEvent::RemoteTurnStarted`], so it never paints into a
    /// local turn running in the same session.
    RemoteProgress(Uuid, ProgressEvent, std::time::Instant),
    /// A remote turn ended. The window settles it through the `Done` or
    /// `Failed` path a local turn takes, which reloads the rows.
    RemoteTurnEnded {
        session: Uuid,
        outcome: RemoteOutcome,
    },
    /// Personalized brain files were written from the onboarding notes; carries
    /// the line naming how many landed.
    BrainReady(String),
    /// Brain generation could not finish; carries the reason.
    BrainFailed(String),
}

/// How a remote turn ended (#3456).
#[derive(Debug, Clone, PartialEq)]
pub enum RemoteOutcome {
    /// The answer is in the rows. Carries the last prompt size the turn
    /// reported, for the footer.
    Done { context_tokens: Option<u32> },
    /// The turn failed; the message the remote caller got.
    Failed(String),
    /// The remote caller stopped it.
    Cancelled,
}

/// The window's reading of one hub echo (#3456). `last_ctx` keeps each
/// remote turn's latest prompt size so its settle can print it. Pure, so the
/// mapping is pinned by test without a hub or a window.
pub fn remote_echo_event(
    echo: opencrabs::a2a::handler::gui_stream::Echo,
    last_ctx: &mut std::collections::HashMap<Uuid, u32>,
    at: std::time::Instant,
) -> Option<TurnEvent> {
    use opencrabs::a2a::handler::gui_stream::Echo;
    use opencrabs::remote::events::Event;
    let event = match echo {
        Echo::Started {
            session_id,
            text,
            origin,
        } => {
            last_ctx.remove(&session_id);
            return Some(TurnEvent::RemoteTurnStarted {
                session: session_id,
                text,
                origin,
            });
        }
        Echo::Event(event) => event,
    };
    let (session, outcome) = match event {
        Event::Turn {
            session_id,
            progress,
        } => {
            if let ProgressEvent::TokenCount(count) = &progress {
                last_ctx.insert(session_id, (*count).min(u32::MAX as usize) as u32);
            }
            return Some(TurnEvent::RemoteProgress(session_id, progress, at));
        }
        Event::TurnDone { session_id } => (
            session_id,
            RemoteOutcome::Done {
                context_tokens: last_ctx.get(&session_id).copied(),
            },
        ),
        Event::TurnFailed {
            session_id,
            message,
        } => (session_id, RemoteOutcome::Failed(message)),
        Event::TurnCancelled { session_id } => (session_id, RemoteOutcome::Cancelled),
        // A remote turn's question is answered by the remote surface that
        // watches it; the window has no answer path for it yet.
        Event::TranscriptChanged { .. } | Event::ApprovalRequested { .. } => return None,
    };
    last_ctx.remove(&session);
    Some(TurnEvent::RemoteTurnEnded { session, outcome })
}

/// Follow the turns remote callers run on this process (#3456). The A2A
/// gateway runs inside the window's process and publishes each turn on the
/// hub, which only `/gui/events` clients read; this hands the hub's echo to
/// the window's sink so the open conversation shows the turn as it runs.
fn spawn_remote_echo(sink: EventSink) {
    let mut echo = opencrabs::a2a::handler::gui_stream::hub().echo();
    tokio::spawn(async move {
        use tokio::sync::broadcast::error::RecvError;
        let mut last_ctx = std::collections::HashMap::new();
        loop {
            let echoed = match echo.recv().await {
                Ok(echoed) => echoed,
                // A burst the window could not keep up with: the settle that
                // follows reloads the rows, so what was skipped still lands.
                Err(RecvError::Lagged(missed)) => {
                    crate::logging::info(&format!("remote echo: skipped {missed} events"));
                    continue;
                }
                Err(RecvError::Closed) => break,
            };
            if let Some(event) = remote_echo_event(echoed, &mut last_ctx, std::time::Instant::now())
                && sink.send(event).is_err()
            {
                break;
            }
        }
    });
}

/// Everything the UI needs to drive turns. Built by [`bootstrap`], delivered
/// through the event channel; the UI holds it in an `Option` until Ready.
///
/// There is deliberately no session on the bridge. The old field made every
/// turn land in a throwaway "GPUI" session while the pane showed another
/// one, which is why a request typed into an open conversation came back to
/// an empty transcript: the answer was in a different session.
pub struct AgentBridge {
    pub service: Arc<AgentService>,
}

/// Sink every event lands in. Cloned into the progress callback and the
/// worker threads; drained by the window's poll tick.
pub type EventSink = std::sync::mpsc::Sender<TurnEvent>;

/// The stack every worker here runs on: sqlx and the provider clients recurse
/// deeper than gpui's dispatch-queue threads allow.
const WORKER_STACK: usize = 4 * 1024 * 1024;

/// One operation's work, with the runtime it runs on already inside it.
type WorkerJob = Box<dyn FnOnce() + Send + 'static>;

/// One thread of an operation's lane, and whether it is waiting for work.
struct LaneThread {
    queue: tokio::sync::mpsc::UnboundedSender<WorkerJob>,
    free: Arc<std::sync::atomic::AtomicBool>,
}

/// The threads each operation has started, by operation name.
static LANES: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<&'static str, Vec<LaneThread>>>,
> = std::sync::OnceLock::new();

/// Run `job` on the lane named `name` (#3033).
///
/// The guarantee is the one every copy this replaces spelled out: the work runs
/// off the window's thread on a 4 MB stack with its own `current_thread`
/// runtime, so every DB path in this file has a reactor. What
/// changes is who pays for it. The runtime is built here, on the caller's
/// thread, so a failed build comes back as `Err` and the operation reports it
/// through the same arm it used for a failed thread spawn. The thread is
/// reused: a repeat of one operation costs a channel send instead of a thread,
/// a runtime and a stack, which is why the process used to gain a thread every
/// time the window did anything. A burst grows the lane and every job in it
/// runs at once: a split with ten panes runs ten turns, because waiting behind
/// another operation's job is never the right trade (#3033).
pub(crate) fn spawn_worker<F>(name: &'static str, job: F) -> Result<(), String>
where
    F: FnOnce(&tokio::runtime::Runtime) + Send + 'static,
{
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("{name} runtime: {e}"))?;
    let job: WorkerJob = Box::new(move || job(&runtime));

    let mut lanes = LANES
        .get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let lane = lanes.entry(name).or_default();
    // A job that panics takes its thread with it, so a lane whose receiver is
    // closed holds a dead thread, not a place to hand work.
    lane.retain(|thread| !thread.queue.is_closed());

    // A parked thread takes the job: this is the reuse.
    let parked = lane
        .iter()
        .find(|thread| thread.free.swap(false, std::sync::atomic::Ordering::AcqRel))
        .map(|thread| thread.queue.clone());

    let queue = match parked {
        Some(queue) => queue,
        // Every thread in the lane is busy, so this operation gets its own.
        // Nothing ever waits behind another job: the runtime is async but a job
        // here is a whole turn, and a turn can run for minutes, so queueing one
        // behind another would stall a pane for the length of someone else's
        // work (#3033).
        None => {
            let (queue, mut receiver) = tokio::sync::mpsc::unbounded_channel::<WorkerJob>();
            // Born busy: this thread is about to take the job below, so a
            // second caller must not mistake it for a parked one and stack its
            // work behind the same thread. It marks itself free only after a
            // job finishes, which is exactly when reuse is safe.
            let free = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let thread_free = free.clone();
            std::thread::Builder::new()
                .name(name.to_string())
                .stack_size(WORKER_STACK)
                .spawn(move || {
                    loop {
                        let Some(job) = receiver.blocking_recv() else {
                            break;
                        };
                        job();
                        // Free before the next wait, so a job sent right after
                        // this one still finds a thread instead of making one.
                        thread_free.store(true, std::sync::atomic::Ordering::Release);
                    }
                })
                .map_err(|e| format!("{name} thread: {e}"))?;
            lane.push(LaneThread {
                queue: queue.clone(),
                free,
            });
            queue
        }
    };
    queue
        .send(job)
        .map_err(|_| format!("{name}: the worker stopped before it took the job"))
}

/// How often the window asks GitHub for a newer release: twice a day (#2406).
const UPDATE_CHECK_EVERY: std::time::Duration = std::time::Duration::from_secs(12 * 60 * 60);

/// Check for a newer release now and then twice a day, on its own thread. A
/// release found comes back as `UpdateAvailable` (#2406).
pub fn spawn_update_checks(sink: EventSink) {
    let spawned = spawn_worker("gui-update-check", move |runtime| {
        runtime.block_on(async move {
            loop {
                if let Some(latest) = opencrabs::brain::tools::evolve::check_for_update().await
                    && let Err(e) = sink.send(TurnEvent::UpdateAvailable(latest))
                {
                    crate::logging::error(&format!("update notice not delivered: {e}"));
                    return;
                }
                tokio::time::sleep(UPDATE_CHECK_EVERY).await;
            }
        });
    });
    if let Err(e) = spawned {
        crate::logging::error(&format!("update check thread: {e}"));
    }
}

/// Delete one session's messages from the ledger, as the TUI's ctrl+k does. The
/// session row stays, so the conversation is kept and only its history clears (#2430).
pub fn spawn_clear_messages(db_path: PathBuf, session_id: Uuid, sink: EventSink) {
    // Both arms report: the job may fail to reach a worker, and the worker may
    // fail to run it, and the window must not keep the old rows either way.
    let thread_sink = sink.clone();
    let spawned = spawn_worker("gui-clear-messages", move |runtime| {
        let event = runtime.block_on(async move {
            let db = match Database::connect(&db_path).await {
                Ok(db) => db,
                Err(e) => return TurnEvent::ClearFailed(format!("clear: {e}")),
            };
            let service =
                opencrabs::services::MessageService::new(ServiceContext::new(db.pool().clone()));
            match service.delete_messages_for_session(session_id).await {
                Ok(()) => TurnEvent::MessagesCleared(session_id),
                Err(e) => TurnEvent::ClearFailed(format!("clear: {e}")),
            }
        });
        if let Err(e) = thread_sink.send(event) {
            crate::logging::error(&format!("clear result not delivered: {e}"));
        }
    });
    if let Err(e) = spawned {
        crate::logging::error(&format!("clear thread: {e}"));
        let _ = sink.send(TurnEvent::ClearFailed(format!("clear: {e}")));
    }
}

async fn voice_confirmation_event(
    messages: &opencrabs::services::MessageService,
    session: Uuid,
    id: Uuid,
    line: String,
) -> TurnEvent {
    match messages
        .create_message(session, "system".to_string(), line)
        .await
    {
        Ok(_) => TurnEvent::VoiceConfirmationSaved { id, session },
        Err(e) => TurnEvent::VoiceConfirmationFailed {
            id,
            error: format!("the chat history write failed: {e}"),
        },
    }
}

/// Store the saved voice receipt as a real `system` row (#3359). The live
/// card is temporary, so a notice there disappears when the welcome starts.
pub fn spawn_voice_confirmation(
    service: Arc<AgentService>,
    session: Uuid,
    id: Uuid,
    line: String,
    sink: EventSink,
) {
    let thread_sink = sink.clone();
    let spawned = spawn_worker("gui-voice-confirmation", move |runtime| {
        let event = runtime.block_on(async {
            let messages = opencrabs::services::MessageService::new(service.context().clone());
            voice_confirmation_event(&messages, session, id, line).await
        });
        if let Err(e) = thread_sink.send(event) {
            crate::logging::error(&format!("voice confirmation event: {e}"));
        }
    });
    if let Err(e) = spawned {
        crate::logging::error(&format!("voice confirmation worker: {e}"));
        let _ = sink.send(TurnEvent::VoiceConfirmationFailed {
            id,
            error: format!("the chat history writer could not start: {e}"),
        });
    }
}

/// Build the `/evolve` progress callback for the desktop (#3564).
///
/// The TUI forwards `RestartReady` into its event loop and execs in place; the
/// window does the same through `TurnEvent::EvolveRestart`, so the desktop
/// hot-reloads with no manual relaunch. Only `RestartReady` is forwarded: the
/// final outcome already arrives as `EvolveDone`, and the window has no build
/// line strip to stream intermediate text into.
pub(crate) fn evolve_progress(sink: EventSink) -> ProgressCallback {
    std::sync::Arc::new(move |_sid, event| {
        if let ProgressEvent::RestartReady { binary_path, .. } = event {
            let _ = sink.send(TurnEvent::EvolveRestart { binary_path });
        }
    })
}

/// Run `/evolve` on its own thread, as the TUI does: download the latest
/// release and report the outcome. The text comes back as `EvolveDone` (#2406),
/// and a `RestartReady` along the way hot-reloads the window in place (#3564).
pub fn spawn_evolve(sink: EventSink, session_id: Uuid) {
    let thread_sink = sink.clone();
    let spawned = spawn_worker("gui-evolve", move |runtime| {
        // Observe RestartReady so the desktop reloads itself, like the TUI.
        let progress = evolve_progress(thread_sink.clone());
        let text = runtime.block_on(async move {
            let tool = opencrabs::brain::tools::evolve::EvolveTool::new(Some(progress));
            let ctx = opencrabs::brain::tools::ToolExecutionContext::new(session_id);
            match opencrabs::brain::tools::Tool::execute(&tool, serde_json::json!({}), &ctx).await {
                Ok(result) if result.success => {
                    if result.output.is_empty() {
                        "Evolve finished.".to_string()
                    } else {
                        result.output
                    }
                }
                Ok(result) => format!(
                    "Evolve failed: {}",
                    result.error.unwrap_or_else(|| "unknown error".to_string())
                ),
                Err(e) => format!("Evolve error: {e}"),
            }
        });
        if let Err(e) = thread_sink.send(TurnEvent::EvolveDone(text)) {
            crate::logging::error(&format!("evolve result not delivered: {e}"));
        }
    });
    if let Err(e) = spawned {
        crate::logging::error(&format!("evolve thread: {e}"));
        let _ = sink.send(TurnEvent::EvolveDone(format!("Evolve error: {e}")));
    }
}

/// Build the full agent stack the TUI uses, on a 4 MB thread.
///
/// Steps mirror `cli/ui.rs`: connect the shared DB (runs migrations, so a
/// first GUI launch on a fresh profile works), create the configured
/// provider, register the same core tool set, build the system brain from
/// the workspace brain files, and attach the global progress forwarder.
///
/// `config` is read once on the main thread before the window opens; the
/// tiny-stack rule forbids re-running `Config::load` on workers.
pub fn spawn_bootstrap(config: Config, sink: EventSink) {
    // #2299: pair this with the "agent ready" line so one run shows whether
    // bootstrap started at all, and what it did next.
    crate::logging::info("bootstrap start");
    let thread_sink = sink.clone();
    let spawned = std::thread::Builder::new()
        .stack_size(4 * 1024 * 1024)
        .name("gui-agent-boot".into())
        .spawn(move || {
            let sink = thread_sink;
            let runtime = match tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                // #3309: this runtime carries agent turns for the window's
                // channels and cron jobs, so it gets the same measured stack
                // as the binary's own runtime; the 2 MiB default aborts the
                // window on the first deep turn (#2080).
                .thread_stack_size(opencrabs::runtime::WORKER_STACK_SIZE)
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    crate::logging::error(&format!("bootstrap tokio runtime failed: {e}"));
                    let _ = sink.send(TurnEvent::BootstrapFailed(format!("tokio runtime: {e}")));
                    return;
                }
            };
            // Kept for the life of the process, not just for the boot: the
            // channel agents and the cron scheduler live on this runtime, and a
            // dropped runtime would stop both while the window still ran
            // (#2452, #2607). Two workers: one poll, one for whatever a channel
            // or a job is doing.
            let runtime = SURFACE_RUNTIME.get_or_init(|| runtime);
            runtime.block_on(async move {
                match build(config, sink.clone()).await {
                    Ok(bridge) => {
                        let _ = sink.send(TurnEvent::Ready);
                        // Leak-free ownership: the service must outlive this
                        // thread, so hand it to a static holder the UI reads.
                        SERVICE_VEHICLE.set(bridge);
                    }
                    Err(e) => {
                        // #2299: the window used to show this and record nothing,
                        // so a failed start left no trail on disk at all.
                        crate::logging::error(&format!("bootstrap failed: {e}"));
                        let _ = sink.send(TurnEvent::BootstrapFailed(e));
                    }
                }
            });
        });

    if let Err(e) = spawned {
        crate::logging::error(&format!("bootstrap thread spawn failed: {e}"));
        let _ = sink.send(TurnEvent::BootstrapFailed(format!(
            "bootstrap thread spawn: {e}"
        )));
    }
}

static SERVICE_VEHICLE: OnceBridge = OnceBridge::new();

/// The runtime the window's background services run on, kept alive for the
/// whole process. The bridge's own calls still open a short-lived runtime each,
/// which is cheap and cannot collide with this one; the channel agents and the
/// cron scheduler need a runtime that outlives the boot thread.
pub(crate) static SURFACE_RUNTIME: std::sync::OnceLock<tokio::runtime::Runtime> =
    std::sync::OnceLock::new();

/// Channels, cron and hot reload, held for the process so their locks stay
/// claimed (#2452, #2607).
static SURFACE_STACK: std::sync::OnceLock<opencrabs::services::surface::SurfaceServices> =
    std::sync::OnceLock::new();

/// Whether this window booted the shared surface, which starts the terminal's
/// config watcher and posts its reload failures in the conversation.
///
/// The window runs a watcher of its own (#3040) because the surface can refuse
/// to boot, and in that case nothing else would tell the view that a save did
/// not apply. When the surface IS serving, its watcher already says the line,
/// so the window's copy of it stays quiet: one file, one message.
pub fn surface_serving() -> bool {
    SURFACE_STACK.get().is_some()
}

/// The window must exist before the GUI claims the profile (#2784). Claiming
/// preempts (SIGTERMs) the running TUI/daemon, so doing it before the window
/// opened meant a window that failed to open left the user with no surface at
/// all. Bootstrap and window-open race: whichever finishes last releases the
/// claim, exactly once.
static SURFACE_GATE: SurfaceGate<(Config, opencrabs::services::surface::SurfaceDeps)> =
    SurfaceGate::new();

/// Coordination for the deferred surface claim. Generic over the payload so the
/// ordering invariant is unit-testable without booting real channels.
struct SurfaceGate<T> {
    window_up: std::sync::atomic::AtomicBool,
    pending: std::sync::Mutex<Option<T>>,
}

impl<T> SurfaceGate<T> {
    const fn new() -> Self {
        Self {
            window_up: std::sync::atomic::AtomicBool::new(false),
            pending: std::sync::Mutex::new(None),
        }
    }

    /// Bootstrap finished: hold the deps until the window is up.
    fn set_pending(&self, deps: T) {
        *self.pending.lock().unwrap() = Some(deps);
    }

    /// The window opened successfully.
    fn mark_window_up(&self) {
        self.window_up
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Take the deps only once the window is up. The `.take()` under the lock
    /// means exactly one caller ever receives them, whichever side wins the race.
    fn take_if_ready(&self) -> Option<T> {
        if !self.window_up.load(std::sync::atomic::Ordering::SeqCst) {
            return None;
        }
        self.pending.lock().unwrap().take()
    }
}

/// Boot the surface (claim the profile, serve channels) once the window is up
/// AND bootstrap has produced the deps. Called from both sides of the race.
fn maybe_boot_surface() {
    // The deps only exist once build() has run on SURFACE_RUNTIME, so if there
    // is something to take, the runtime is already initialised.
    let Some(runtime) = SURFACE_RUNTIME.get() else {
        return;
    };
    let Some((config, deps)) = SURFACE_GATE.take_if_ready() else {
        return;
    };
    runtime.spawn(async move {
        match opencrabs::services::surface::boot_surface(&config, deps).await {
            Ok(services) => {
                crate::logging::info(&format!(
                    "surface services ready: cron={} a2a={} preempted={}",
                    services.cron_spawned,
                    services.a2a_ready,
                    services.preempted.len()
                ));
                let _ = SURFACE_STACK.set(services);
            }
            Err(e) => {
                // The window keeps working; only the background half is off.
                crate::logging::error(&format!("surface services failed: {e:#}"));
            }
        }
    });
}

/// Called by the window once `cx.open_window` has succeeded (#2784). Releases
/// the surface claim that bootstrap deferred until the window exists, so a
/// failed window never takes the running TUI/daemon down with it.
pub fn window_is_up() {
    SURFACE_GATE.mark_window_up();
    maybe_boot_surface();
}

/// One-shot holder so the service (and its tokio-internal pieces) survive
/// the bootstrap thread. `OnceLock` semantics, no unsafe.
struct OnceBridge(std::sync::OnceLock<AgentBridge>);

impl OnceBridge {
    const fn new() -> Self {
        Self(std::sync::OnceLock::new())
    }
    fn set(&self, b: AgentBridge) {
        let _ = self.0.set(b);
    }
    /// The live bridge, once bootstrap completed.
    pub fn get(&self) -> Option<&AgentBridge> {
        self.0.get()
    }
}

/// Access the live bridge after `TurnEvent::Ready`.
pub fn bridge() -> Option<&'static AgentBridge> {
    SERVICE_VEHICLE.get()
}

/// Why the bootstrap could not open the database, in terms a user can act on
/// (#3271).
///
/// The bare `Display` of a wrapped error named neither the class of failure
/// nor the file, so a permission denial, a full disk and a read-only home all
/// read the same on screen. The marker list is the one `brain::bash_failure`
/// already uses to tell an environment problem from a wrong command, so
/// "permission denied" means the same thing in both places.
fn db_failure_notice(err: &anyhow::Error, path: &Path) -> String {
    let chain = format!("{err:#}").to_ascii_lowercase();
    let at = path.display();

    let locked = chain.contains("database is locked") || chain.contains("database table is locked");
    let action = if locked {
        Some(format!(
            "the database is locked by another process, close any other OpenCrabs instance and retry ({at})"
        ))
    } else {
        opencrabs::brain::bash_failure::ENVIRONMENTAL_MARKERS
            .iter()
            .copied()
            .find(|m| chain.contains(m))
            .map(|marker| match marker {
                "operation not permitted" | "permission denied" | "cannot access" => format!(
                    "the app has no access to {at}, fix its ownership or grant access to that path"
                ),
                "no space left on device" => {
                    format!("the disk is full, free space so {at} can grow")
                }
                "read-only file system" => {
                    format!("{at} sits on a read-only filesystem, make it writable")
                }
                "no such file or directory" | "does not exist" => {
                    format!("{at} does not exist and its directory could not be created")
                }
                other => format!("{other} while opening {at}"),
            })
    };

    match action {
        Some(action) => format!("db connect: {action}"),
        None => format!("db connect failed at {at}: {err}"),
    }
}

async fn build(config: Config, sink: EventSink) -> Result<AgentBridge, String> {
    let db = Database::connect(&config.database.path)
        .await
        .map_err(|e| {
            crate::logging::error(&format!("bootstrap db connect failed: {e:#}"));
            db_failure_notice(&e, &config.database.path)
        })?;
    // The on-screen line stays short; the log gets the whole chain. Before
    // #2299 "Failed to run database migrations" reached the user with its
    // cause already discarded, which is exactly why #2297 had no trail.
    db.run_migrations().await.map_err(|e| {
        crate::logging::error(&format!("bootstrap db migrations failed: {e:#}"));
        format!("db migrations: {e}")
    })?;
    let context = ServiceContext::new(db.pool().clone());

    let provider = opencrabs::brain::provider::create_provider(&config)
        .await
        .map_err(|e| {
            crate::logging::error(&format!("bootstrap provider failed: {e:#}"));
            format!("provider: {e}")
        })?;

    // Same core tool set the TUI registers, via the lib's public wrapper.
    let tool_registry = Arc::new(ToolRegistry::new());
    let subagent_manager = opencrabs::cli::tool_setup::register_core_agent_tools_embedded(
        &tool_registry,
        &db,
        &config,
    );

    // System brain from the workspace brain files, same as the TUI.
    let brain_path = BrainLoader::resolve_path();
    let brain_loader = BrainLoader::new(brain_path.clone());
    // A bundle/service launch roots the process at `/` or a system dir, which
    // `launch_cwd` heals to `~/.opencrabs` (#3304). Seeding the GLOBAL cwd from
    // that home fallback re-roots every session that never persisted its own
    // `/cd`: they fall back to the global (`get_working_directory_for_session`),
    // so opening the window from a bundle moved them from their project to home
    // (#3460). Recover the most recent real session directory instead, the same
    // seed new-session creation uses, so an existing user's window lands where
    // their last session lived. A terminal launch in a real project keeps its
    // directory and never reads the DB; a brand-new install with no history
    // still falls back to home. The read stays on the bootstrap reactor.
    let working_directory =
        seeded_launch_cwd(&opencrabs::services::SessionService::new(context.clone())).await;
    let runtime_info = RuntimeInfo {
        model: Some(provider.default_model().to_string()),
        provider: Some(provider.name().to_string()),
        working_directory: Some(opencrabs::brain::tools::error::collapse_home(
            &working_directory,
        )),
    };
    let system_brain = brain_loader.build_core_brain(Some(&runtime_info));

    let auto_approve = config.agent.approval_policy.as_str() == "auto-always";
    let forwarder: ProgressCallback = install_progress_forwarder(&sink);

    // Background-task resume producer (#2322): this setter is the ONE place a
    // `BackgroundTaskManager` is created, and the window never called it. With
    // no manager a long command cannot detach at all, `tasks_list` is blind,
    // and no detached row can be drawn or settled.
    let enqueue: MessageEnqueueCallback = install_enqueue_forwarder(&sink);

    // The services half (#2452, #2607). Whichever surface is running owns the
    // profile, so the window claims it here and serves the same things the TUI
    // serves: channels, scheduled jobs, hot reload, memory upkeep. Best effort
    // on purpose: if another instance holds the profile and will not stop, the
    // window still chats, it just does not serve.
    let notice_sink: opencrabs::services::surface::NoticeSink = {
        let sink = sink.clone();
        Arc::new(move |msg: &str| {
            crate::logging::info(&format!("surface: {msg}"));
            let _ = sink.send(TurnEvent::CommandReply {
                session: None,
                text: msg.to_string(),
            });
        })
    };
    let provider_hook: Arc<dyn Fn(Arc<dyn opencrabs::brain::provider::Provider>) + Send + Sync> =
        Arc::new(|new_provider| {
            if let Some(bridge) = bridge() {
                bridge.service.swap_provider(new_provider);
                crate::logging::info("config reload: window agent swapped provider");
            }
        });
    let deps = opencrabs::services::surface::SurfaceDeps {
        pool: db.pool().clone(),
        provider: provider.clone(),
        tool_registry: tool_registry.clone(),
        subagent_manager: subagent_manager.clone(),
        service_context: context.clone(),
        system_brain: system_brain.clone(),
        working_directory: working_directory.clone(),
        brain_path,
        runtime_info: Some(runtime_info),
        shared_session_id: Arc::new(tokio::sync::Mutex::new(None)),
        notices: notice_sink,
        session_events: None,
        progress: Some(forwarder.clone()),
        provider_reloaded: Some(provider_hook),
        // Interactive: opening the window is a human asking to use this profile
        // now, the same claim the TUI makes.
        headless: false,
    };
    // Claim the profile only once the window exists (#2784). Claiming preempts
    // the running TUI/daemon, so doing it here, before cx.open_window has run,
    // meant a window that failed to open killed the user's running surface and
    // left nothing behind. Stash the deps and let the window-open side release
    // the claim; whichever of the two finishes last boots the surface, once.
    // Still detached: connecting channels can take a few seconds and a slow
    // gateway waits up to 30s, so services come up behind an already usable chat.
    {
        let boot_config = config.clone();
        SURFACE_GATE.set_pending((boot_config, deps));
        maybe_boot_surface();
    }

    let service = AgentService::new(provider, context.clone(), &config)
        .await
        .with_system_brain(system_brain)
        .with_working_directory(working_directory)
        .with_auto_approve_tools(auto_approve)
        .with_tool_registry(tool_registry)
        .with_subagent_manager(subagent_manager)
        .with_progress_callback(Some(forwarder))
        .with_message_enqueue_callback(Some(enqueue.clone()))
        .with_message_queue_callback(Some(queue_drain_callback()));

    // Delivery route for a completion on a session no channel owns: a
    // sub-agent reached from a tool carries no callback of its own and
    // resolves this instead (#1036). The window is its own process, so this
    // static does not collide with a running TUI.
    let recovery_enqueue = enqueue.clone();
    opencrabs::brain::agent::service::register_local_route(enqueue);

    // The same pass the terminal runs at boot (#2626). Detached commands and
    // sub-agents die with the process, but their rows do not: without this the
    // window left every row from the previous run unaccounted for, so nothing
    // was reported into the session that owns it and the row survived to
    // report again on the next boot. On the surface runtime rather than a
    // thread of its own, because `recover` schedules its last-resort flush 30s
    // out and a task belonging to a runtime that is dropped when a thread's
    // `block_on` returns never runs.
    tokio::spawn(async move {
        let reported =
            opencrabs::brain::agent::service::restart_recovery::recover(Some(recovery_enqueue))
                .await;
        // Logged with the count on every boot, zero included: a silent boot
        // and a boot that never ran the pass read the same otherwise.
        crate::logging::info(&format!(
            "restart recovery: {reported} item(s) interrupted by a previous run"
        ));
    });

    let bridge = AgentBridge {
        service: Arc::new(service),
    };

    // Pick up the turns the last process died inside (#2627). Every turn the
    // window runs writes `pending_requests`, but nothing read the table back,
    // so a window closed mid-tool came up idle while the terminal on the same
    // ledger carried on. Detached: the scan is a DB round trip and the resumes
    // are their own threads, so the window is usable while they start.
    spawn_boot_resume(bridge.service.clone(), db.pool().clone(), sink.clone());

    // Turns a remote app sends over A2A show in the open window as they run
    // (#3456), not only after the conversation is reopened.
    spawn_remote_echo(sink.clone());

    Ok(bridge)
}

/// Create one conversation in the shared ledger and report its id back.
///
/// Mirrors the TUI's `create_new_session`: the row is titled "New Chat",
/// inherits the running provider and model (a blank session later answers
/// with something other than the model the window shows), and records the
/// launch directory so a resume lands where the user was working.
///
/// Most recent session whose stored working directory is a real, usable
/// directory (#3304). `None` when every recent row is empty, dead, or
/// itself poisoned: callers then fall back to
/// [`opencrabs::utils::cwd::launch_cwd`]. Scans only the 10 newest human
/// sessions, so the read stays cheap and archived rows and sub-agent
/// sessions never win the seed.
async fn last_good_session_dir(
    service: &opencrabs::services::SessionService,
) -> Option<std::path::PathBuf> {
    let rows = service
        .list_sessions(opencrabs::db::repository::session::SessionListOptions {
            limit: Some(10),
            ..Default::default()
        })
        .await
        .ok()?;
    rows.into_iter()
        .filter_map(|s| s.working_directory)
        .map(std::path::PathBuf::from)
        .find(|p| !opencrabs::utils::cwd::is_launch_accident(p))
}

/// The working-directory seed decision, split from its DB read so it is pure
/// and testable without a window or a database (#3460). An accident launch
/// cwd (`/`, a system dir, or the home fallback `launch_cwd` heals them to,
/// #3304) means the process was NOT launched from a real project, so the seed
/// comes from the most recent real session directory when one exists; with no
/// history it stays the deterministic home fallback. A non-accident launch is
/// a real directory the user chose (a terminal `cd repo && opencrabs`), so it
/// is kept verbatim and the recovery is never consulted.
pub(crate) fn seed_working_directory(
    launch_is_accident: bool,
    launch: std::path::PathBuf,
    recovered: Option<std::path::PathBuf>,
) -> std::path::PathBuf {
    if launch_is_accident {
        recovered.unwrap_or(launch)
    } else {
        launch
    }
}

/// The working directory the GUI global bootstrap (`build`) and new-session
/// creation (`spawn_create_session`) both seed from (#3460, #3304). One
/// decision point so the two call sites cannot drift: before #3460 only
/// new-session creation recovered the last real directory, while the global
/// seed used plain `launch_cwd`, so a bundle launch re-rooted every session
/// that never persisted its own `/cd` to `~/.opencrabs`. The DB read only runs
/// when the process cwd is an accident; a terminal launch in a real project
/// never touches the DB here. The read stays on the caller's existing
/// bootstrap/worker reactor (4 MB thread), so no new pool entry point is
/// needed in gui code.
async fn seeded_launch_cwd(service: &opencrabs::services::SessionService) -> std::path::PathBuf {
    let accident = opencrabs::utils::cwd::cwd_is_launch_accident();
    let recovered = if accident {
        last_good_session_dir(service).await
    } else {
        None
    };
    seed_working_directory(accident, opencrabs::utils::cwd::launch_cwd(), recovered)
}

/// Runs on a 4 MB thread like every other DB path here (gpui's background
/// workers have tiny stacks), and only connects: migrations belong to the
/// daemon and to the agent bootstrap, never to a UI action.
pub fn spawn_create_session(
    db_path: std::path::PathBuf,
    sink: EventSink,
    provider: Option<String>,
    model: Option<String>,
    inherit_dir_from: Option<Uuid>,
) {
    let thread_sink = sink.clone();
    let spawned = spawn_worker("gui-session-create", move |runtime| {
        let sink = thread_sink;
        let result = runtime.block_on(async move {
            let db = Database::connect(&db_path)
                .await
                .map_err(|e| db_failure_notice(&e, &db_path))?;
            let service =
                opencrabs::services::SessionService::new(ServiceContext::new(db.pool().clone()));
            // The conversation on screen hands its directory to the new one,
            // the same way it hands over its provider/model pair (#2643). The
            // seed below is the launch directory - the install dir `bin` for a
            // Windows shortcut - so without inheritance a new chat dropped the
            // operator's `/cd` the moment they opened another. The row is read
            // from the ledger, not the live handle, so a conversation opened
            // this run hands over its saved directory even before its own
            // hydrate has run.
            let inherited = match inherit_dir_from {
                Some(sid) => service
                    .get_session(sid)
                    .await
                    .ok()
                    .flatten()
                    .and_then(|s| s.working_directory)
                    .map(|d| opencrabs::utils::cwd::strip_verbatim(std::path::PathBuf::from(d))),
                None => None,
            };
            // The fallback is the same recovery-backed seed the global
            // bootstrap uses (#3460, #3304): a bundle launch lands the new chat
            // on the last real project, a terminal launch keeps its directory.
            // One decision point so the two call sites cannot drift.
            let working_directory = Some(match inherited {
                Some(dir) if std::path::Path::new(&dir).is_dir() => {
                    dir.to_string_lossy().to_string()
                }
                _ => seeded_launch_cwd(&service)
                    .await
                    .to_string_lossy()
                    .to_string(),
            });
            service
                .create_session_with_provider(
                    Some("New Chat".to_string()),
                    provider,
                    model,
                    working_directory,
                )
                .await
                .map(|s| s.id)
                .map_err(|e| format!("create session: {e}"))
        });
        match result {
            Ok(id) => {
                let _ = sink.send(TurnEvent::SessionCreated(id));
            }
            Err(e) => {
                let _ = sink.send(TurnEvent::SessionCreateFailed(e));
            }
        }
    });
    if let Err(e) = spawned {
        let _ = sink.send(TurnEvent::SessionCreateFailed(format!(
            "session thread spawn: {e}"
        )));
    }
}

/// Delete one conversation through the shared `SessionService`, on the same
/// 4 MB thread every DB path here uses.
///
/// `delete_session` is a SOFT delete: the row is archived, never dropped, so
/// the usage ledger keeps its history. The TUI's `d` key on the sessions list
/// calls exactly this.
/// Register the files a message carried against the session that carried
/// them, exactly what the TUI does before sending (`FileService::
/// get_or_create_file` in `tui/app/input.rs`). The message text already holds
/// the `<<IMG:>>` / `<<VID:>>` markers, so this is the bookkeeping half: the
/// file lands in the session's artifacts and the DB remembers it.
///
/// Fire and forget by design: a failure here must never hold up or fail the
/// turn, which is why it logs and returns. Runs on its own 4 MB thread for
/// the same reason every other DB path does.
pub fn spawn_track_files(db_path: PathBuf, session_id: Uuid, paths: Vec<PathBuf>) {
    if paths.is_empty() {
        return;
    }
    let spawned = spawn_worker("gui-file-track", move |runtime| {
        runtime.block_on(async move {
            let db = match Database::connect(&db_path).await {
                Ok(db) => db,
                Err(e) => {
                    crate::logging::error(&format!("file track db connect failed: {e:#}"));
                    return;
                }
            };
            let service =
                opencrabs::services::FileService::new(ServiceContext::new(db.pool().clone()));
            for path in paths {
                // The name in the log is the file's own: a failure has to
                // say which attachment did not get tracked.
                let name = path.display().to_string();
                if let Err(e) = service.get_or_create_file(session_id, path, None).await {
                    crate::logging::error(&format!("file track {name}: {e}"));
                }
            }
        });
    });
    if let Err(e) = spawned {
        crate::logging::error(&format!("file track thread spawn: {e}"));
    }
}

/// Clears the window's in-flight marker however the attempt ends (#3092).
///
/// Every early return in the thread below is a way for the clip to never
/// arrive, and a card left saying "speaking the reply" is worse than one that
/// said nothing at all. A `Drop` covers all of them, panics included, so the
/// clear is not something each new return has to remember.
struct VoiceReplyGuard {
    sink: EventSink,
    session: Uuid,
}

impl Drop for VoiceReplyGuard {
    fn drop(&mut self) {
        let _ = self.sink.send(TurnEvent::VoiceReplyDone {
            session: self.session,
        });
    }
}

/// Speak one answer back, for the turn that began as a recording (#3044).
///
/// The window's half of what every channel already does: a voice note is
/// answered with a voice note. `channels::voice::synthesize` is the same call
/// Telegram makes, so the reply sounds like a channel reply rather than a
/// second implementation of one, and it already returns OGG/Opus.
///
/// Off the UI thread for two reasons. Synthesis is a network round trip per
/// chunk and the window must not stall on it while the answer is already on
/// screen. And the marker has to reach the ROW, not just the card: the audio is
/// appended to the assistant message in the ledger, so every later read of the
/// conversation draws the clip and the row keeps it across restarts, exactly as
/// a channel reply does.
///
/// Silence is the normal failure: no TTS provider configured, or synthesis
/// failed. The turn already answered in text, so nothing here is allowed to
/// turn a spoken reply into an error the user has to read.
pub fn spawn_speak_reply(db_path: PathBuf, sink: EventSink, session_id: Uuid, text: String) {
    if text.trim().is_empty() {
        return;
    }
    // The job reports through `thread_sink`; the outer `sink` stays here for
    // the arm where the job never reached a worker (#3092).
    let thread_sink = sink.clone();
    let spawned = spawn_worker("gui-voice-reply", move |runtime| {
        let voice = Config::current().voice_config();
        if !voice.tts_enabled {
            // A recording is answered in text when speech output is off.
            // The mic works either way; this is the same switch that
            // decides whether a Telegram voice note gets a voice back.
            crate::logging::info("voice reply: tts disabled, answering in text only");
            return;
        }
        // The card already carries the whole report, so only the spoken
        // half is needed here. A model that skipped the block is still
        // read aloud, from the paragraph it led with: a voice turn gets a
        // voice back either way (#3092).
        let (answer, spoken) = opencrabs::channels::voice::spoken::split(&text);
        let speech = match spoken {
            Some(spoken) => spoken,
            None => {
                crate::logging::warn("voice reply: no spoken block, reading the first paragraph");
                opencrabs::channels::voice::spoken::first_paragraph(&answer)
            }
        };
        // The card is told the clip is coming before the first chunk goes
        // out (#3092). Synthesis is a network round trip per chunk, and the
        // window has nothing else to paint in the meantime.
        let _ = thread_sink.send(TurnEvent::VoiceReplyPending {
            session: session_id,
        });
        let _cleared = VoiceReplyGuard {
            sink: thread_sink.clone(),
            session: session_id,
        };
        let audio = match runtime
            .block_on(async { opencrabs::channels::voice::synthesize(&speech, &voice).await })
        {
            Ok(bytes) => bytes,
            Err(e) => {
                let detail = format!("{e:#}");
                crate::logging::error(&format!("voice reply synthesis: {detail}"));
                let text = opencrabs::channels::voice::format_tts_runtime_error(&detail);
                let _ = thread_sink.send(TurnEvent::VoiceReplyFailed {
                    session: session_id,
                    text,
                });
                return;
            }
        };
        let path = match crate::voice_input::save_reply_audio(&audio, Some(session_id)) {
            Ok(path) => path,
            Err(e) => {
                let detail = format!("Could not save the generated voice reply: {e:#}");
                crate::logging::error(&detail);
                let _ = thread_sink.send(TurnEvent::VoiceReplyFailed {
                    session: session_id,
                    text: opencrabs::channels::voice::format_tts_runtime_error(&detail),
                });
                return;
            }
        };
        runtime.block_on(async move {
            let db = match Database::connect(&db_path).await {
                Ok(db) => db,
                Err(e) => {
                    let detail = format!("Could not connect to the message store for the voice reply: {e:#}");
                    crate::logging::error(&detail);
                    let _ = thread_sink.send(TurnEvent::VoiceReplyFailed {
                        session: session_id,
                        text: opencrabs::channels::voice::format_tts_runtime_error(&detail),
                    });
                    return;
                }
            };
            let repo = opencrabs::db::repository::MessageRepository::new(db.pool().clone());
            // The row this turn wrote. It settles just before this thread
            // starts, so the last assistant row in the session is the
            // answer being spoken.
            let row = match repo.get_last_assistant_message(session_id).await {
                Ok(row) => row,
                Err(e) => {
                    let detail = format!("Could not locate the assistant reply for its voice clip: {e:#}");
                    crate::logging::error(&detail);
                    let _ = thread_sink.send(TurnEvent::VoiceReplyFailed {
                        session: session_id,
                        text: opencrabs::channels::voice::format_tts_runtime_error(&detail),
                    });
                    return;
                }
            };
            let Some(row) = row else {
                let detail = "The assistant reply was not found in the message store, so its voice clip could not be attached.";
                crate::logging::error(detail);
                let _ = thread_sink.send(TurnEvent::VoiceReplyFailed {
                    session: session_id,
                    text: opencrabs::channels::voice::format_tts_runtime_error(detail),
                });
                return;
            };
            let marker = format!("\n\n<<AUD:{}>>", path.display());
            if let Err(e) = repo.append_content(row.id, &marker).await {
                let detail = format!("Could not attach the generated voice clip to the assistant reply: {e:#}");
                crate::logging::error(&detail);
                let _ = thread_sink.send(TurnEvent::VoiceReplyFailed {
                    session: session_id,
                    text: opencrabs::channels::voice::format_tts_runtime_error(&detail),
                });
                return;
            }
            crate::logging::info(&format!(
                "voice reply: {} bytes spoken into {}",
                audio.len(),
                path.display()
            ));
            let _ = thread_sink.send(TurnEvent::VoiceReplySaved {
                session: session_id,
                // The thread is done with it: the marker above is the last
                // read of the file, so the event takes ownership instead of
                // leaving a clone to be dropped (#3092).
                path,
            });
        });
    });
    if let Err(e) = spawned {
        // The job never reached a worker, so the guard that clears the card
        // never existed. Clear it here or the card says "speaking the reply"
        // for the rest of the session (#3092).
        let detail = format!("Could not start voice reply synthesis: {e}");
        crate::logging::error(&detail);
        let _ = sink.send(TurnEvent::VoiceReplyFailed {
            session: session_id,
            text: opencrabs::channels::voice::format_tts_runtime_error(&detail),
        });
    }
}

/// One row of the ctrl+g files browser: the tracked path plus its size. The
/// library's row (#3367), so the host's `session/files` and this window's
/// own listing are one type and one reader.
pub type SessionFile = opencrabs::services::session_files::TrackedFile;

/// The conversation's tracked files on the crab on screen, the fetch behind
/// ctrl+g and the rail's Files card (#3367): this machine's ledger for this
/// crab, the host's `session/files` for a paired one, both through
/// `CrabSource::session_files`. It runs on the crab switch's own 4 MB thread,
/// because gpui's workers are dispatch-queue threads with tiny stacks and the
/// ledger needs a Tokio reactor. A host's refusal comes back as a sentence.
pub async fn load_files(crab: CrabSource, session_id: Uuid) -> Result<Vec<SessionFile>, String> {
    crab.run("gui-file-list", move |crab| async move {
        crab.session_files(session_id).await
    })
    .await
    .map_err(|e| opencrabs::ui_core::crab_source::refusal_line("files", &e))
}

/// Delete a session on the crab the window holds, through the switch
/// (#3245): `SessionService::delete_session` here, `session/delete` on a
/// paired crab.
pub fn spawn_delete_session(crab: CrabSource, session_id: Uuid, sink: EventSink) {
    let thread_sink = sink.clone();
    let spawned = spawn_worker("gui-session-delete", move |runtime| {
        let sink = thread_sink;
        let call = crab.delete_session(session_id);
        // This machine's ledger runs on the worker's runtime, as it always
        // did, and a failure keeps the classified notice (#3271); a paired
        // crab's call runs on the remote client's shared runtime, which owns
        // the connection pool.
        let result = match &crab {
            CrabSource::Local(local) => runtime
                .block_on(call)
                .map_err(|e| db_failure_notice(&e, &local.db_path)),
            CrabSource::Remote(_) => crab
                .block_on(call)
                .map_err(|e| format!("delete session: {e:#}")),
        };
        match result {
            Ok(()) => {
                let _ = sink.send(TurnEvent::SessionDeleted(session_id));
            }
            Err(e) => {
                let _ = sink.send(TurnEvent::SessionDeleteFailed(e));
            }
        }
    });
    if let Err(e) = spawned {
        let _ = sink.send(TurnEvent::SessionDeleteFailed(format!(
            "session delete thread spawn: {e}"
        )));
    }
}

/// Resolve a conversation's plan-file path off the UI thread. The lookup
/// reads the DB through the pool, and deadpool demands a Tokio reactor: the
/// gpui executor has none, so the first render that ran this inline killed
/// the window six seconds after launch (gate smoke, 2026-10-31). Same shape
/// as every other bridge call: 4 MB thread, own current-thread runtime,
/// result back over the event channel.
pub fn spawn_plan_path(db_path: std::path::PathBuf, session_id: Uuid, sink: EventSink) {
    let thread_sink = sink.clone();
    let spawned = spawn_worker("gui-plan-path", move |runtime| {
        let sink = thread_sink;
        // Reproduce `plan_json_path`'s resolution: the project dir when
        // the session is bound, the profile `session/` fallback when it
        // is not (or the DB is unreachable). Never the global pool.
        let dir = runtime
            .block_on(async move {
                match Database::connect(&db_path).await {
                    Ok(db) => {
                        opencrabs::utils::plan_files::project_session_dir(session_id, db.pool())
                            .await
                    }
                    Err(e) => {
                        crate::logging::error(&format!("plan path db: {e}"));
                        None
                    }
                }
            })
            .unwrap_or_else(|| opencrabs::config::opencrabs_home().join("session"));
        let path = dir.join(format!(".opencrabs_plan_{session_id}.json"));
        let _ = sink.send(TurnEvent::PlanPath {
            session: session_id,
            path: Some(path),
        });
    });
    if spawned.is_err() {
        let _ = sink.send(TurnEvent::PlanPath {
            session: session_id,
            path: None,
        });
    }
}

/// Race a turn against its stop token (#2657).
///
/// The service reads the token cooperatively: at tool-iteration boundaries,
/// and once a streaming call has returned. Inside one long provider stream
/// neither checkpoint runs, so a stop was invisible until the answer finished
/// (`turn cancelled by Esc`, then `turn done` tens of seconds later). Racing
/// the whole turn is the window's equivalent of the terminal's
/// `handle.abort()`: when the token fires the future is dropped where it
/// stands, which runs the service's own drop guards and keeps the text it
/// already streamed.
///
/// Biased on the token, so a stop that lands in the same poll as the answer
/// wins. The user asked for the turn to be gone; painting an answer over their
/// cancellation is what makes a stop look like it did nothing.
///
/// `None` means the stop fired and the turn was dropped. `Some(output)` is the
/// turn's own result, untouched.
pub async fn race_turn<F>(
    turn: F,
    cancel: &tokio_util::sync::CancellationToken,
) -> Option<F::Output>
where
    F: std::future::Future,
{
    tokio::pin!(turn);
    tokio::select! {
        biased;
        _ = cancel.cancelled() => None,
        output = &mut turn => Some(output),
    }
}

/// Cut the trailing unanswered pair before a resend duplicates it (#2697).
///
/// A turn writes its `user` row and an empty `assistant` placeholder at the
/// moment it starts, before the provider is asked. A stop that lands after the
/// first token cannot hand the text back (the `untouched()` hand-back only
/// covers a stop that beat the token), so that pair stays behind with no
/// answer, and sending the same text again appended a second copy of it.
///
/// The pair is cut only when it is provably leftover: the newest row is an
/// `assistant` row whose content is still empty, and the row before it is a
/// `user` row carrying exactly the outgoing text. Anything else ends the walk.
/// A real answer, a turn that ran a tool (tool activity lives on the assistant
/// row, so an empty one answered nothing), and a different question are
/// history, and history is never touched.
async fn drop_unanswered_duplicate(
    messages: &opencrabs::services::MessageService,
    session_id: Uuid,
    outgoing: &str,
) {
    let rows = match messages
        .list_recent_messages_for_session(session_id, 2)
        .await
    {
        Ok(rows) => rows,
        Err(e) => {
            crate::logging::error(&format!("gui dedup read: {e}"));
            return;
        }
    };
    let Some(placeholder) = rows.last() else {
        return;
    };
    if placeholder.role != "assistant" || !placeholder.content.trim().is_empty() {
        return;
    }
    let Some(question) = rows.get(rows.len().saturating_sub(2)) else {
        return;
    };
    if question.role != "user" {
        return;
    }
    // The ledger keeps the redacted form of the text the turn was given.
    let stored = opencrabs::utils::sanitize::redact_secrets(outgoing);
    if question.content.trim() != stored.trim() {
        return;
    }
    for row in [question, placeholder] {
        if let Err(e) = messages.delete_message(row.id).await {
            crate::logging::error(&format!("gui dedup delete: {e}"));
            return;
        }
    }
    crate::logging::info(&format!(
        "gui dedup: dropped the unanswered pair a resend would have duplicated \
         (session {session_id})"
    ));
}

/// Run one turn on a 4 MB thread: the TUI's `send_message_with_tools_and_mode`
/// call with the queue-completion handshake the TUI does around it.
///
/// The progress forwarder (`install_progress_forwarder`) already streams
/// events to `sink`; this thread only delivers the terminal event.
///
/// `display` is the row the user should read for this turn: the receipt of a
/// command, or a channel's clean rendering of a wrapped message. The model
/// always receives `content`; history gets `display` when one is supplied
/// (#2756). Callers with nothing to hide pass `None` and history keeps the
/// text that was sent.
pub fn spawn_turn(
    service: Arc<AgentService>,
    session_id: Uuid,
    content: String,
    display: Option<String>,
    // Whether this turn's input was a recording (#3096): the flag rides the
    // turn, so nothing keyed by session can outlive it.
    voice: bool,
    sink: EventSink,
    cancel: tokio_util::sync::CancellationToken,
) {
    let thread_sink = sink.clone();
    let spawned = spawn_worker("gui-agent-turn", move |runtime| {
        let sink = thread_sink;
        runtime.block_on(async move {
            // Before the turn writes its rows: a resend of the text an
            // unanswered turn left behind must not stack a second copy of
            // it in history (#2697).
            // Compare against the row history will actually hold, which is
            // the display line when a turn hides its prompt (#2756).
            let persisted = display.as_deref().unwrap_or(&content);
            let messages = opencrabs::services::MessageService::new(service.context().clone());
            drop_unanswered_duplicate(&messages, session_id, persisted).await;
            let turn = service.send_message_with_tools_and_display(
                session_id,
                content,
                display,
                None,
                Some(cancel.clone()),
                None,
                None,
                "tui",
                None,
                None,
            );
            // A cooperative token only lands where the service looks for
            // it, and inside one provider stream it never looks (#2657).
            let Some(outcome) = race_turn(turn, &cancel).await else {
                let _ = sink.send(TurnEvent::Cancelled {
                    session: session_id,
                });
                return;
            };
            match outcome {
                Ok(response) => {
                    // A text turn never carries a spoken block (#3096). The
                    // model is told to write one only when the message
                    // begins with the voice note, and a model that drifts
                    // must not print it into the card or hand it to any
                    // later reader. Stripped here, before the settle draws
                    // the answer and before anything can speak it.
                    let content = if voice {
                        response.content
                    } else {
                        opencrabs::channels::voice::spoken::visible(&response.content)
                    };
                    let _ = sink.send(TurnEvent::Done {
                        session: session_id,
                        content,
                        context_tokens: response.context_tokens,
                        tokens_per_second: response.tokens_per_second,
                        voice,
                    });
                }
                Err(e) => {
                    let msg = opencrabs::brain::agent::format_user_error(&e);
                    let _ = sink.send(TurnEvent::Failed {
                        session: session_id,
                        text: msg,
                    });
                }
            }
        });
    });
    if let Err(e) = spawned {
        let _ = sink.send(TurnEvent::Failed {
            session: session_id,
            text: format!("turn thread spawn: {e}"),
        });
    }
}

/// Re-run one interrupted turn on a 4 MB thread (#2627).
///
/// `resume_interrupted_turn`, not `send_message_with_tools_and_mode`: a resume
/// is a one-shot recovery and must never re-track itself. If this turn is
/// interrupted too (a stop, another crash) the session has already been
/// cleared from `pending_requests`, so it cannot resume forever (#729).
fn spawn_resume(
    service: Arc<AgentService>,
    session_id: Uuid,
    content: String,
    sink: EventSink,
    cancel: tokio_util::sync::CancellationToken,
    pending: Arc<std::sync::atomic::AtomicUsize>,
) {
    let thread_sink = sink.clone();
    let thread_pending = pending.clone();
    let spawned = spawn_worker("gui-agent-resume", move |runtime| {
        let sink = thread_sink;
        let turn_sink = sink.clone();
        runtime.block_on(async move {
            let turn = service.resume_interrupted_turn(
                session_id,
                content,
                None,
                Some(cancel.clone()),
                None,
                None,
                "tui",
                None,
            );
            // A resumed turn is a turn: the same stop applies, and the
            // same cooperative gap (#2657).
            let Some(outcome) = race_turn(turn, &cancel).await else {
                // It answered nobody, so it is not a delivered resume; the
                // summary must not claim otherwise.
                opencrabs::brain::agent::service::boot_report::record_failed();
                let _ = turn_sink.send(TurnEvent::Cancelled {
                    session: session_id,
                });
                return;
            };
            match outcome {
                Ok(response) => {
                    opencrabs::brain::agent::service::boot_report::record_delivered();
                    let _ = turn_sink.send(TurnEvent::Done {
                        session: session_id,
                        content: response.content,
                        context_tokens: response.context_tokens,
                        tokens_per_second: response.tokens_per_second,
                        // A resumed turn re-runs a prompt parked by a dead
                        // process, and that prompt is the words only: the
                        // recording it came from is not in hand here. It
                        // answers in text rather than guessing at speech
                        // (#3096).
                        voice: false,
                    });
                }
                Err(e) => {
                    opencrabs::brain::agent::service::boot_report::record_failed();
                    let msg = opencrabs::brain::agent::format_user_error(&e);
                    let _ = turn_sink.send(TurnEvent::Failed {
                        session: session_id,
                        text: msg,
                    });
                }
            }
        });
        finish_boot_resume(&thread_pending, &sink);
    });
    if let Err(e) = spawned {
        // A worker that never took the job must still resolve the boot line, or
        // the summary is never emitted at all.
        crate::logging::error(&format!("resume thread spawn failed: {e}"));
        let _ = sink.send(TurnEvent::Failed {
            session: session_id,
            text: format!("resume runtime: {e}"),
        });
        finish_boot_resume(&pending, &sink);
    }
}

/// Resolve the boot accounting once the last dispatched resume is done.
///
/// The summary is only worth reading after every resume has answered, because
/// that is when `delivered` and `failed` are final. Emitting it at dispatch
/// time would print a row of zeros and look like nothing came back.
fn finish_boot_resume(pending: &std::sync::atomic::AtomicUsize, sink: &EventSink) {
    use std::sync::atomic::Ordering;
    if pending.fetch_sub(1, Ordering::AcqRel) != 1 {
        return;
    }
    // Reached only when at least one resume was dispatched, so the line always
    // names work that came back and is worth putting on screen.
    let line = opencrabs::brain::agent::service::boot_report::summary_line();
    crate::logging::info(&line);
    let _ = sink.send(TurnEvent::CommandReply {
        session: None,
        text: line,
    });
}

/// The eight characters of a session id a person could match against a search,
/// taken by iterator rather than by slicing a `str` at a byte offset: the site
/// is new code, and the byte-slice ratchet counts any new slice, so taking the
/// characters says out loud what a slice only assumes about the formatter.
fn short_session(id: Uuid) -> String {
    id.simple().to_string().chars().take(8).collect()
}

/// Resume the turns the last process died in the middle of (#2627).
///
/// The window has written `pending_requests` on every turn since it gained
/// tools: `spawn_turn` goes through the same tracked path the terminal uses.
/// Nothing ever read the table back, so closing or killing the window mid-tool
/// lost the work while the TUI picked the same rows up on its next launch.
///
/// This is that read: the ledger is scanned once at boot, cleared before any
/// resume starts (a crash mid-resume must not replay the same session on the
/// next launch), and each distinct session is re-run from the message the row
/// carries. A `system` row is a push turn killed mid-tool: replaying the LLM
/// turn could double-execute the side effect, so it is re-delivered through the
/// wake path instead, exactly as the terminal does (#12).
pub fn spawn_boot_resume(service: Arc<AgentService>, pool: opencrabs::db::Pool, sink: EventSink) {
    let spawned = spawn_worker("gui-boot-resume", move |runtime| {
        runtime.block_on(boot_resume(service, pool, sink));
    });
    if let Err(e) = spawned {
        crate::logging::error(&format!("boot resume thread spawn: {e}"));
    }
}

/// A user turn a previous process died inside, and where it came from.
///
/// The channel is part of the work, not decoration (#3025). A row written by a
/// Telegram turn names a chat, and its answer belongs there. Dropping the
/// channel here is what made the window resume every row into itself, with
/// `"tui"` hardcoded, and post the reply nowhere.
#[derive(Debug, Clone, PartialEq, Eq)]
struct BootResume {
    session: Uuid,
    /// The request text the row carried. Not replayed as the prompt: it is
    /// what the summary and the tests read, while the turn continues from the
    /// session's own context.
    message: String,
    /// `"tui"` for a window-local turn, otherwise the channel that asked
    /// (`telegram`, `discord`, `slack`, `whatsapp`).
    channel: String,
}

/// What a boot scan found, already split into the work it implies.
#[derive(Debug, Default, PartialEq, Eq)]
struct BootPlan {
    /// Every session a surviving row names, duplicates included: the summary
    /// counts rows, because that is what the previous process lost track of.
    interrupted: Vec<Uuid>,
    /// Sessions to re-run from the message their row carries.
    resumes: Vec<BootResume>,
    /// Sessions whose push has to be re-delivered instead of replayed (#12).
    pushes: Vec<(Uuid, String)>,
}

/// Split the surviving rows into the work boot will do, one entry per session.
///
/// Pure and separate on purpose: this is the whole decision, and it can be
/// checked without a database, a provider or a window. The ledger may hold
/// several rows for one session (a retried turn, a push that landed inside a
/// turn), and replaying one session per row would run the same turn two or
/// three times. Rows arrive oldest first, so the FIRST one for a session wins:
/// it is the turn that was actually running when the process died.
fn boot_plan(requests: &[opencrabs::db::PendingRequest]) -> BootPlan {
    let mut plan = BootPlan::default();
    let mut seen: std::collections::HashSet<Uuid> = std::collections::HashSet::new();
    for req in requests {
        let Ok(session_id) = Uuid::parse_str(&req.session_id) else {
            // An unusable id names no session, so it is skipped rather than
            // guessed at.
            continue;
        };
        plan.interrupted.push(session_id);
        if !seen.insert(session_id) {
            continue;
        }
        if req.origin == "system" {
            plan.pushes.push((session_id, req.user_message.clone()));
        } else {
            plan.resumes.push(BootResume {
                session: session_id,
                message: req.user_message.clone(),
                channel: req.channel.clone(),
            });
        }
    }
    plan
}

/// The newest question the ledger holds for a session, marker and all (#3092).
///
/// A resumed turn's parked prompt is what was sent, and a voice turn's prompt is
/// the transcript with the note in front of it: no marker, so a card drawing it
/// showed `[voice note]` and no player. The row written before the process died
/// carries both halves, so the card draws that instead.
///
/// `None` when the read fails or the session holds no question yet, which leaves
/// the parked prompt as the only thing left to draw.
async fn ledger_question(
    messages: &opencrabs::db::repository::MessageRepository,
    session: Uuid,
) -> Option<String> {
    let rows = messages.find_recent_by_session(session, 16).await.ok()?;
    rows.into_iter()
        .rev()
        // Compaction markers are user-role rows the model needs, not questions
        // a reader asked. After a delta compaction the newest user row IS the
        // marker, so a blind walk-back seeded the resumed card with the whole
        // summary and painted it on the live bubble after a restart
        // (2026-11-26 GUI leak, session 00d3619d). Skip them, and the internal
        // system seeds with them, so the card draws the last question a human
        // actually asked.
        .find(|row| {
            row.role == "user"
                && !row.content.starts_with(opencrabs::utils::COMPACTION_BANNER)
                && !opencrabs::utils::is_internal_system_message(&row.content)
        })
        .map(|row| row.content)
}

/// The scan half of [`spawn_boot_resume`], on the caller's runtime.
async fn boot_resume(service: Arc<AgentService>, pool: opencrabs::db::Pool, sink: EventSink) {
    use opencrabs::brain::agent::service::boot_report;
    use opencrabs::brain::agent::service::restart_recovery;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let pending_repo = opencrabs::db::PendingRequestRepository::new(pool.clone());
    // A table that cannot take a row means nothing in this run survives the
    // next restart, and an empty scan is then blindness, not health (#1401).
    if let Err(e) = pending_repo.probe().await {
        crate::logging::warn(&format!(
            "restart recovery DISABLED for this run: {e:#}. Interrupted turns will not be resumed after the next restart."
        ));
        boot_report::record_tracking_disabled(format!("{e:#}"));
        return;
    }
    let requests = match pending_repo.get_interrupted().await {
        Ok(requests) => requests,
        Err(e) => {
            crate::logging::error(&format!("boot resume: pending scan failed: {e:#}"));
            return;
        }
    };
    if requests.is_empty() {
        crate::logging::info(&boot_report::summary_line());
        return;
    }
    // Cleared before the first resume runs: these rows are about to be worked
    // off, and a crash in the middle must not queue them again forever (#729).
    if let Err(e) = pending_repo.clear_all().await {
        crate::logging::warn(&format!("boot resume: clearing the ledger failed: {e:#}"));
    }

    let messages = opencrabs::db::repository::MessageRepository::new(pool.clone());
    let sessions = opencrabs::db::SessionRepository::new(pool);
    // What the scan decided, decided once and testable on its own: the async
    // half below only carries it out.
    let plan = boot_plan(&requests);
    for session_id in &plan.interrupted {
        boot_report::record_interrupted(*session_id);
    }
    let pending = Arc::new(AtomicUsize::new(0));
    for (session_id, message) in plan.pushes {
        // A push turn killed mid-tool: re-deliver the push, never replay the
        // tool call it was inside (#12). The window's local route claims it,
        // so it lands as a completion rather than waiting for a channel.
        opencrabs::brain::agent::service::restart_recovery::deliver_or_park(
            session_id,
            QueuedUserMessage {
                context_text: message,
                display_text: format!(
                    "⚠️ A push-initiated turn was interrupted by a restart, re-delivering it (session {})",
                    short_session(session_id)
                ),
                origin: opencrabs::brain::agent::PushOrigin::Recovery,
                bg_meta: None,
            },
        );
    }
    for resume in plan.resumes {
        let BootResume {
            session: session_id,
            message: user_message,
            channel,
        } = resume;
        boot_report::record_resumed(session_id);
        // A channel row belongs to its chat, and this window cannot post there
        // (#3025). Hand it to the channel that owns the session and let its own
        // route run the turn: the parked prompt leaves when Telegram restores
        // its session routes at connect (#1224), so the answer streams into the
        // topic that asked instead of landing in the window.
        //
        // Resuming it locally, which is what this loop used to do for every
        // row, generated the answer, wrote it to the session ledger and sent
        // nothing: the chat that asked stayed empty while the window's copy
        // looked delivered.
        if channel != "tui" {
            // The revive runs without passing through the ingress handler that
            // claims a session, so a completion produced during this window has
            // to park for its channel rather than fall back to this window
            // (#1206). The channel's claim clears it.
            restart_recovery::expect_channel_route(session_id);
            let claimed = restart_recovery::deliver_or_park(
                session_id,
                QueuedUserMessage {
                    // Same wording as the terminal (#2627): the turn continues
                    // from the context already in the session, so replaying the
                    // row's request would run it twice.
                    context_text: restart_recovery::CONTINUATION_PROMPT.to_string(),
                    display_text: format!(
                        "🔁 Restart recovery: continuing session {}'s interrupted {channel} turn. The answer will land in that chat.",
                        short_session(session_id)
                    ),
                    origin: opencrabs::brain::agent::PushOrigin::Recovery,
                    bg_meta: None,
                },
            );
            // The ledger counts what THIS surface delivered (#1952), and this
            // surface delivered nothing: the channel owns the answer now. A row
            // still waiting for its claim is parked by definition; a row a live
            // route took is just as much the channel's, so both read parked
            // here. Saying "delivered" for a turn that has not answered yet is
            // the accounting bug #1952 was filed for.
            boot_report::record_parked();
            crate::logging::info(&format!(
                "boot resume: session {} came from {channel}; {}",
                short_session(session_id),
                if claimed {
                    "its live route took the continuation"
                } else {
                    "parked until that channel claims it"
                }
            ));
            continue;
        }
        // The session's own working directory, restored per session and never
        // through the global, so two resumes in different repos cannot clobber
        // each other (#703, #2007).
        if let Ok(Some(session)) = sessions.find_by_id(session_id).await
            && let Some(dir) = session.working_directory.as_deref()
        {
            let path = PathBuf::from(dir);
            if path.is_dir() {
                service.set_session_only_working_directory(session_id, path);
            }
        }
        // The card draws the question the ledger holds, not the parked prompt
        // (#3092). A voice turn's prompt is the transcript with the note in
        // front of it and no marker, so drawing it put `[voice note]` on the
        // card and left the clip with no player. The row written before the
        // process died carries both halves: the note the model needs and the
        // marker the player reads.
        let user_message = match ledger_question(&messages, session_id).await {
            Some(question) => question,
            None => user_message,
        };
        let cancel = tokio_util::sync::CancellationToken::new();
        // The card first: the window has to know this conversation is busy
        // before the first chunk arrives, or the turn paints into a window
        // that believes it is idle.
        let _ = sink.send(TurnEvent::TurnResumed {
            session: session_id,
            user_message: user_message.clone(),
            cancel: cancel.clone(),
        });
        pending.fetch_add(1, Ordering::AcqRel);
        // The continuation prompt, not the row's own text: the turn picks up
        // from the context already in the session, and replaying the request
        // would run it twice (#2627, same rule as the terminal at
        // `resume_delivery.rs`).
        spawn_resume(
            service.clone(),
            session_id,
            opencrabs::brain::agent::service::restart_recovery::CONTINUATION_PROMPT.to_string(),
            sink.clone(),
            cancel,
            pending.clone(),
        );
    }
    if pending.load(Ordering::Acquire) == 0 {
        // Nothing was dispatched on this window's own threads: only push rows
        // were found, every user row came from a channel and was handed to it,
        // or the ids were unusable. Nothing will ever call the completion, so
        // the summary goes out here, with the parked count naming the turns the
        // channels now own.
        let line = boot_report::summary_line();
        crate::logging::info(&line);
        let _ = sink.send(TurnEvent::CommandReply {
            session: None,
            text: line,
        });
    }
}

/// The service-global progress forwarder: every `(session, event)` pair
/// lands in `sink` for the UI to drain. Installed on the builder inside
/// `build` (the builder consumes self, so there is no post-hoc setter).
fn install_progress_forwarder(sink: &EventSink) -> ProgressCallback {
    let sink = sink.clone();
    Arc::new(move |session, event| {
        let _ = sink.send(TurnEvent::ProgressFor(
            session,
            event,
            std::time::Instant::now(),
        ));
    })
}

/// The window's completion sink: a finished background task becomes a
/// [`TurnEvent::BackgroundTaskDone`], so the open conversation resumes with the
/// result instead of going quiet while the work it started still runs.
///
/// A failed send is logged, never dropped: a silently discarded completion is
/// exactly what made this class of loss invisible on the TUI (#1206).
fn install_enqueue_forwarder(sink: &EventSink) -> MessageEnqueueCallback {
    let sink = sink.clone();
    Arc::new(move |session_id, msg| {
        if let Err(e) = sink.send(TurnEvent::BackgroundTaskDone {
            session_id,
            context_text: msg.context_text,
            display_text: msg.display_text,
        }) {
            tracing::error!(
                target: "background_task",
                "Could not hand session {session_id}'s completion to the GUI: {e}"
            );
        }
    })
}

/// Drain helper for the UI tick: take every event currently queued.
pub fn drain(rx: &Receiver<TurnEvent>) -> Vec<TurnEvent> {
    let mut out = Vec::new();
    loop {
        match rx.try_recv() {
            Ok(ev) => out.push(ev),
            Err(TryRecvError::Empty) => break,
            Err(TryRecvError::Disconnected) => break,
        }
    }
    out
}

/// The poll cadence for the UI tick. 50 ms is below human perception for
/// streaming text and cheap when idle.
pub const POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Messages the user typed while a turn ran, keyed by session. The agent takes
/// them between tool calls, the way the terminal does, so a queued message
/// reaches the running turn instead of waiting for it to end (#2441).
static QUEUE: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<Uuid, Vec<QueuedUserMessage>>>,
> = std::sync::OnceLock::new();

// A process-wide "composer session" used to live here, so Up could recall a
// queued message without the editor knowing its session (#2441). It is gone
// (#2909): one global let a recall in one pane take another conversation's
// queue whenever the caret, a closed pane or a session switch left it naming a
// different chat from the field being typed in. Each composer carries its own
// session now and asks `queue_recall_take` for that one by id.

fn queue() -> std::sync::MutexGuard<'static, std::collections::HashMap<Uuid, Vec<QueuedUserMessage>>>
{
    QUEUE
        .get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Queue a message the user typed while `session_id` is busy.
pub fn queue_push(session_id: Uuid, msg: QueuedUserMessage) {
    let waiting = {
        let mut map = queue();
        let entry = map.entry(session_id).or_default();
        entry.push(msg);
        entry.len()
    };
    // A live repro of a stuck queue reads from the log: every push names its
    // session and the count waiting after it (#2695).
    crate::logging::info(&format!(
        "queue push: session {session_id}, {waiting} waiting"
    ));
}

/// What is waiting for `session_id`, oldest first. The strip shows these.
pub fn queue_snapshot(session_id: Uuid) -> Vec<QueuedUserMessage> {
    queue().get(&session_id).cloned().unwrap_or_default()
}

/// Take everything waiting for `session_id`, so it is sent once. A message a
/// composer has pulled out to edit is no longer in the queue (#2637), so the
/// drain can never send a recall behind the user's back.
pub fn queue_take(session_id: Uuid) -> Vec<QueuedUserMessage> {
    let taken = queue().remove(&session_id).unwrap_or_default();
    // The other half of the flush receipt: what left the queue, and how much
    // of it, so a stuck-queue repro can pair every push with its take (#2695).
    // Empty takes stay silent: the tool-boundary drain asks on every round.
    if !taken.is_empty() {
        crate::logging::info(&format!(
            "queue take: session {session_id}, {} taken",
            taken.len()
        ));
    }
    taken
}

/// The whole queue waiting for the composer's session, taken out in one call,
/// oldest first.
///
/// Up used to walk the queue one message per press, newest first (#2629), and
/// each step took its message so the drain could not send the original while
/// the user edited a copy (#2637). Three queued messages were three separate
/// edits; the owner asked for all of them at once (#2696). One take now yields
/// the entire queue in the order it was written, and what the composer holds
/// stays out of the queue until it is sent.
pub fn queue_recall_take(session: Option<Uuid>) -> Option<(Uuid, Vec<QueuedUserMessage>)> {
    // The composer's OWN session (#2909). This used to read a process-wide
    // "composer session" that the window rewrote on every focus change, so a
    // caret that had moved, or a pane that had been closed while its id stayed
    // cached, took a different conversation's queued messages into this field.
    // A field with no session recalls nothing.
    let session = session?;
    // `queue_take` is the same take-all the Esc flush uses, so a recall and a
    // flush can never disagree about what is still waiting, and the take
    // leaves one receipt in the GUI log (#2695).
    let taken = queue_take(session);
    if taken.is_empty() {
        return None;
    }
    Some((session, taken))
}

/// Put the messages a recall took for editing back where they waited, oldest
/// first. Abandoning a recall returns every original untouched, so nothing that
/// was queued is lost by looking at it (#2637).
pub fn queue_recall_return(session_id: Uuid, msg: QueuedUserMessage) {
    queue_push(session_id, msg);
}

/// The follow-up options `suggest_options` offered, keyed by session (#2708).
///
/// In memory only, and that is correct rather than a gap: the tool's labels
/// never reach the ledger (`suggest_options` answers with "Surfaced N
/// follow-up suggestion(s)." and nothing else), so there is no stored copy to
/// restore. The map lives as long as the process, which is the same lifetime
/// the terminal gives its own follow-up list. Do not add a "restore on reload"
/// path: there is nothing to restore from.
static SUGGESTIONS: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<Uuid, Vec<SuggestionItem>>>,
> = std::sync::OnceLock::new();

fn suggestions()
-> std::sync::MutexGuard<'static, std::collections::HashMap<Uuid, Vec<SuggestionItem>>> {
    SUGGESTIONS
        .get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Replace what `session_id` is offering. The newest offer wins: the tool runs
/// at most once per turn, so an older strip is stale by definition. An empty
/// list is a clear, which keeps one call able to do both.
pub fn set_options(session_id: Uuid, items: Vec<SuggestionItem>) {
    let count = items.len();
    {
        let mut map = suggestions();
        if items.is_empty() {
            map.remove(&session_id);
        } else {
            map.insert(session_id, items);
        }
    }
    // The GUI log is the only place a dropped offer can be seen, since the
    // buttons are never persisted (#2708).
    crate::logging::info(&format!(
        "suggest options: session {session_id}, {count} offered"
    ));
}

/// What `session_id` is offering, so its strip can draw it.
pub fn options_snapshot(session_id: Uuid) -> Vec<SuggestionItem> {
    suggestions().get(&session_id).cloned().unwrap_or_default()
}

/// Take the offer off `session_id`. A pick, a send, a stop and a session
/// switch all end it: the buttons belonged to the turn that made them.
pub fn options_take(session_id: Uuid) -> Vec<SuggestionItem> {
    suggestions().remove(&session_id).unwrap_or_default()
}

/// The agent's between-tool-calls hook: everything queued for the session,
/// joined into one message. The agent calls it after each tool round.
fn queue_drain_callback() -> opencrabs::brain::agent::service::MessageQueueCallback {
    Arc::new(|session_id| Box::pin(async move { QueuedUserMessage::join(&queue_take(session_id)) }))
}

/// A message queued while a turn runs: the TUI's exact type, joined and
/// submitted when the current turn completes.
pub type PendingMessage = QueuedUserMessage;

/// Switch the model behind the live service on a big-stack worker.
///
/// `direct_model_switch` is the terminal's own path: it reloads the config,
/// recreates the provider and pins the pair on the session row, so the window
/// cannot drift from what the terminal would have done with the same line. It
/// never writes the config: a switch reads the saved catalogue, which the
/// wizard's save and the picker's fetch keep (#3353). It can do network work
/// (a handshake per candidate), which is why it never runs on the UI thread
/// and never on a gpui worker (tiny stacks, #2299).
pub fn spawn_switch_model(
    service: Arc<AgentService>,
    session_id: Uuid,
    pair: String,
    sink: EventSink,
) {
    let error_sink = sink.clone();
    let spawned = spawn_worker("gui-model-switch", move |runtime| {
        let line = runtime.block_on(opencrabs::channels::commands::direct_model_switch(
            &service, session_id, &pair,
        ));
        let _ = sink.send(TurnEvent::ModelSwitched {
            session: session_id,
            line,
        });
    });
    if let Err(e) = spawned {
        let _ = error_sink.send(TurnEvent::ModelSwitchFailed {
            session: session_id,
            error: format!("switch thread: {e}"),
        });
    }
}

/// Count what a scope-all pick would change, so the window can ask before it
/// writes (#3035).
///
/// Same worker shape as `spawn_switch_model`: the count is a database read,
/// so it runs on its own thread with its own runtime and answers over the
/// event sink. Nothing is written here; the switch itself still goes through
/// `direct_model_switch`, which owns the bulk write and its receipt.
pub fn spawn_scope_count(
    service: Arc<AgentService>,
    session_id: Uuid,
    pair: String,
    sink: EventSink,
) {
    let error_sink = sink.clone();
    let spawned = spawn_worker("gui-model-scope", move |runtime| {
        let count = runtime.block_on(async {
            let Some((provider, model)) = pair.split_once('/') else {
                return 0;
            };
            let sessions = opencrabs::services::SessionService::new(service.context().clone());
            sessions
                .count_provider_model_all_sessions(provider, model)
                .await
                .unwrap_or(0)
        });
        let _ = sink.send(TurnEvent::ModelScopeCounted {
            session: session_id,
            pair,
            count,
        });
    });
    if let Err(e) = spawned {
        let _ = error_sink.send(TurnEvent::ModelSwitchFailed {
            session: session_id,
            error: format!("scope count thread: {e}"),
        });
    }
}

/// Drop the recovery ticket of a turn whose question was handed back (#3444).
///
/// A stop records its verdict and drops its ticket in one call
/// (`spawn_record_turn_stopped`, #2850). A question taken back before the
/// model touched it is not recorded: the undo cuts the turn's rows, so a
/// stop marker would be left with no turn to sit under. The ticket is still
/// the turn's own, and the future that would have deleted it is gone with
/// the cancel, so it is dropped here. A stop is not a crash: only a process
/// dying under a running turn keeps its row (#1462).
pub fn spawn_drop_turn_ticket(service: Arc<AgentService>, session_id: Uuid) {
    let spawned = spawn_worker("gui-turn-ticket", move |runtime| {
        runtime.block_on(async move {
            let pending = opencrabs::db::PendingRequestRepository::new(service.context().pool());
            if let Err(e) = pending.delete_session(session_id).await {
                crate::logging::error(&format!("handed back turn recovery row: {e}"));
            }
        });
    });
    if let Err(e) = spawned {
        crate::logging::error(&format!("handed back turn ticket thread: {e}"));
    }
}

/// Delete the rows a turn wrote before it was stopped (#2635).
///
/// A turn persists its `user` row and an empty `assistant` placeholder at the
/// moment it starts, before the provider is even asked. A stop that beats the
/// first token hands that text back to the composer, so leaving those rows
/// would redraw the bubble the user just took back on the next reload. The
/// trailing pair is cut only when it is the pair the turn opened: a finished
/// turn, or anything a tool wrote, stops the walk.
pub fn spawn_undo_last_turn(service: Arc<AgentService>, session_id: Uuid, sink: EventSink) {
    let done_sink = sink.clone();
    let spawned = spawn_worker("gui-turn-undo", move |runtime| {
        runtime.block_on(async move {
            let messages = opencrabs::services::MessageService::new(service.context().clone());
            let rows = match messages.list_messages_for_session(session_id).await {
                Ok(rows) => rows,
                Err(e) => {
                    crate::logging::error(&format!("turn undo read: {e}"));
                    return;
                }
            };
            // Newest first: the placeholder, then the question it echoed.
            let Some(placeholder) = rows.last() else {
                return;
            };
            if placeholder.role != "assistant" || !placeholder.content.trim().is_empty() {
                // The turn had already answered, or wrote nothing yet. An
                // answer that landed between the stop and this thread is
                // the user's: only the empty placeholder is ever cut.
                return;
            }
            if let Err(e) = messages.delete_message(placeholder.id).await {
                crate::logging::error(&format!("turn undo assistant row: {e}"));
                return;
            }
            let Some(question) = rows.get(rows.len().saturating_sub(2)) else {
                let _ = done_sink.send(TurnEvent::TurnReverted {
                    session: session_id,
                });
                return;
            };
            if question.role == "user"
                && let Err(e) = messages.delete_message(question.id).await
            {
                crate::logging::error(&format!("turn undo user row: {e}"));
            }
            let _ = done_sink.send(TurnEvent::TurnReverted {
                session: session_id,
            });
        });
    });
    if let Err(e) = spawned {
        crate::logging::error(&format!("turn undo thread: {e}"));
        let _ = sink.send(TurnEvent::TurnReverted {
            session: session_id,
        });
    }
}

/// Record a stopped turn in the session's history, and drop its recovery row.
///
/// A cancel drops the turn's future, so nothing inside the turn writes the row
/// that says it was stopped. The verdict needs that row: with no error and no
/// answer, every surface that derives a turn's outcome from its rows answered
/// "Finished", and the stop disappeared the moment the transcript reloaded
/// (#2811).
///
/// The same dropped future is why the recovery ticket has to be deleted here
/// (#2850). The turn deletes its own `pending_requests` row when it finishes,
/// and that code never runs after a stop, so the row outlived every stop and
/// the next boot resumed a turn the user had abandoned, painting their last
/// message again as if it had just been sent. A stop is not a crash: only a
/// process dying under a running turn keeps its row (#1462).
///
/// `answer` is what the card had streamed when the stop landed (#2851). The
/// turn's own writer is gone with its future, so without it the session keeps
/// the question and the verdict and loses the answer between them: the window
/// draws the card from memory, and the first read of the session (a switch, a
/// reload, a restart) can only draw what the rows hold. Writing it before the
/// marker keeps the exchange in the order it happened, so the reloaded turn
/// carries the answer the user was reading.
pub fn spawn_record_turn_stopped(
    service: Arc<AgentService>,
    session_id: Uuid,
    answer: Option<String>,
) {
    let spawned = spawn_worker("gui-turn-stopped", move |runtime| {
        runtime.block_on(async move {
            let messages = opencrabs::services::MessageService::new(service.context().clone());
            // What the card streamed goes in first (#2851), so the turn
            // reads question, answer, verdict, the order the user saw.
            if let Err(e) = messages.record_stopped_turn(session_id, answer).await {
                crate::logging::error(&format!("turn stopped row: {e}"));
            }
            // The recovery ticket goes with it (#2850): the turn is over
            // because the user ended it, so no later boot may replay it.
            let pending = opencrabs::db::PendingRequestRepository::new(service.context().pool());
            if let Err(e) = pending.delete_session(session_id).await {
                crate::logging::error(&format!("turn stopped recovery row: {e}"));
            }
        });
    });
    if let Err(e) = spawned {
        crate::logging::error(&format!("turn stopped thread: {e}"));
    }
}

/// Generate the personalized brain files from the onboarding notes.
///
/// A direct port of the terminal's `generate_brain_files_background`
/// (`tui/app/dialogs.rs`): one completion through the provider the just-saved
/// config selected, parsed into the five brain files and written into the
/// workspace. The terminal runs it in the background after setup so nobody
/// waits on it; the window does the same and reports the outcome as a notice.
pub fn spawn_brain_generation(
    service: Arc<AgentService>,
    prompt: String,
    workspace: PathBuf,
    sink: EventSink,
) {
    let error_sink = sink.clone();
    let spawned = spawn_worker("gui-brain-gen", move |runtime| {
        let provider = service.provider().clone();
        let model = service.provider_model().to_string();
        let request = opencrabs::brain::provider::LLMRequest::new(
            model,
            vec![opencrabs::brain::provider::Message::user(prompt)],
        )
        .with_max_tokens(65536);
        let result = runtime.block_on(async move {
            match tokio::time::timeout(Duration::from_secs(120), provider.complete(request)).await {
                Ok(Ok(response)) => {
                    let text: String = response
                        .content
                        .iter()
                        .filter_map(|block| match block {
                            opencrabs::brain::provider::ContentBlock::Text { text } => {
                                Some(text.as_str())
                            }
                            _ => None,
                        })
                        .collect();
                    let parsed = opencrabs::tui::onboarding::parse_brain_sections(&text);
                    // SOUL and USER are the two a setup cannot do without;
                    // without them the reply was prose, not sections.
                    if parsed[0].is_none() || parsed[1].is_none() {
                        return Err("the answer had no brain sections".to_string());
                    }
                    let files = [
                        ("SOUL.md", &parsed[0]),
                        ("USER.md", &parsed[1]),
                        ("AGENTS.md", &parsed[2]),
                        ("TOOLS.md", &parsed[3]),
                        ("MEMORY.md", &parsed[4]),
                    ];
                    let mut written = 0;
                    for (name, content) in &files {
                        if let Some(content) = content {
                            if let Err(e) = std::fs::write(workspace.join(name), content) {
                                return Err(format!("writing {name}: {e}"));
                            }
                            written += 1;
                        }
                    }
                    Ok(written)
                }
                Ok(Err(e)) => Err(format!("generation failed: {e}")),
                Err(_) => Err("generation timed out after 120s".to_string()),
            }
        });
        let _ = match result {
            Ok(written) => sink.send(TurnEvent::BrainReady(format!(
                "{written} brain files personalized"
            ))),
            Err(e) => sink.send(TurnEvent::BrainFailed(e)),
        };
    });
    if let Err(e) = spawned {
        let _ = error_sink.send(TurnEvent::BrainFailed(format!("thread: {e}")));
    }
}

/// Apply an operator `/cd` off the UI thread.
///
/// Both window paths used to await `apply_operator_cd` inside `cx.spawn`:
/// the picker's Tab/Space and the `/cd <path>` arm. gpui's executor is not a
/// Tokio runtime, and the persist behind that applier goes through
/// `deadpool_sqlite`, whose `recycle` asks for `tokio::runtime::Handle::current`
/// (`deadpool-runtime-0.3.1/src/lib.rs:92`). Picking a directory therefore
/// aborted the whole window with "there is no reactor running, must be called
/// from the context of a Tokio 1.x runtime", every time, after the screen had
/// already returned to the conversation.
///
/// The in-memory half of the applier is runtime-free, so it was never the
/// problem: only the DB row needs a reactor. It runs here on its own 4 MB
/// thread with a `current_thread` runtime, the shape every other DB path in
/// this file uses, and the receipt comes back as a `CommandReply` on the
/// session that asked, which the notice strip already knows how to paint.
pub fn spawn_apply_operator_cd(
    service: Arc<AgentService>,
    session_id: Uuid,
    dir: PathBuf,
    sink: EventSink,
) {
    let done_sink = sink.clone();
    let spawned = spawn_worker("gui-operator-cd", move |runtime| {
        let applied = runtime.block_on(service.apply_operator_cd(session_id, &dir));
        crate::logging::info(&format!(
            "operator cd: session {session_id} -> {}",
            applied.display()
        ));
        let _ = done_sink.send(TurnEvent::CommandReply {
            session: Some(session_id),
            text: super::text_commands::cd_reply(&applied.display().to_string()),
        });
    });
    if let Err(e) = spawned {
        crate::logging::error(&format!("operator cd thread: {e}"));
        let _ = sink.send(TurnEvent::CommandReply {
            session: Some(session_id),
            text: format!("/cd: {e}"),
        });
    }
}

/// Re-apply the persisted `/cd` rows of the sessions a boot just opened
/// (#3305).
///
/// The rows are written the moment an operator `/cd` lands, but their only
/// eager reader is the top of the tool loop, so the footer, the directory
/// picker and every other boot-time reader fell back to the process launch
/// directory until the conversation ran its first turn. A killed desktop
/// therefore booted every pane back onto the launch tree no matter how many
/// times `/cd` was applied. The read needs a reactor (`deadpool_sqlite`
/// again), so it rides the same worker shape as the operator cd; the apply
/// itself is guarded by `session_working_dir_unset`, so a pane this run has
/// already moved keeps its move and a pane restored twice pays one extra
/// row read. The saved provider/model pair rides along (#3441): a restored
/// pane shows its own pick, not the global default model.
pub fn spawn_restore_boot_cwd(service: Arc<AgentService>, sessions: Vec<Uuid>, sink: EventSink) {
    let done_sink = sink;
    let spawned = spawn_worker("gui-restore-boot-cwd", move |runtime| {
        for session_id in &sessions {
            let sid = *session_id;
            runtime.block_on(async {
                service.restore_persisted_working_directory(sid).await;
                hydrate_session_pair(&service, sid).await;
            });
        }
        let _ = done_sink.send(TurnEvent::CwdRestored);
    });
    if let Err(e) = spawned {
        crate::logging::error(&format!("boot cwd restore thread: {e}"));
    }
}

/// Read one session's saved provider/model row and install the pair (#3441).
///
/// `ensure_session_provider_restored` is a guarded no-op when the session
/// already has a provider entry, so a live `/models` pick this run made is
/// never clobbered by a stale row. A missing row is nothing saved; a read
/// failure is logged and the session keeps the handles it has.
async fn hydrate_session_pair(service: &AgentService, session_id: Uuid) {
    let row = opencrabs::services::SessionService::new(service.context().clone())
        .get_session(session_id)
        .await;
    match row {
        Ok(Some(session)) => {
            service
                .ensure_session_provider_restored(
                    session_id,
                    session.provider_name.as_deref(),
                    session.model.as_deref(),
                )
                .await;
        }
        Ok(None) => {}
        Err(e) => {
            crate::logging::error(&format!("session {session_id} pair hydration: {e}"));
        }
    }
}

/// Hydrate one conversation's saved `/cd` and provider/model pair the moment
/// the window opens it (#3441).
///
/// Every door (rail click, launch, ctrl+u return, created topic) goes through
/// `open_session_handing_back`, which used to load only the transcript. The
/// cwd row was read at boot (#3305) and at turn start, the pair only at turn
/// start or an explicit switch, so between the open and the first turn every
/// display reader fell back to the GLOBAL handles: the launch directory and
/// the default model. The cd picker and a new session could then bake those
/// wrong values into rows. Both restores are guarded no-ops for a session
/// this run already moved, so a live pick is never clobbered. The row reads
/// need a reactor, so they ride the worker lane.
pub fn spawn_hydrate_session(service: Arc<AgentService>, session_id: Uuid, sink: EventSink) {
    let spawned = spawn_worker("gui-hydrate-session", move |runtime| {
        runtime.block_on(async {
            service
                .restore_persisted_working_directory(session_id)
                .await;
            hydrate_session_pair(&service, session_id).await;
        });
        let _ = sink.send(TurnEvent::SessionHydrated);
    });
    if let Err(e) = spawned {
        crate::logging::error(&format!("session hydration thread: {e}"));
    }
}

/// Run one of the window's text commands off the UI thread (#2469).
///
/// The work is the engine's own: plan mode is `utils::plan_mode`, clear is
/// `AgentService::clear_context` (the call the channels make, which persists
/// the marker the loader cuts at), restart is `SelfUpdater`, and the approval
/// policy is the value `Config::write_key` already persists for the terminal.
/// Nothing here re-implements a command; it only decides which engine call
/// answers the line and what the window should paint.
pub fn spawn_text_command(
    db_path: PathBuf,
    session_id: Uuid,
    name: String,
    arg: String,
    sink: EventSink,
) {
    let thread_sink = sink.clone();
    let spawned = spawn_worker("gui-text-command", move |runtime| {
        let events = runtime.block_on(run_text_command(&db_path, session_id, &name, &arg));
        for event in events {
            if let Err(e) = thread_sink.send(event) {
                crate::logging::error(&format!("command result not delivered: {e}"));
                break;
            }
        }
    });
    if let Err(e) = spawned {
        crate::logging::error(&format!("command thread: {e}"));
        let _ = sink.send(TurnEvent::CommandReply {
            session: Some(session_id),
            text: format!("command: {e}"),
        });
    }
}

/// The engine calls behind one text command, in order.
async fn run_text_command(
    db_path: &std::path::Path,
    session_id: Uuid,
    name: &str,
    arg: &str,
) -> Vec<TurnEvent> {
    use super::text_commands as tc;

    let Some(command) = tc::classify(name) else {
        return vec![TurnEvent::CommandReply {
            session: Some(session_id),
            text: format!("{name} is not a window command."),
        }];
    };

    match command {
        // The window handles `/cd` itself (#2527): the picker screen for a
        // bare `/cd`, the local applier for a path. It never reaches this
        // runner, so this arm is an unreachable guard, not a reply.
        tc::TextCommand::Cd => vec![],
        tc::TextCommand::Plan => {
            let line = opencrabs::utils::plan_mode::enter_plan_mode(session_id).await;
            let mut out = vec![TurnEvent::CommandReply {
                session: Some(session_id),
                text: line,
            }];
            // `/plan <query>` enters plan mode and uses the trailing text as
            // the planning intent, exactly as the channels do (#579).
            if !arg.is_empty() {
                out.push(TurnEvent::CommandTurn {
                    session: session_id,
                    text: arg.to_string(),
                    display: None,
                });
            }
            out
        }
        tc::TextCommand::ShowPlan => vec![TurnEvent::CommandReply {
            session: Some(session_id),
            text: opencrabs::utils::plan_mode::show_plan(session_id).await,
        }],
        tc::TextCommand::Execute => match opencrabs::utils::plan_mode::try_approve(
            session_id,
            opencrabs::tui::plan::ApprovalSource::User,
        )
        .await
        {
            opencrabs::utils::plan_mode::ApproveOutcome::Refused(text) => {
                vec![TurnEvent::CommandReply {
                    session: Some(session_id),
                    text,
                }]
            }
            opencrabs::utils::plan_mode::ApproveOutcome::SeedTurn { prompt, display } => {
                vec![TurnEvent::CommandTurn {
                    session: session_id,
                    text: prompt,
                    display: Some(display),
                }]
            }
        },
        tc::TextCommand::Discard => {
            let pool = match Database::connect(db_path).await {
                Ok(db) => db.pool().clone(),
                Err(e) => {
                    return vec![TurnEvent::CommandReply {
                        session: Some(session_id),
                        text: format!("/discard could not open the database: {e}"),
                    }];
                }
            };
            let svc = ServiceContext::new(pool);
            vec![TurnEvent::CommandReply {
                session: Some(session_id),
                text: opencrabs::utils::plan_mode::discard(session_id, &svc).await,
            }]
        }
        tc::TextCommand::Clear => match bridge() {
            Some(bridge) => match bridge.service.clear_context(session_id).await {
                Ok(receipt) => vec![TurnEvent::CommandReply {
                    session: Some(session_id),
                    text: opencrabs::tui::clear_notice::cleared(&receipt),
                }],
                Err(e) => vec![TurnEvent::CommandReply {
                    session: Some(session_id),
                    text: opencrabs::tui::clear_notice::failed(&e),
                }],
            },
            None => vec![TurnEvent::CommandReply {
                session: Some(session_id),
                text: "/clear needs the agent running; it is offline right now.".to_string(),
            }],
        },
        tc::TextCommand::Rtk => {
            #[cfg(feature = "rtk")]
            {
                if !opencrabs::rtk::is_rtk_available().await {
                    return vec![TurnEvent::CommandReply {
                        session: Some(session_id),
                        text: opencrabs::rtk::RTK_NOT_INSTALLED_HELP.to_string(),
                    }];
                }
                match tokio::process::Command::new("rtk")
                    .arg("gain")
                    .output()
                    .await
                {
                    Ok(output) => vec![TurnEvent::CommandReply {
                        session: Some(session_id),
                        text: tc::rtk_reply(
                            output.status.success(),
                            &String::from_utf8_lossy(&output.stdout),
                            &String::from_utf8_lossy(&output.stderr),
                        ),
                    }],
                    Err(e) => vec![TurnEvent::CommandReply {
                        session: Some(session_id),
                        text: format!("rtk gain: {e}"),
                    }],
                }
            }
            #[cfg(not(feature = "rtk"))]
            {
                vec![TurnEvent::CommandReply {
                    session: Some(session_id),
                    text: "RTK is not compiled into this build.".to_string(),
                }]
            }
        }
        tc::TextCommand::Approve => {
            if arg.is_empty() {
                let policy = opencrabs::config::Config::load()
                    .map(|cfg| cfg.agent.approval_policy)
                    .unwrap_or_else(|_| "ask".to_string());
                vec![TurnEvent::CommandReply {
                    session: Some(session_id),
                    text: tc::approval_reply(&policy),
                }]
            } else {
                match tc::approval_target(arg) {
                    Some(policy) => match opencrabs::config::Config::write_key(
                        "agent",
                        "approval_policy",
                        policy,
                    ) {
                        Ok(_) => {
                            // Both halves: the file and the live service. A
                            // written key alone would leave the running window
                            // gating tools by the policy it started with, which
                            // is the staleness the terminal had to rebuild for.
                            if let Some(b) = bridge() {
                                b.service.set_auto_approve_tools(
                                    opencrabs::utils::approval::policy_auto_approves(policy),
                                );
                            }
                            vec![TurnEvent::CommandReply {
                                session: Some(session_id),
                                text: tc::approval_set(policy),
                            }]
                        }
                        Err(e) => vec![TurnEvent::CommandReply {
                            session: Some(session_id),
                            text: format!("/approve could not write the policy: {e}"),
                        }],
                    },
                    None => vec![TurnEvent::CommandReply {
                        session: Some(session_id),
                        text: tc::approval_unknown(arg),
                    }],
                }
            }
        }
        // `Cd` has no arm here any more (#2527): the window intercepts it in
        // `run_text_command` (the picker screen for a bare `/cd`, the local
        // applier for `/cd <path>`), so a directory change never travels the
        // turn pipeline and never lights the thinking spinner.
        tc::TextCommand::Profiles => {
            let current = opencrabs::config::profile::current_profile_name();
            let entries: Vec<(String, Option<String>)> =
                opencrabs::config::profile::list_profiles()
                    .map(|rows| {
                        rows.into_iter()
                            .map(|row| (row.name, row.description))
                            .collect()
                    })
                    .unwrap_or_default();
            vec![TurnEvent::CommandReply {
                session: Some(session_id),
                text: tc::profiles_reply(&entries, &current),
            }]
        }
        tc::TextCommand::Restart => {
            // Shares the terminal's restart so the session is resumed on the
            // way back up instead of coming back to an empty chat. Only
            // returns when the restart could not be started.
            match opencrabs::brain::SelfUpdater::auto_detect().and_then(|u| u.restart(session_id)) {
                Ok(()) => Vec::new(),
                Err(e) => vec![TurnEvent::CommandReply {
                    session: Some(session_id),
                    text: format!("/restart could not cycle the process: {e}"),
                }],
            }
        }
        tc::TextCommand::Whisper => {
            // The terminal's own installer and its own binary, launched the
            // same way: `/whisper` must not grow a second downloader here.
            match opencrabs::tui::app::ensure_whispercrabs().await {
                Ok(binary) => {
                    match std::process::Command::new(&binary)
                        .stdin(std::process::Stdio::null())
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .spawn()
                    {
                        Ok(_) => vec![TurnEvent::CommandReply {
                            session: Some(session_id),
                            text: tc::whisper_reply(),
                        }],
                        Err(e) => vec![TurnEvent::CommandReply {
                            session: Some(session_id),
                            text: tc::whisper_failed(&format!(
                                "Failed to launch WhisperCrabs: {e}"
                            )),
                        }],
                    }
                }
                Err(e) => vec![TurnEvent::CommandReply {
                    session: Some(session_id),
                    text: tc::whisper_failed(&e.to_string()),
                }],
            }
        }
        // Handled on the UI thread: both compose a turn rather than reading
        // the engine, so the window dispatches them where `send_message` lives.
        tc::TextCommand::Compact | tc::TextCommand::Goal | tc::TextCommand::Cowork => {
            vec![TurnEvent::CommandReply {
                session: Some(session_id),
                text: format!("{name} is dispatched by the window, not the bridge."),
            }]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencrabs::brain::tools::suggest_options::SuggestionStyle;

    /// The surface claim must wait for the window and fire exactly once,
    /// whichever side of the race finishes first (#2784). A claim before the
    /// window is up would preempt the running TUI/daemon, and a failed window
    /// would then leave the user with no surface at all.
    #[test]
    fn surface_claim_waits_for_the_window_and_fires_once() {
        // Bootstrap first: deps ready, window still down -> no claim.
        let gate: SurfaceGate<u32> = SurfaceGate::new();
        gate.set_pending(1);
        assert!(
            gate.take_if_ready().is_none(),
            "must not claim the profile before the window is up"
        );
        // Window opens -> the claim fires exactly once.
        gate.mark_window_up();
        assert_eq!(
            gate.take_if_ready(),
            Some(1),
            "the window releases the claim"
        );
        assert!(gate.take_if_ready().is_none(), "must not claim twice");

        // Window first: window up, deps not built yet -> no claim.
        let gate2: SurfaceGate<u32> = SurfaceGate::new();
        gate2.mark_window_up();
        assert!(
            gate2.take_if_ready().is_none(),
            "no deps yet, nothing to claim"
        );
        gate2.set_pending(2);
        assert_eq!(
            gate2.take_if_ready(),
            Some(2),
            "bootstrap releases the claim"
        );
        assert!(gate2.take_if_ready().is_none(), "must not claim twice");
    }

    /// Up brings the WHOLE queue into the composer in one take, oldest first
    /// (#2696), and the take empties the queue: a recall the user abandons must
    /// not be sent when the turn ends (#2637).
    #[test]
    fn up_recalls_the_whole_queue_at_once() {
        // One test for the queue's recall path: `QUEUE` is process-wide, so
        // two tests here would race on it.
        let session = Uuid::from_u128(0x2696_0001);
        let other = Uuid::from_u128(0x2696_0002);

        for text in ["one", "two", "three"] {
            queue_push(session, QueuedUserMessage::plain(text.to_string()));
        }
        // A completion for another session must not enter this queue.
        queue_push(other, QueuedUserMessage::plain("elsewhere".to_string()));

        // A field bound to another conversation takes only its own queue
        // (#2909): the recall asks for the id it was given, never for one the
        // window happened to write last.
        assert!(
            queue_recall_take(Some(other)).is_some(),
            "the field bound to `other` sees `other`'s own message"
        );
        assert_eq!(
            queue_snapshot(session).len(),
            3,
            "recalling another session's queue leaves this one untouched"
        );
        queue_push(other, QueuedUserMessage::plain("elsewhere".to_string()));
        let (from, taken) = queue_recall_take(Some(session)).expect("the queue has messages");
        assert_eq!(from, session, "a recall never reaches another session");
        let recalled: Vec<String> = taken.iter().map(|msg| msg.display_text.clone()).collect();
        assert_eq!(
            recalled,
            vec!["one".to_string(), "two".to_string(), "three".to_string()],
            "one Up yields the whole queue, oldest first"
        );
        assert!(
            queue_recall_take(Some(session)).is_none(),
            "the take emptied the queue, so a second Up has nothing to recall"
        );
        assert!(
            queue_recall_take(None).is_none(),
            "a field with no session recalls nothing at all"
        );
        assert!(
            queue_snapshot(session).is_empty(),
            "a message the composer holds is no longer queued, so nothing can send it behind the user"
        );
        assert_eq!(
            queue_snapshot(other).len(),
            1,
            "taking this session's queue leaves another session's alone"
        );

        // Abandoning the recall puts every original back, in the order it was
        // written.
        for msg in taken {
            queue_recall_return(session, msg);
        }
        let left: Vec<String> = queue_snapshot(session)
            .iter()
            .map(|msg| msg.display_text.clone())
            .collect();
        assert_eq!(
            left,
            vec!["one".to_string(), "two".to_string(), "three".to_string()],
            "returning a recall preserves the original order"
        );

        let _ = queue_take(session);
        let _ = queue_take(other);
    }

    /// #2708: the follow-up offer is per session, so a pane or a session
    /// switch never shows another conversation's buttons, and a take clears
    /// only the session it names.
    #[test]
    fn suggested_options_stay_with_their_session() {
        let session = Uuid::from_u128(0x2708_0001);
        let other = Uuid::from_u128(0x2708_0002);

        set_options(
            session,
            vec![
                SuggestionItem::new("run the tests", SuggestionStyle::Primary),
                SuggestionItem::new("delete the branch", SuggestionStyle::Danger),
            ],
        );
        set_options(other, vec![SuggestionItem::default_styled("elsewhere")]);

        let offers = options_snapshot(session);
        assert_eq!(offers.len(), 2, "both labels reach their own session");
        assert_eq!(offers[0].label, "run the tests");
        assert_eq!(
            offers[1].style,
            SuggestionStyle::Danger,
            "the style travels with the label, so the row keeps its colour"
        );
        assert_eq!(
            options_snapshot(other).len(),
            1,
            "one session's offer never lands in another's strip"
        );

        let taken = options_take(session);
        assert_eq!(taken.len(), 2, "a pick takes the offer it came from");
        assert!(
            options_snapshot(session).is_empty(),
            "a taken offer is gone, so a second press cannot send a stale label"
        );
        assert_eq!(
            options_snapshot(other).len(),
            1,
            "taking this session's offer leaves another session's alone"
        );

        // An empty set is a clear: that is the shape the stop and send paths
        // use, so one call covers both.
        set_options(other, Vec::new());
        assert!(
            options_snapshot(other).is_empty(),
            "an empty set clears the slot"
        );

        let _ = options_take(session);
        let _ = options_take(other);
    }

    /// Esc flushes the WHOLE queue into one turn (#2695): the drain takes
    /// every waiting message, oldest first, and `join` folds them into a
    /// single message, so nothing stays stuck behind the stop. The window's
    /// `drain_pending` and the pane's `drain_pane_pending` both run this exact
    /// pair, and the tool-boundary callback joins the same way.
    #[test]
    fn esc_flush_takes_all_queued_into_one_joined_turn() {
        // QUEUE is process-wide, but this test owns its session key and never
        // touches the recall path, so it cannot race the recall walk above.
        let session = Uuid::from_u128(0x2695_0001);
        for text in ["first", "second", "third"] {
            queue_push(session, QueuedUserMessage::plain(text.to_string()));
        }
        let msgs = queue_take(session);
        assert_eq!(msgs.len(), 3, "the flush takes every waiting message");
        let joined = QueuedUserMessage::join(&msgs).expect("a non-empty queue joins");
        assert_eq!(
            joined.display_text, "first\nsecond\nthird",
            "all three ride out in one turn, oldest first"
        );
        assert_eq!(
            joined.context_text, "first\nsecond\nthird",
            "the context half joins the same way for typed messages"
        );
        assert!(
            queue_snapshot(session).is_empty(),
            "nothing stays stuck in the queue after the flush"
        );
        // A second drain finds nothing: the flush never sends a message twice.
        let again = queue_take(session);
        assert!(again.is_empty(), "the queue is empty once flushed");
        assert!(
            QueuedUserMessage::join(&again).is_none(),
            "an empty queue spawns no turn"
        );
    }

    /// Boot picks up exactly the work the killed process was in the middle of,
    /// once per session, and never replays a push as a tool turn (#2627).
    #[test]
    fn the_window_boot_resumes_an_interrupted_turn() {
        fn row(session: Uuid, message: &str, origin: &str) -> opencrabs::db::PendingRequest {
            opencrabs::db::PendingRequest {
                id: Uuid::new_v4().to_string(),
                session_id: session.to_string(),
                user_message: message.to_string(),
                channel: "tui".to_string(),
                channel_chat_id: None,
                channel_thread_id: None,
                channel_message_id: None,
                origin: origin.to_string(),
            }
        }
        let a = Uuid::from_u128(0x2627_0001);
        let b = Uuid::from_u128(0x2627_0002);
        let c = Uuid::from_u128(0x2627_0003);

        let plan = boot_plan(&[
            row(a, "build it", "user"),
            row(a, "build it again", "user"),
            row(b, "why is CI red", "user"),
            row(c, "background job finished", "system"),
        ]);

        assert_eq!(
            plan.interrupted.len(),
            4,
            "every surviving row is interrupted work, duplicates included"
        );
        assert_eq!(
            plan.resumes,
            vec![
                BootResume {
                    session: a,
                    message: "build it".to_string(),
                    channel: "tui".to_string(),
                },
                BootResume {
                    session: b,
                    message: "why is CI red".to_string(),
                    channel: "tui".to_string(),
                },
            ],
            "one resume per session, from the row that was running first"
        );
        assert_eq!(
            plan.pushes,
            vec![(c, "background job finished".to_string())],
            "a push row is re-delivered, never replayed as a tool turn (#12)"
        );

        // An unusable id names no session and is skipped, not guessed at.
        let mut broken = row(a, "orphan", "user");
        broken.session_id = "not-a-uuid".to_string();
        assert!(
            boot_plan(&[broken]).resumes.is_empty(),
            "a row whose id is not a UUID names no session"
        );

        let src = include_str!("agent_bridge.rs");
        let scan = src
            .split("async fn boot_resume(")
            .nth(1)
            .expect("the boot scan");
        let scan = scan
            .split("/// The service-global progress forwarder")
            .next()
            .expect("the end of the scan");
        assert!(scan.contains("get_interrupted()"), "boot reads the ledger");
        let clear = scan.find("clear_all()").expect("the ledger is cleared");
        let dispatch = scan.find("spawn_resume(").expect("the resume is spawned");
        assert!(
            clear < dispatch,
            "rows are cleared before any resume runs, or a crash mid-resume replays them (#729)"
        );

        let resume = src
            .split("fn spawn_resume(")
            .nth(1)
            .expect("the resume runner");
        assert!(
            resume.contains("resume_interrupted_turn("),
            "a resume goes through the untracked path"
        );
        assert!(
            !resume.contains("send_message_with_tools_and_mode("),
            "a resume that re-tracked itself would resume forever (#729)"
        );
        assert!(
            src.contains("spawn_boot_resume(bridge.service.clone()"),
            "the window's boot actually runs the scan"
        );
    }

    /// A turn that came from a chat is handed back to that chat (#3025).
    ///
    /// The window has no transports of its own, so the only correct move for a
    /// channel row is the park machinery the terminal uses: mark the session
    /// channel-owned, park the continuation prompt, and let the channel's own
    /// route claim run it. Resuming locally generates an answer no chat ever
    /// sees, which is exactly what a window restart used to do.
    ///
    /// The park machinery itself is exercised where it lives, in
    /// `tests::channel_route_expectation_test` (it owns the lock that
    /// serializes the process-global queue, which a test out here cannot
    /// take). What this asserts is the part that broke: the row's channel
    /// reaching the dispatch, and the dispatch choosing the hand-over.
    #[test]
    fn a_channel_row_is_parked_for_the_chat_that_owns_it() {
        let telegram = Uuid::from_u128(0x3025_0001);
        let window = Uuid::from_u128(0x3025_0002);
        let plan = boot_plan(&[
            opencrabs::db::PendingRequest {
                id: Uuid::new_v4().to_string(),
                session_id: telegram.to_string(),
                user_message: "export the deck".to_string(),
                channel: "telegram".to_string(),
                channel_chat_id: Some("8535704842".to_string()),
                channel_thread_id: None,
                channel_message_id: None,
                origin: "user".to_string(),
            },
            opencrabs::db::PendingRequest {
                id: Uuid::new_v4().to_string(),
                session_id: window.to_string(),
                user_message: "fix the parser".to_string(),
                channel: "tui".to_string(),
                channel_chat_id: None,
                channel_thread_id: None,
                channel_message_id: None,
                origin: "user".to_string(),
            },
        ]);
        assert_eq!(
            plan.resumes,
            vec![
                BootResume {
                    session: telegram,
                    message: "export the deck".to_string(),
                    channel: "telegram".to_string(),
                },
                BootResume {
                    session: window,
                    message: "fix the parser".to_string(),
                    channel: "tui".to_string(),
                },
            ],
            "the row's own channel survives the plan; a hardcoded surface here is the \
             defect this test exists for"
        );

        // And the arm itself: the channel branch must park, never resume.
        let src = include_str!("agent_bridge.rs");
        let shipped = src
            .split("#[cfg(test)]")
            .next()
            .expect("the shipped source before the tests");
        let scan = shipped
            .split("async fn boot_resume(")
            .nth(1)
            .expect("the boot scan");
        let scan = scan
            .split("/// The service-global progress forwarder")
            .next()
            .expect("the end of the scan");
        let guard = scan
            .find("if channel != \"tui\"")
            .expect("channel rows are told apart from window rows");
        let local = scan
            .find("spawn_resume(")
            .expect("the window resume is still there");
        assert!(
            guard < local,
            "the channel branch is decided before the window resume is reached"
        );
        // The mark and the hand-over are read inside the branch: the boot scan
        // hands pushed turns over before this loop, so the first match in the
        // whole scan belongs to that earlier pass and proves nothing about the
        // channel branch.
        let branch = scan
            .get(guard..local)
            .expect("the branch between the hand-over and the window resume");
        let mark = branch
            .find("expect_channel_route(")
            .expect("the channel row is marked channel-owned");
        let hand_over = branch
            .find("deliver_or_park(")
            .expect("the channel row is handed to its route");
        assert!(
            mark < hand_over,
            "a channel row is marked and handed over before the window resume is reached, \
             and the hand-over never runs for a window row"
        );
        assert!(
            branch.contains("CONTINUATION_PROMPT"),
            "the hand-over continues from context instead of replaying the request (#2627)"
        );
        assert!(
            branch.contains("PushOrigin::Recovery"),
            "the chat sees a recovery, not a fresh user request"
        );
        assert!(
            branch.contains("continue;"),
            "the channel row must not fall through into the window resume"
        );
    }

    /// The window runs the recovery pass the terminal runs, or every detached
    /// command from the previous process is left unaccounted for and reports
    /// again on the next boot (#2626).
    #[test]
    fn the_window_boot_runs_the_restart_recovery_pass() {
        // Read the shipped source only. This test spells the calls it looks
        // for, and on the whole file the first match for the bootstrap was
        // this test's own needle, so the slice started at the bottom of the
        // file and every assertion below it read the wrong text (#2673).
        let src = include_str!("agent_bridge.rs");
        let shipped = src
            .split("#[cfg(test)]")
            .next()
            .expect("the shipped source before the tests");
        let boot = shipped
            .split("async fn build(")
            .nth(1)
            .expect("the window's bootstrap");
        let boot = boot
            .split("/// Create one conversation in the shared ledger")
            .next()
            .expect("the end of the bootstrap");

        let route_needle = ["register_local", "_route(enqueue)"].concat();
        let route = boot
            .find(route_needle.as_str())
            .expect("the window registers the destination a parked report flushes to");
        let pass = boot
            .find("restart_recovery::recover(Some(")
            .expect("the boot runs the restart recovery pass");
        assert!(
            route < pass,
            "the local destination exists before the pass can produce a report"
        );
        assert!(
            boot.contains("tokio::spawn("),
            "the pass rides the surface runtime: recover's 30s flush dies with any \
             runtime a boot thread drops when its block_on returns"
        );
        assert!(
            boot.contains("interrupted by a previous run"),
            "the count is logged on every boot, zero included"
        );
    }

    /// Both turn runners race their stop token (#2657).
    ///
    /// The service reads the token where it looks for it, which inside one
    /// provider stream is never, so a stop that is only handed to the service
    /// is invisible until the answer finishes. Both runners have to race it:
    /// a resumed turn is a turn and its stop button has to end it too.
    #[test]
    fn gui_cancel_both_runners_race_the_stop() {
        let src = include_str!("agent_bridge.rs");
        let shipped = src
            .split("#[cfg(test)]")
            .next()
            .expect("the shipped source before the tests");
        let mut raced = 0usize;
        for (runner, end) in [
            ("fn spawn_turn(", "/// Re-run one interrupted turn"),
            ("fn spawn_resume(", "/// Resolve the boot accounting"),
        ] {
            let body = shipped
                .split(runner)
                .nth(1)
                .expect("the runner is in the shipped source");
            let body = body.split(end).next().expect("the runner has an end");
            assert!(
                body.contains("race_turn(turn, &cancel)"),
                "{runner} must race the turn against its stop token, or the stop \
                 only lands when the provider finishes (#2657)"
            );
            assert!(
                body.contains("TurnEvent::Cancelled"),
                "{runner} must settle the window when the stop drops the turn: a \
                 dropped future sends no Done and no Failed"
            );
            raced += 1;
        }
        assert_eq!(raced, 2, "both turn runners were scanned");
    }

    /// A turn nobody stopped comes back exactly as it was.
    #[tokio::test]
    async fn gui_cancel_race_hands_an_untouched_turn_back() {
        let cancel = tokio_util::sync::CancellationToken::new();
        assert_eq!(
            race_turn(std::future::ready(7u8), &cancel).await,
            Some(7),
            "with no stop the race is the turn's own result"
        );
    }

    /// A stop that lands in the same poll as the answer wins (#2657).
    ///
    /// The user asked for the turn to be gone. Painting an answer over their
    /// cancellation is exactly the behaviour that made the stop look dead.
    #[tokio::test]
    async fn gui_cancel_race_prefers_the_stop_when_both_are_ready() {
        let cancel = tokio_util::sync::CancellationToken::new();
        cancel.cancel();
        assert_eq!(
            race_turn(std::future::ready(7u8), &cancel).await,
            None,
            "a fired token beats a turn that is already finished"
        );
    }

    /// The dropped future is the whole fix: it must be dropped where it stands.
    #[tokio::test]
    async fn gui_cancel_race_drops_the_turn_where_it_stands() {
        use std::sync::atomic::{AtomicBool, Ordering};

        struct Dropped(std::sync::Arc<AtomicBool>);
        impl Drop for Dropped {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }

        let dropped = std::sync::Arc::new(AtomicBool::new(false));
        let guard = Dropped(dropped.clone());
        let cancel = tokio_util::sync::CancellationToken::new();
        let token = cancel.clone();
        // The stop lands while the turn sits in a stream that never returns,
        // which is the shape of the bug: one long provider call.
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            token.cancel();
        });
        let turn = async move {
            let _guard = guard;
            std::future::pending::<()>().await
        };
        assert!(
            race_turn(turn, &cancel).await.is_none(),
            "the stop settles the race"
        );
        assert!(
            dropped.load(Ordering::SeqCst),
            "the turn future is dropped at its current await, the window's \
             handle.abort(): without this the provider keeps streaming and the \
             turn reports done minutes after the stop (#2657)"
        );
    }

    // ── #2697: a resend must not duplicate the unanswered pair ──────────────

    /// A ledger with one session, for the resend-dedup tests.
    async fn temp_ledger() -> (opencrabs::services::MessageService, Uuid) {
        let db = Database::connect_in_memory().await.expect("in-memory db");
        db.run_migrations().await.expect("migrations");
        let context = ServiceContext::new(db.pool().clone());
        let sessions = opencrabs::services::SessionService::new(context.clone());
        let session = sessions
            .create_session(Some("dedup".to_string()))
            .await
            .expect("session");
        (
            opencrabs::services::MessageService::new(context),
            session.id,
        )
    }

    /// The voice receipt is a durable system row, not a live-turn notice.
    #[tokio::test]
    async fn voice_confirmation_is_a_durable_system_row() {
        let (messages, session) = temp_ledger().await;
        let id = Uuid::new_v4();
        let line = "Voice active: STT: Whisper (local-base) | TTS: Piper TTS (voice ryan)";

        let event = voice_confirmation_event(&messages, session, id, line.to_string()).await;
        assert!(
            matches!(
                event,
                TurnEvent::VoiceConfirmationSaved { id: saved, session: owner }
                    if saved == id && owner == session
            ),
            "a real write reports the setup attempt that asked"
        );

        let rows = messages
            .list_messages_for_session(session)
            .await
            .expect("durable rows");
        let receipt = rows
            .iter()
            .find(|row| row.role == "system" && row.content == line)
            .expect("the voice receipt is a system row");
        assert_eq!(receipt.content, line);
    }

    /// What a turn does on start: the question row, then an empty placeholder.
    async fn open_turn(messages: &opencrabs::services::MessageService, session: Uuid, text: &str) {
        messages
            .create_message(session, "user".to_string(), text.to_string())
            .await
            .expect("user row");
        messages
            .create_message(session, "assistant".to_string(), String::new())
            .await
            .expect("placeholder");
    }

    /// The resend keeps one copy of the question and gets a fresh placeholder.
    #[tokio::test]
    async fn dedup_leaves_one_copy_of_a_resent_message() {
        let (messages, session) = temp_ledger().await;
        open_turn(&messages, session, "ship it").await;

        drop_unanswered_duplicate(&messages, session, "ship it").await;
        // The turn the resend starts persists exactly what any turn persists.
        open_turn(&messages, session, "ship it").await;

        let rows = messages
            .list_messages_for_session(session)
            .await
            .expect("rows");
        let asked: Vec<_> = rows.iter().filter(|r| r.role == "user").collect();
        assert_eq!(
            asked.len(),
            1,
            "the resend must not duplicate the question: {rows:?}"
        );
        assert_eq!(asked[0].content, "ship it");
        assert_eq!(rows.len(), 2, "one question and one fresh placeholder");
        assert_eq!(rows[1].role, "assistant");
        assert!(rows[1].content.is_empty(), "the placeholder is unanswered");
    }

    /// An answered pair is history: a later identical question leaves it alone.
    #[tokio::test]
    async fn dedup_keeps_an_answered_pair() {
        let (messages, session) = temp_ledger().await;
        messages
            .create_message(session, "user".to_string(), "ship it".to_string())
            .await
            .expect("user row");
        messages
            .create_message(session, "assistant".to_string(), "done".to_string())
            .await
            .expect("answer");

        drop_unanswered_duplicate(&messages, session, "ship it").await;

        let rows = messages
            .list_messages_for_session(session)
            .await
            .expect("rows");
        assert_eq!(rows.len(), 2, "an answered pair is never cut: {rows:?}");
        assert_eq!(rows[1].content, "done");
    }

    /// A different question behind an empty placeholder is not a duplicate.
    #[tokio::test]
    async fn dedup_keeps_a_different_question() {
        let (messages, session) = temp_ledger().await;
        open_turn(&messages, session, "other question").await;

        drop_unanswered_duplicate(&messages, session, "ship it").await;

        let rows = messages
            .list_messages_for_session(session)
            .await
            .expect("rows");
        assert_eq!(rows.len(), 2, "only the exact text is a resend: {rows:?}");
        assert_eq!(rows[0].content, "other question");
    }

    /// Anything after the placeholder ends the walk: only the trailing pair is
    /// ever a candidate, never rows a turn already wrote behind it.
    #[tokio::test]
    async fn dedup_stops_at_anything_after_the_placeholder() {
        let (messages, session) = temp_ledger().await;
        open_turn(&messages, session, "ship it").await;
        messages
            .create_message(session, "system".to_string(), "system note".to_string())
            .await
            .expect("system row");

        drop_unanswered_duplicate(&messages, session, "ship it").await;

        let rows = messages
            .list_messages_for_session(session)
            .await
            .expect("rows");
        assert_eq!(
            rows.len(),
            3,
            "the last row is not the empty placeholder, so nothing is cut: {rows:?}"
        );
    }

    /// The guard is wired into the send path, ahead of the turn's first write.
    #[test]
    fn dedup_runs_before_the_turn_persists() {
        let src = include_str!("agent_bridge.rs");
        let shipped = src
            .split("#[cfg(test)]")
            .next()
            .expect("the shipped source before the tests");
        let body = shipped
            .split("pub fn spawn_turn(")
            .nth(1)
            .expect("spawn_turn is in the shipped source");
        let body = body
            .split("/// Re-run one interrupted turn")
            .next()
            .expect("spawn_turn has an end");
        let guard = body
            .find("drop_unanswered_duplicate(")
            .expect("spawn_turn runs the dedup guard");
        let send = body
            .find("send_message_with_tools_and_display(")
            .expect("spawn_turn sends the turn");
        assert!(
            guard < send,
            "the guard has to run before the turn persists its rows (#2697)"
        );
    }

    // ── 2026-11-26 GUI leak: a resumed card must never draw the marker ──────

    /// A ledger whose newest user row is a compaction marker, the exact shape
    /// a session reaches after a delta compaction. `ledger_question` is what
    /// seeded the resumed card, and it took the newest user row blind, so the
    /// whole summary painted as the question bubble after a restart.
    async fn ledger_with_marker() -> (
        opencrabs::db::repository::MessageRepository,
        opencrabs::db::Database,
        Uuid,
    ) {
        let db = Database::connect_in_memory().await.expect("in-memory db");
        db.run_migrations().await.expect("migrations");
        let context = ServiceContext::new(db.pool().clone());
        let sessions = opencrabs::services::SessionService::new(context.clone());
        let session = sessions
            .create_session(Some("leak".to_string()))
            .await
            .expect("session");
        let repo = opencrabs::db::repository::MessageRepository::new(db.pool().clone());
        use opencrabs::db::models::Message;
        repo.create(&Message::new(
            session.id,
            "user".to_string(),
            "ship it".to_string(),
            0,
        ))
        .await
        .expect("the real question");
        repo.create(&Message::new(
            session.id,
            "assistant".to_string(),
            "on it".to_string(),
            1,
        ))
        .await
        .expect("the answer");
        repo.create(&Message::new(
            session.id,
            "user".to_string(),
            "[CONTEXT COMPACTION — DELTA SEGMENT. This block summarises only the messages since the previous compaction marker.".to_string(),
            2,
        ))
        .await
        .expect("the delta marker");
        (repo, db, session.id)
    }

    /// The walk-back skips the marker row and returns the human question.
    #[tokio::test]
    async fn ledger_question_skips_the_compaction_marker() {
        let (repo, _db, session) = ledger_with_marker().await;
        let question = ledger_question(&repo, session)
            .await
            .expect("a real question exists behind the marker");
        assert_eq!(question, "ship it");
        assert!(!question.contains("CONTEXT COMPACTION"));
    }

    /// A session whose ONLY user rows are markers has no question to draw.
    /// `None` sends the resume down the parked-prompt fallback instead of
    /// painting scaffold.
    #[tokio::test]
    async fn ledger_question_returns_none_when_only_markers_exist() {
        use opencrabs::db::models::Message;
        let (repo, db, _session) = ledger_with_marker().await;
        // A second session with nothing but marker rows.
        let context = ServiceContext::new(db.pool().clone());
        let sessions = opencrabs::services::SessionService::new(context);
        let fresh = sessions
            .create_session(Some("markers only".to_string()))
            .await
            .expect("session");
        repo.create(&Message::new(
            fresh.id,
            "user".to_string(),
            "[CONTEXT COMPACTION — The conversation was automatically compacted.".to_string(),
            0,
        ))
        .await
        .expect("marker row");
        assert!(ledger_question(&repo, fresh.id).await.is_none());
    }

    /// A bootstrap failure has to name the class and the path (#3271). The
    /// bare `Display` of the wrapped error left a dead window with no way to
    /// tell a permission denial from a full disk or a held database.
    ///
    /// Gated off Windows: the test uses a POSIX `/tmp` path literal that the
    /// footgun scanner flags as live for the windows build.
    #[cfg(not(windows))]
    #[test]
    fn db_failure_notice_names_the_class_and_the_path() {
        let path = Path::new("/tmp/oc-test/opencrabs.db");

        let denied = anyhow::anyhow!("Failed to create connection pool: permission denied");
        let notice = db_failure_notice(&denied, path);
        assert!(notice.contains("no access"), "{notice}");
        assert!(notice.contains("/tmp/oc-test/opencrabs.db"), "{notice}");

        let full = anyhow::anyhow!("disk I/O error: no space left on device");
        assert!(
            db_failure_notice(&full, path).contains("disk is full"),
            "a full disk must say so"
        );

        let locked = anyhow::anyhow!("database is locked");
        assert!(
            db_failure_notice(&locked, path).contains("locked by another process"),
            "a held database must say so"
        );

        let other = anyhow::anyhow!("some unexpected failure");
        let notice = db_failure_notice(&other, path);
        assert!(notice.contains("/tmp/oc-test/opencrabs.db"), "{notice}");
        assert!(notice.contains("some unexpected failure"), "{notice}");
    }
    /// A remote turn read off the hub's echo becomes the window's own events
    /// (#3456): the question opens a card, each step is progress, and the end
    /// carries the last prompt size the turn reported so the footer can print
    /// it.
    #[test]
    fn a_remote_turn_echo_maps_to_start_progress_and_end() {
        use opencrabs::a2a::handler::gui_stream::Echo;
        use opencrabs::remote::events::Event;
        let session = Uuid::new_v4();
        let mut last_ctx = std::collections::HashMap::new();
        let at = std::time::Instant::now();

        let started = remote_echo_event(
            Echo::Started {
                session_id: session,
                text: "hi".to_string(),
                origin: "a2a".to_string(),
            },
            &mut last_ctx,
            at,
        );
        assert!(matches!(
            started,
            Some(TurnEvent::RemoteTurnStarted { session: s, ref text, ref origin })
                if s == session && text == "hi" && origin == "a2a"
        ));

        let step = remote_echo_event(
            Echo::Event(Event::Turn {
                session_id: session,
                progress: ProgressEvent::TokenCount(1234),
            }),
            &mut last_ctx,
            at,
        );
        assert!(matches!(
            step,
            Some(TurnEvent::RemoteProgress(s, ProgressEvent::TokenCount(1234), _)) if s == session
        ));

        let done = remote_echo_event(
            Echo::Event(Event::TurnDone {
                session_id: session,
            }),
            &mut last_ctx,
            at,
        );
        assert!(matches!(
            done,
            Some(TurnEvent::RemoteTurnEnded {
                session: s,
                outcome: RemoteOutcome::Done { context_tokens: Some(1234) },
            }) if s == session
        ));
        assert!(last_ctx.is_empty(), "the turn's size outlived it");

        let cancelled = remote_echo_event(
            Echo::Event(Event::TurnCancelled {
                session_id: session,
            }),
            &mut last_ctx,
            at,
        );
        assert!(matches!(
            cancelled,
            Some(TurnEvent::RemoteTurnEnded {
                outcome: RemoteOutcome::Cancelled,
                ..
            })
        ));
        assert!(
            remote_echo_event(
                Echo::Event(Event::TranscriptChanged {
                    session_id: session
                }),
                &mut last_ctx,
                at,
            )
            .is_none()
        );
    }
}
