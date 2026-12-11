//! The screens a paired window opens on this host (#3394).
//!
//! `/mission-control` typed into a paired crab's composer used to travel as
//! text and come back as channel prose, because the window's screen read only
//! its own machine's ledger. Each method here answers one screen with the
//! loader the window itself runs, on this host's pool, and returns the same
//! type the screen paints, so a remote screen is the local screen with the
//! host's numbers in it, not a second implementation that could drift.
//!
//! Both are `a2a:manage` (gated in `a2a::server`, see `remote::scopes`): the
//! panels expose the owner's crons, spend and RSI journal, the same standing
//! `slash::owner_from_scopes` asks of an owner-only command.

use crate::a2a::types::*;
use crate::brain::mission_control::TimeWindow;
use crate::services::ServiceContext;
use crate::ui_core::usage::data::Period;
use serde::Deserialize;

/// `mission/snapshot` params: the analytics window; all time when absent.
#[derive(Deserialize, Default)]
struct MissionParams {
    #[serde(default)]
    window: TimeWindow,
}

/// `mission/snapshot`: the four Mission Control panels, read here.
pub async fn handle_mission_snapshot(
    id: serde_json::Value,
    params: serde_json::Value,
    service_context: ServiceContext,
) -> JsonRpcResponse {
    let p: MissionParams = if params.is_null() {
        MissionParams::default()
    } else {
        match serde_json::from_value(params) {
            Ok(p) => p,
            Err(e) => {
                return JsonRpcResponse::error(
                    id,
                    error_codes::INVALID_PARAMS,
                    format!("Invalid params: {e}"),
                );
            }
        }
    };
    let snapshot =
        crate::brain::mission_control::snapshot::read_from_pool(service_context.pool(), p.window)
            .await;
    match serde_json::to_value(&snapshot) {
        Ok(snapshot) => JsonRpcResponse::success(id, serde_json::json!({ "snapshot": snapshot })),
        Err(e) => JsonRpcResponse::error(
            id,
            error_codes::INTERNAL_ERROR,
            format!("Could not encode the snapshot: {e}"),
        ),
    }
}

/// `usage/view` params: the period the window's tabs are on.
#[derive(Deserialize)]
struct UsageParams {
    period: Period,
}

/// `usage/view`: the usage ledger for one period, built here by the window's
/// own `usage_view` over this host's pool.
pub async fn handle_usage_view(
    id: serde_json::Value,
    params: serde_json::Value,
    service_context: ServiceContext,
) -> JsonRpcResponse {
    let p: UsageParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(e) => {
            return JsonRpcResponse::error(
                id,
                error_codes::INVALID_PARAMS,
                format!("Invalid params: {e}"),
            );
        }
    };
    let view = match crate::ui_core::usage::loader::usage_view_from_pool(
        &service_context.pool(),
        p.period,
    )
    .await
    {
        Ok(view) => view,
        Err(e) => {
            return JsonRpcResponse::error(id, error_codes::INTERNAL_ERROR, format!("{e:#}"));
        }
    };
    match serde_json::to_value(&view) {
        Ok(view) => JsonRpcResponse::success(id, serde_json::json!({ "view": view })),
        Err(e) => JsonRpcResponse::error(
            id,
            error_codes::INTERNAL_ERROR,
            format!("Could not encode the usage view: {e}"),
        ),
    }
}

/// `skills/list`: every skill this host can invoke, read by the loader the
/// window's skills screen reads (`brain::skills::load_all_skills`), in its
/// order (#3399). `a2a:read`: a skill is a prompt template, a look at it
/// writes nothing, and a read pairing already reads whole transcripts. A pick
/// runs as a turn, which rides `a2a:send` like any other.
pub fn handle_skills_list(id: serde_json::Value) -> JsonRpcResponse {
    let skills = crate::brain::skills::load_all_skills();
    match serde_json::to_value(&skills) {
        Ok(skills) => JsonRpcResponse::success(id, serde_json::json!({ "skills": skills })),
        Err(e) => JsonRpcResponse::error(
            id,
            error_codes::INTERNAL_ERROR,
            format!("Could not encode the skills: {e}"),
        ),
    }
}

/// `projects/list` params: the project whose sessions the detail shows.
#[derive(Deserialize, Default)]
struct ProjectsListParams {
    #[serde(default)]
    detail: Option<uuid::Uuid>,
}

/// `projects/update` params: one organizer write.
#[derive(Deserialize)]
struct ProjectsUpdateParams {
    action: crate::services::project_screen::ProjectAction,
}

/// `projects/list`: the project organizer, read here by the executor the
/// window's `/projects` runs (#3400). `a2a:manage`: the snapshot carries each
/// session's spend and working directory, which `usage/view` already keeps
/// behind the owner bar.
pub async fn handle_projects_list(
    id: serde_json::Value,
    params: serde_json::Value,
    service_context: ServiceContext,
) -> JsonRpcResponse {
    let p: ProjectsListParams = if params.is_null() {
        ProjectsListParams::default()
    } else {
        match serde_json::from_value(params) {
            Ok(p) => p,
            Err(e) => {
                return JsonRpcResponse::error(
                    id,
                    error_codes::INVALID_PARAMS,
                    format!("Invalid params: {e}"),
                );
            }
        }
    };
    let action = crate::services::project_screen::ProjectAction::Refresh { detail: p.detail };
    projects_answer(id, service_context, action).await
}

/// `projects/update`: one organizer write (create, delete, assign, unassign,
/// the bulk moves, archive) run here by the same executor, answered with the
/// organizer read back (#3400). `a2a:manage`: it writes the owner's ledger.
pub async fn handle_projects_update(
    id: serde_json::Value,
    params: serde_json::Value,
    service_context: ServiceContext,
) -> JsonRpcResponse {
    let p: ProjectsUpdateParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(e) => {
            return JsonRpcResponse::error(
                id,
                error_codes::INVALID_PARAMS,
                format!("Invalid params: {e}"),
            );
        }
    };
    projects_answer(id, service_context, p.action).await
}

/// Run one organizer action on this host's pool and answer its snapshot.
async fn projects_answer(
    id: serde_json::Value,
    service_context: ServiceContext,
    action: crate::services::project_screen::ProjectAction,
) -> JsonRpcResponse {
    let data =
        match crate::services::project_screen::run_on_pool(service_context.pool(), action).await {
            Ok(data) => data,
            Err(e) => {
                return JsonRpcResponse::error(id, error_codes::INTERNAL_ERROR, format!("{e:#}"));
            }
        };
    match serde_json::to_value(&data) {
        Ok(data) => JsonRpcResponse::success(id, serde_json::json!({ "projects": data })),
        Err(e) => JsonRpcResponse::error(
            id,
            error_codes::INTERNAL_ERROR,
            format!("Could not encode the projects: {e}"),
        ),
    }
}

/// `mission/decide` params: the inbox row and what to do with it.
#[derive(Deserialize)]
struct DecideParams {
    id: String,
    kind: crate::brain::mission_control::McInboxKind,
    decision: crate::brain::mission_control::decide::Decision,
}

/// `mission/decide`: apply or reject one of this host's RSI proposals with
/// the window's own `decide`, on this host's running registry and its own
/// `tools.toml`, `commands.toml` and skills dir (#3401). Answers the tool's
/// message. `a2a:manage`: an apply installs a tool, a command or a skill.
pub fn handle_mission_decide(
    id: serde_json::Value,
    params: serde_json::Value,
    agent_service: std::sync::Arc<crate::brain::agent::service::AgentService>,
) -> JsonRpcResponse {
    let p: DecideParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(e) => {
            return JsonRpcResponse::error(
                id,
                error_codes::INVALID_PARAMS,
                format!("Invalid params: {e}"),
            );
        }
    };
    match crate::brain::mission_control::decide::decide(
        agent_service.tool_registry().clone(),
        &p.id,
        &p.kind,
        p.decision,
    ) {
        Ok(message) => JsonRpcResponse::success(id, serde_json::json!({ "message": message })),
        Err(e) => JsonRpcResponse::error(id, error_codes::INTERNAL_ERROR, e),
    }
}
