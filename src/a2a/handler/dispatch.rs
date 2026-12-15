//! JSON-RPC method routing: one arm per A2A method, unknown methods answer
//! `METHOD_NOT_FOUND`.

use super::stores::{CancelStore, TaskStore};
use super::{
    approvals, blob, channel, config, cwd, models, notify, screens, send, session_writes, sessions,
    tasks, voice,
};
use crate::a2a::types::*;
use crate::brain::agent::service::AgentService;
use crate::services::ServiceContext;
use std::sync::Arc;

/// Dispatch a JSON-RPC request to the appropriate handler.
///
/// `is_owner` is the caller's standing for owner-only slash commands on
/// `message/send` (#3366), derived from its credential by the server.
/// `selection` is where the caller may look (#3447), passed only to the
/// handlers that serve whole collections: the targeted methods are refused
/// by the server's selection gate before dispatch runs.
pub async fn dispatch(
    req: JsonRpcRequest,
    store: TaskStore,
    cancel_store: CancelStore,
    agent_service: Arc<AgentService>,
    service_context: ServiceContext,
    is_owner: bool,
    selection: crate::remote::pairing::Selection,
) -> JsonRpcResponse {
    match req.method.as_str() {
        "message/send" => {
            send::handle_send_message(
                req.id,
                req.params,
                store,
                cancel_store,
                agent_service,
                service_context,
                is_owner,
            )
            .await
        }
        "session/notify" => {
            // #1802: the kill switch rides the config mirror, not the
            // request, so a caller cannot talk a disabled gateway into it.
            let enabled = crate::config::Config::current()
                .agent
                .session_notify_enabled;
            notify::handle_session_notify(req.id, req.params, service_context, enabled).await
        }
        "session/notify-status" => notify::handle_notify_status(req.id, req.params),
        "session/list" => {
            sessions::handle_list_sessions(req.id, req.params, service_context, selection).await
        }
        "session/transcript" => {
            sessions::handle_transcript(req.id, req.params, service_context).await
        }
        "session/facts" => {
            sessions::handle_session_facts(req.id, req.params, agent_service, service_context).await
        }
        // The host's own plan for one session (#3321): a plan lives in a path
        // only the host can derive, so the loader runs there and the parsed
        // document travels.
        "session/plan" => sessions::handle_session_plan(req.id, req.params, service_context).await,
        // Topic grouping for a paired peer's rail (#3315): topics, parents,
        // the closed set, icons and their image bytes, one `a2a:read` call.
        // Filtered to the caller's co-work selection (#3447).
        "session/topics" => {
            sessions::handle_session_topics(req.id, req.params, service_context, selection).await
        }
        // The rail's one-line previews for a paired peer (#3335): the newest
        // message per session, flattened by the host's own preview builder.
        "session/previews" => {
            sessions::handle_session_previews(req.id, req.params, service_context).await
        }
        // The rail's Files card for a paired peer (#3367): the files one
        // session tracked, listed by the window's own reader on this pool.
        "session/files" => {
            sessions::handle_session_files(req.id, req.params, service_context).await
        }
        // The chat menu's View info for a paired peer (#3410): one session's
        // info panel, read by the window's own reader on this pool.
        "session/topic-info" => {
            sessions::handle_session_topic_info(req.id, req.params, service_context).await
        }
        // Config read/write for a paired peer's settings table (#3310).
        // Read is `a2a:read`; both writes are `a2a:manage` (gated in
        // `a2a::server`), and every key is checked against the table's own
        // visible set inside the handler.
        // The host's side of a paired window's channel chip (#3316): which
        // channels carry credentials here, and who is serving them. Named
        // channels and an ownership word, never a token.
        "channel/status" => channel::handle_channel_status(req.id),
        "config/get" => config::handle_config_get(req.id).await,
        "config/set" => config::handle_config_set(req.id, req.params).await,
        "config/remove" => config::handle_config_remove(req.id, req.params).await,
        // Model catalogue and switch for a paired peer's `/models` (#3311).
        // The list is `a2a:read`; the switch is `a2a:manage` (gated in
        // `a2a::server`) and goes through the host's own switch path.
        // Directory browse and apply for a paired peer's /cd (#3312). The
        // listing is `a2a:read`, the apply is `a2a:manage` (gated in
        // `a2a::server`) and runs the host's own operator-cd applier.
        // The bytes behind a file a host session named (#3321): the paired
        // window's previews read a copy, because the file lives here. The door
        // is the conversation: only a path a row already carries goes out.
        "blob/fetch" => blob::handle_blob_fetch(req.id, req.params, service_context).await,
        "blob/upload" => blob::handle_blob_upload(req.id, req.params),
        // A paired window's microphone and speaker (#3322): the take is heard
        // here and the answer is spoken here, because the STT chain and the
        // TTS voices are assembled from THIS machine's providers. Both are
        // `a2a:manage` like `blob/upload` (gated in `a2a::server`): a take
        // writes this host's attachment store, and a spoken reply appends its
        // clip to this host's own row.
        "voice/speak" => voice::handle_voice_speak(req.id, req.params, service_context).await,
        "voice/transcribe" => voice::handle_voice_transcribe(req.id, req.params).await,
        // The screens a paired window opens on this host (#3394): each runs
        // the window's own loader on this pool and answers the type the
        // screen paints. `a2a:manage` (gated in `a2a::server`): owner data.
        "mission/snapshot" => {
            screens::handle_mission_snapshot(req.id, req.params, service_context).await
        }
        "usage/view" => screens::handle_usage_view(req.id, req.params, service_context).await,
        // #3401: apply / reject one of this host's RSI proposals, on its own
        // registry and files. `a2a:manage`: an apply installs code.
        "mission/decide" => screens::handle_mission_decide(req.id, req.params, agent_service),
        // #3399: the skills list, `a2a:read` (a look at prompt templates).
        "skills/list" => screens::handle_skills_list(req.id),
        // #3400: the project organizer, read and write, `a2a:manage`.
        "projects/list" => screens::handle_projects_list(req.id, req.params, service_context).await,
        "projects/update" => {
            screens::handle_projects_update(req.id, req.params, service_context).await
        }
        "cwd/list" => cwd::handle_cwd_list(req.id, req.params, agent_service.clone()),
        "cwd/set" => cwd::handle_cwd_set(req.id, req.params, agent_service.clone()).await,
        "models/list" => models::handle_models_list(req.id, req.params, agent_service),
        "models/switch" => models::handle_models_switch(req.id, req.params, agent_service).await,
        "models/discover" => {
            models::handle_models_discover(req.id, req.params, agent_service).await
        }
        // Session writes, gated in `a2a::server`: `session/create` is
        // `a2a:send` (#3396), the rest `a2a:manage`.
        "session/create" => {
            session_writes::handle_create(req.id, req.params, &agent_service, service_context).await
        }
        "session/rename" => {
            session_writes::handle_rename(req.id, req.params, service_context).await
        }
        "session/delete" => {
            session_writes::handle_delete(req.id, req.params, service_context).await
        }
        "session/topic-create" => {
            session_writes::handle_topic_create(req.id, req.params, service_context).await
        }
        "session/topic-attach" => {
            session_writes::handle_topic_attach(req.id, req.params, service_context).await
        }
        "session/topics-set" => {
            session_writes::handle_topics_set(req.id, req.params, service_context).await
        }
        "session/topics-merge" => {
            session_writes::handle_topics_merge(req.id, req.params, service_context).await
        }
        // A topic's parent and a session's icon, the rail's last two verbs
        // the host had no write for (#3376).
        "session/move" => session_writes::handle_move(req.id, req.params, service_context).await,
        "session/icon" => session_writes::handle_icon(req.id, req.params, service_context).await,
        // The rail's Pin on a paired window (#3409), `a2a:manage`: the
        // host's favorites sidecar, written by the window's own writer.
        "session/pin" => session_writes::handle_pin(req.id, req.params, service_context).await,
        // The chat menu's Close topic on a paired window (#3410), `a2a:manage`:
        // the closed flag the host's strip and send guard read.
        "session/close" => session_writes::handle_close(req.id, req.params, service_context).await,
        // The row menu's React on a paired window (#3367), `a2a:send`: the
        // reader's own mark on a row, and a second toggle takes it back.
        "message/react" => session_writes::handle_react(req.id, req.params, service_context).await,
        // The pencil's cut on a paired window (#3367), `a2a:manage`: it
        // deletes every row after the edited one, the host's answers too.
        "session/truncate-after" => {
            session_writes::handle_truncate_after(req.id, req.params, service_context).await
        }
        // `a2a:manage` too: a yes runs a tool on this crab.
        "session/approval-answer" => approvals::handle_approval_answer(req.id, req.params),
        "tasks/list" => sessions::handle_list_tasks(req.id, req.params, store).await,
        "tasks/get" => tasks::handle_get_task(req.id, req.params, store).await,
        // What this crab is RUNNING, for a paired window's strip, card and
        // rail (#3323). Both are `a2a:read`: they look, they do not touch.
        // The command travels redacted (the wire always redacts) and the
        // output path is the host's, so the window asks for the tail over
        // the wire instead of opening a path it does not have.
        "tasks/running" => {
            tasks::handle_running_tasks(req.id, req.params, agent_service.clone()).await
        }
        "tasks/output" => {
            tasks::handle_task_output(req.id, req.params, agent_service.clone()).await
        }
        "tasks/cancel" => {
            tasks::handle_cancel_task(
                req.id,
                req.params,
                store,
                cancel_store,
                &service_context.pool(),
            )
            .await
        }
        _ => JsonRpcResponse::error(
            req.id,
            error_codes::METHOD_NOT_FOUND,
            format!("Method not found: {}", req.method),
        ),
    }
}
