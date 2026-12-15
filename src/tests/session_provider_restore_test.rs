//! Guard tests for #704 and #3441: `ensure_session_provider_restored` must
//! restore a session's saved provider AND model before a turn, but must never
//! touch a session that already has a provider entry or has nothing saved.
//!
//! #3441: the old contract treated "saved provider equals the global default"
//! as a full no-op, which left `session_models` empty. Every display getter
//! then fell back to the provider's DEFAULT model, so a same-provider session
//! never showed its own saved pick. The match path must pin the provider and
//! install the saved model.
//!
//! The "actually creates and registers a DIFFERENT saved provider" path needs
//! a real config with a named provider and is exercised manually / by
//! integration; these lock the guards and the same-provider model install.

use crate::brain::agent::service::AgentService;
use crate::brain::provider::Provider;
use crate::db::Database;
use crate::services::ServiceContext;
use crate::tests::agent_service_mocks::MockProvider;
use std::sync::Arc;
use uuid::Uuid;

async fn make_service() -> AgentService {
    let db = Database::connect_in_memory().await.unwrap();
    db.run_migrations().await.unwrap();
    let context = ServiceContext::new(db.pool().clone());
    let provider: Arc<dyn Provider> = Arc::new(MockProvider);
    AgentService::new_for_test(provider, context).await
}

/// No saved provider → nothing to restore; the session resolves to the global
/// default unchanged.
#[tokio::test]
async fn no_saved_provider_is_a_noop() {
    let svc = make_service().await;
    let sid = Uuid::new_v4();
    svc.ensure_session_provider_restored(sid, None, None).await;
    assert_eq!(svc.provider_name_for_session(sid), "mock");
}

/// Saved provider equals the global default but the saved MODEL differs:
/// the model must be installed, not skipped (#3441). The old no-op left
/// `session_models` empty and the display showed "mock-model" forever.
#[tokio::test]
async fn saved_provider_matching_global_installs_the_saved_model() {
    let svc = make_service().await;
    let sid = Uuid::new_v4();
    svc.ensure_session_provider_restored(sid, Some("mock"), Some("other-model"))
        .await;
    assert_eq!(svc.provider_name_for_session(sid), "mock");
    assert_eq!(svc.provider_model_for_session(sid), "other-model");
}

/// Saved provider equals the global default with no saved model: the
/// provider's own default is the honest answer, installed as the pick.
#[tokio::test]
async fn saved_provider_matching_global_without_model_uses_the_default() {
    let svc = make_service().await;
    let sid = Uuid::new_v4();
    svc.ensure_session_provider_restored(sid, Some("mock"), None)
        .await;
    assert_eq!(svc.provider_name_for_session(sid), "mock");
    assert_eq!(svc.provider_model_for_session(sid), "mock-model");
}

/// A session that already has a registered provider is never re-restored, so a
/// stale saved name can't clobber the live per-session pin.
#[tokio::test]
async fn already_registered_session_is_not_touched() {
    let svc = make_service().await;
    let sid = Uuid::new_v4();
    let provider: Arc<dyn Provider> = Arc::new(MockProvider);
    svc.swap_provider_for_session(sid, provider, "pinned-model".to_string());

    // Even asked to restore a DIFFERENT provider, the existing entry wins:
    // ensure_* must not create providers by name when one is already registered.
    svc.ensure_session_provider_restored(sid, Some("some-other-provider"), Some("x"))
        .await;

    assert_eq!(svc.provider_name_for_session(sid), "mock");
    assert_eq!(svc.provider_model_for_session(sid), "pinned-model");
}
