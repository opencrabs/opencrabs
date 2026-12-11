//! The project organizer's reads and writes, one snapshot per action (#2669,
//! #3400).
//!
//! The window's `/projects` screen and the A2A host's `projects/list` /
//! `projects/update` run the same executor through [`run_on_pool`], so a
//! paired window organizes the host's ledger with the host's own service
//! calls rather than with a second copy that could drift. Every type here
//! travels as JSON, which is why each derives serde.

use std::path::Path;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::db::models::{Project, Session};
use crate::db::repository::SessionRepository;
use crate::db::{Database, Pool};
use crate::services::{ProjectService, ServiceContext};

/// One project row and its counts.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectRow {
    pub project: Project,
    pub sessions: i64,
    pub files: i64,
}

/// One read or write the organizer asks for. `Refresh` is the read; every
/// other variant writes the ledger, then reads it back.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ProjectAction {
    Refresh {
        detail: Option<Uuid>,
    },
    Create {
        name: String,
    },
    Delete {
        id: Uuid,
    },
    Assign {
        project_id: Uuid,
        session_id: Uuid,
    },
    Unassign {
        project_id: Uuid,
        session_id: Uuid,
    },
    AssignMany {
        project_id: Uuid,
        session_ids: Vec<Uuid>,
    },
    ClearMany {
        project_id: Uuid,
        session_ids: Vec<Uuid>,
    },
    ArchiveMany {
        project_id: Uuid,
        session_ids: Vec<Uuid>,
    },
}

/// Everything the organizer paints after one action.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectsData {
    pub rows: Vec<ProjectRow>,
    pub detail: Option<(Project, Vec<Session>)>,
    pub unassigned: Vec<Session>,
    pub assignable: Vec<Session>,
    pub notice: Option<String>,
}

/// Run `action` on `pool` and read the organizer back. The host answers
/// `projects/list` and `projects/update` from its own pool through this.
pub async fn run_on_pool(pool: Pool, action: ProjectAction) -> anyhow::Result<ProjectsData> {
    let service = ProjectService::new(ServiceContext::new(pool.clone()));
    let sessions = SessionRepository::new(pool);
    let mut detail_id = None;
    let notice = match action {
        ProjectAction::Refresh { detail } => {
            detail_id = detail;
            None
        }
        ProjectAction::Create { name } => {
            let name = name.trim().to_string();
            anyhow::ensure!(!name.is_empty(), "Project name cannot be empty");
            let project = service.create_project(name, None).await?;
            Some(format!("Project '{}' created", project.name))
        }
        ProjectAction::Delete { id } => {
            service.delete_project(id).await?;
            Some("Project deleted; its sessions are now unassigned".to_string())
        }
        ProjectAction::Assign {
            project_id,
            session_id,
        } => {
            service.assign_session(session_id, project_id).await?;
            detail_id = Some(project_id);
            Some("Session assigned to project".to_string())
        }
        ProjectAction::Unassign {
            project_id,
            session_id,
        } => {
            service.unassign_session(session_id).await?;
            detail_id = Some(project_id);
            Some("Session removed from project".to_string())
        }
        ProjectAction::AssignMany {
            project_id,
            session_ids,
        } => {
            service.get_project_required(project_id).await?;
            for session_id in &session_ids {
                service.assign_session(*session_id, project_id).await?;
            }
            detail_id = Some(project_id);
            Some(format!(
                "{} sessions assigned to project",
                session_ids.len()
            ))
        }
        ProjectAction::ClearMany {
            project_id,
            session_ids,
        } => {
            for session_id in &session_ids {
                service.unassign_session(*session_id).await?;
            }
            detail_id = Some(project_id);
            Some(format!(
                "{} sessions removed from their projects",
                session_ids.len()
            ))
        }
        ProjectAction::ArchiveMany {
            project_id,
            session_ids,
        } => {
            for session_id in &session_ids {
                sessions.archive(*session_id).await?;
            }
            detail_id = Some(project_id);
            Some(format!("{} sessions archived", session_ids.len()))
        }
    };

    let projects = service.list_projects().await?;
    let mut rows = Vec::with_capacity(projects.len());
    for project in projects {
        let stats = service.get_project_stats(project.id).await?;
        rows.push(ProjectRow {
            project,
            sessions: stats.session_count,
            files: stats.file_count,
        });
    }
    let detail = match detail_id {
        Some(id) => Some((
            service.get_project_required(id).await?,
            service.get_sessions_for_project(id).await?,
        )),
        None => None,
    };
    let unassigned = service.get_unassigned_sessions().await?;
    let assignable = service.get_assignable_sessions().await?;
    Ok(ProjectsData {
        rows,
        detail,
        unassigned,
        assignable,
        notice,
    })
}

/// Open the ledger at `db_path` and run `action` on it.
///
/// `Database::connect` runs pragmas and never migrations, so the organizer
/// cannot race the daemon that owns the schema. This is the local arm of
/// `CrabSource::projects`.
pub async fn run_at(db_path: &Path, action: ProjectAction) -> anyhow::Result<ProjectsData> {
    let db = Database::connect(db_path).await?;
    run_on_pool(db.pool().clone(), action).await
}
