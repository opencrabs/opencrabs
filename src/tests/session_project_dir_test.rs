//! A `/cd` moves ONLY the conversation it was typed in (owner ruling
//! 2026-11-30, reversal of #3036).
//!
//! Each session is isolated: it carries its own path. A topic is a session
//! inside a session (#2301), but the group is no longer one project for the
//! working directory: two conversations in one group legitimately work
//! different trees, so `/cd` moves the asked-for session's handle for this
//! turn and its row for the next process, and nothing else.

use crate::brain::agent::service::AgentService;
use crate::brain::provider::Provider;
use crate::db::Database;
use crate::db::repository::SessionRepository;
use crate::services::ServiceContext;
use crate::tests::agent_service_mocks::MockProvider;
use std::sync::Arc;
use uuid::Uuid;

/// An in-memory service plus the pool its rows live in. No global cwd is
/// touched by these tests: they call `apply_operator_cd`, so one test cannot
/// move what another one reads.
async fn service() -> (AgentService, SessionRepository) {
    let db = Database::connect_in_memory().await.unwrap();
    db.run_migrations().await.unwrap();
    let pool = db.pool().clone();
    let repo = SessionRepository::new(pool.clone());
    let context = ServiceContext::new(pool);
    let provider: Arc<dyn Provider> = Arc::new(MockProvider);
    (AgentService::new_for_test(provider, context).await, repo)
}

async fn session(repo: &SessionRepository, title: &str) -> Uuid {
    let row = crate::db::models::Session::new(Some(title.to_string()), None, None);
    let id = row.id;
    repo.create(&row).await.unwrap();
    id
}

/// A `/cd` on a parent moves that parent and NOT its topics.
#[tokio::test]
async fn a_cd_moves_only_the_session_asked_for() {
    let (svc, repo) = service().await;
    let parent = session(&repo, "project").await;
    let first = repo.create_topic(parent, "topic one").await.unwrap();
    let second = repo.create_topic(parent, "topic two").await.unwrap();

    let dir = std::path::PathBuf::from("/tmp/project-root");
    svc.apply_operator_cd(parent, &dir).await;

    assert_eq!(
        svc.get_working_directory_for_session(parent),
        dir,
        "the asked-for session reads the new directory"
    );
    for id in [first, second] {
        assert_ne!(
            svc.get_working_directory_for_session(id),
            dir,
            "topic {id} keeps its own directory"
        );
    }
    let row = crate::services::SessionService::new(svc.context().clone())
        .get_session_required(parent)
        .await
        .unwrap();
    assert_eq!(
        row.working_directory,
        Some(dir.display().to_string()),
        "and the row a resume reads carries it too"
    );
}

/// A `/cd` typed in a topic moves that topic and NOT the parent or its
/// siblings: the conversation is the unit, not the row the cursor was on.
#[tokio::test]
async fn a_cd_on_a_topic_leaves_the_family_alone() {
    let (svc, repo) = service().await;
    let parent = session(&repo, "project").await;
    let first = repo.create_topic(parent, "topic one").await.unwrap();
    let second = repo.create_topic(parent, "topic two").await.unwrap();

    let dir = std::path::PathBuf::from("/tmp/from-a-topic");
    svc.apply_operator_cd(second, &dir).await;

    assert_eq!(
        svc.get_working_directory_for_session(second),
        dir,
        "the topic moved"
    );
    for id in [parent, first] {
        assert_ne!(
            svc.get_working_directory_for_session(id),
            dir,
            "session {id} was not asked to move"
        );
    }
}

/// A session with no topics moves alone, and an unrelated session keeps its
/// own directory.
#[tokio::test]
async fn a_lone_session_moves_alone() {
    let (svc, repo) = service().await;
    let lonely = session(&repo, "on its own").await;
    let other = session(&repo, "somebody else").await;

    let dir = std::path::PathBuf::from("/tmp/lonely");
    svc.apply_operator_cd(lonely, &dir).await;

    assert_eq!(svc.get_working_directory_for_session(lonely), dir);
    assert_ne!(
        svc.get_working_directory_for_session(other),
        dir,
        "an unrelated session keeps its own directory"
    );
}
