//! Explicit [agent] defaults take precedence when creating a fresh channel session.

use crate::channels::session_init::create_channel_session;
use crate::config::profile::with_home_override_async;
use crate::db::Database;
use crate::services::{ServiceContext, SessionService};

#[tokio::test]
async fn explicit_default_beats_globally_most_recent_session_provider() {
    let home = tempfile::tempdir().expect("temp home");
    std::fs::write(
        home.path().join("config.toml"),
        r#"
[agent]
default_provider = "opencrabs"
default_model = "combo"

[providers.opencrabs]
enabled = true
default_model = "combo"

[providers.custom.inferhub]
enabled = true
api_key = "test-key"
base_url = "http://127.0.0.1:1/v1"
default_model = "combo/murah"
"#,
    )
    .expect("write isolated test config");

    with_home_override_async(home.path().to_path_buf(), async {
        let db = Database::connect_in_memory()
            .await
            .expect("in-memory db connect");
        db.run_migrations().await.expect("run migrations");
        let svc = SessionService::new(ServiceContext::new(db.pool().clone()));

        let recent = svc
            .create_session_with_provider(
                Some("recent inferhub session".to_string()),
                Some("inferhub".to_string()),
                Some("combo/murah".to_string()),
                None,
            )
            .await
            .expect("seed recent session");

        let created = create_channel_session(
            &svc,
            Some("Telegram: fresh [chat:test-default]".to_string()),
            None,
        )
        .await
        .expect("create fresh session");

        assert_ne!(created.id, recent.id);
        assert_eq!(created.provider_name.as_deref(), Some("opencrabs"));
        assert_eq!(created.model.as_deref(), Some("combo"));
    })
    .await;
}

#[tokio::test]
async fn recent_session_provider_is_inherited_without_explicit_default() {
    let home = tempfile::tempdir().expect("temp home");
    std::fs::write(
        home.path().join("config.toml"),
        r#"
[providers.custom.inferhub]
enabled = true
api_key = "test-key"
base_url = "http://127.0.0.1:1/v1"
default_model = "combo/murah"
"#,
    )
    .expect("write isolated test config");

    with_home_override_async(home.path().to_path_buf(), async {
        let db = Database::connect_in_memory()
            .await
            .expect("in-memory db connect");
        db.run_migrations().await.expect("run migrations");
        let svc = SessionService::new(ServiceContext::new(db.pool().clone()));

        let recent = svc
            .create_session_with_provider(
                Some("recent inferhub session".to_string()),
                Some("inferhub".to_string()),
                Some("combo/murah".to_string()),
                None,
            )
            .await
            .expect("seed recent session");

        let created = create_channel_session(
            &svc,
            Some("Telegram: fresh [chat:test-inherit]".to_string()),
            None,
        )
        .await
        .expect("create fresh session");

        assert_ne!(created.id, recent.id);
        assert_eq!(created.provider_name.as_deref(), Some("inferhub"));
        assert_eq!(created.model.as_deref(), Some("combo/murah"));
    })
    .await;
}
