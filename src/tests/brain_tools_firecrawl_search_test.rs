//! Tests for the optional Firecrawl search engine (#3191).
//!
//! Off by default, key required (no keyless mode). When enabled with a key,
//! one POST to `/v2/search` with a Bearer key and `{query, limit, origin}`.
//! Response parsing is pinned to `data.web[]` with `url`, `title`,
//! `description`, and the extras real payloads carry (`position`, `category`,
//! sibling `images`/`news` arrays) to prove the parser tolerates them.

use crate::brain::tools::Tool;
use crate::brain::tools::ToolCapability;
use crate::brain::tools::ToolExecutionContext;
use crate::brain::tools::firecrawl_search::*;
use crate::brain::tools::web_search::WebSearchTool;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

fn ctx() -> ToolExecutionContext {
    ToolExecutionContext::new(Uuid::new_v4()).with_auto_approve(true)
}

fn make_tool() -> FirecrawlSearchTool {
    FirecrawlSearchTool::new("test-key".to_string())
}

fn recorded_results() -> serde_json::Value {
    json!({
        "success": true,
        "data": {
            "web": [
                {
                    "url": "https://firecrawl.example/bridge",
                    "title": "Firecrawl bridge",
                    "description": "It cost 40M according to Firecrawl.",
                    "position": 1,
                    "category": "news"
                },
                {
                    "url": "https://firecrawl.example/desc",
                    "title": "Description only",
                    "description": "Uses the description field."
                }
            ],
            "images": [],
            "news": []
        }
    })
}

fn ddg_html(title: &str, url: &str) -> String {
    format!(r#"<a class="result-link" href="{url}">{title}</a>"#)
}

#[test]
fn test_tool_name() {
    assert_eq!(make_tool().name(), "firecrawl_search");
}

#[test]
fn test_tool_capabilities() {
    let caps = make_tool().capabilities();
    assert_eq!(caps.len(), 1);
    assert!(matches!(caps[0], ToolCapability::Network));
}

#[test]
fn test_tool_no_approval_required() {
    assert!(!make_tool().requires_approval());
}

#[test]
fn test_validate_valid_and_invalid_input() {
    let tool = make_tool();
    assert!(tool.validate_input(&json!({ "query": "rust" })).is_ok());
    assert!(tool.validate_input(&json!({ "query": "" })).is_err());
    assert!(tool.validate_input(&json!({ "max_results": 5 })).is_err());
    assert!(
        tool.validate_input(&json!({ "query": "q", "max_results": 0 }))
            .is_err()
    );
    assert!(
        tool.validate_input(&json!({ "query": "q", "max_results": 11 }))
            .is_err()
    );
}

#[test]
fn test_default_deserialization() {
    let input: FirecrawlSearchInput = serde_json::from_value(json!({ "query": "hello" })).unwrap();
    assert_eq!(input.query, "hello");
    assert_eq!(input.max_results, 5);
}

#[test]
fn test_schema_has_query_and_max_results() {
    let schema = make_tool().input_schema();
    let required = schema["required"].as_array().expect("required array");
    assert!(required.iter().any(|v| v.as_str() == Some("query")));
    let props = schema.get("properties").unwrap();
    for key in ["query", "max_results"] {
        assert!(props.get(key).is_some(), "schema must expose {key}");
    }
}

#[test]
fn test_search_url() {
    assert_eq!(
        make_tool().search_url(),
        "https://api.firecrawl.dev/v2/search"
    );
}

/// Parser keeps url/title/description and ignores extras (position,
/// category, sibling images/news arrays).
#[test]
fn test_response_parsing() {
    let response: FirecrawlResponse = serde_json::from_value(recorded_results()).unwrap();
    assert_eq!(response.data.web.len(), 2);
    assert_eq!(
        response.data.web[0].url.as_deref(),
        Some("https://firecrawl.example/bridge")
    );
    assert_eq!(
        response.data.web[0].title.as_deref(),
        Some("Firecrawl bridge")
    );
    assert_eq!(
        response.data.web[0].description.as_deref(),
        Some("It cost 40M according to Firecrawl.")
    );
    assert_eq!(
        response.data.web[1].description.as_deref(),
        Some("Uses the description field.")
    );
}

#[test]
fn test_response_without_data_is_empty() {
    let response: FirecrawlResponse = serde_json::from_value(json!({})).unwrap();
    assert!(response.data.web.is_empty());

    let response: FirecrawlResponse =
        serde_json::from_value(json!({ "success": true, "data": {} })).unwrap();
    assert!(response.data.web.is_empty());
}

async fn mock_firecrawl(server: &mut mockito::Server, status: usize, body: &str) -> mockito::Mock {
    server
        .mock("POST", "/v2/search")
        .match_header("authorization", "Bearer test-key")
        .with_status(status)
        .with_header("content-type", "application/json")
        .with_body(body)
        .create_async()
        .await
}

#[tokio::test]
async fn keyed_request_sends_bearer_origin_and_body() {
    let mut server = mockito::Server::new_async().await;
    let mock = server
        .mock("POST", "/v2/search")
        .match_header("authorization", "Bearer test-key")
        .match_header("content-type", "application/json")
        .match_body(mockito::Matcher::Json(json!({
            "query": "bridge",
            "limit": 5,
            "origin": "opencrabs"
        })))
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(recorded_results().to_string())
        .create_async()
        .await;

    let tool = make_tool().with_api_root(server.url());
    let result = tool
        .execute(json!({ "query": "bridge" }), &ctx())
        .await
        .expect("execute");
    assert!(result.success, "got: {}", result.output);
    assert!(result.output.contains("Firecrawl bridge"));
    assert!(
        result
            .output
            .contains("URL: https://firecrawl.example/bridge")
    );
    assert!(result.output.contains("Uses the description field."));
    mock.assert_async().await;
}

#[tokio::test]
async fn non_2xx_is_a_failed_result() {
    let mut server = mockito::Server::new_async().await;
    let _mock = mock_firecrawl(&mut server, 429, r#"{"error":"rate_limited"}"#).await;
    let tool = make_tool().with_api_root(server.url());
    let result = tool
        .execute(json!({ "query": "bridge" }), &ctx())
        .await
        .expect("execute");
    assert!(!result.success);
    let err = result.error.as_deref().unwrap_or("");
    assert!(
        err.contains("429"),
        "got output={} error={err}",
        result.output
    );
}

#[tokio::test]
async fn malformed_json_is_an_execution_error() {
    let mut server = mockito::Server::new_async().await;
    let _mock = mock_firecrawl(&mut server, 200, "{not-json").await;
    let tool = make_tool().with_api_root(server.url());
    let err = tool
        .execute(json!({ "query": "bridge" }), &ctx())
        .await
        .expect_err("malformed JSON should fail parse");
    let msg = err.to_string();
    assert!(
        msg.contains("Failed to parse Firecrawl response"),
        "got: {msg}"
    );
}

#[tokio::test]
async fn timeout_is_an_execution_error() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    // Keep the listener alive but never accept, so the HTTP handshake cannot
    // complete before the short client timeout.
    let tool = make_tool()
        .with_api_root(format!("http://{addr}"))
        .with_timeout(Duration::from_millis(80));
    let err = tool
        .execute(json!({ "query": "bridge" }), &ctx())
        .await
        .expect_err("timeout should fail the request");
    let msg = err.to_string();
    assert!(
        msg.contains("Firecrawl search request failed"),
        "got: {msg}"
    );
    drop(listener);
}

fn fanout_tool(firecrawl: Option<FirecrawlSearchTool>, ddg_base: &str) -> WebSearchTool {
    WebSearchTool::new(None, None, None, None, firecrawl.map(Arc::new), None)
        .with_ddg_base_url(ddg_base)
}

#[tokio::test]
async fn fan_out_unconfigured_does_not_call_firecrawl() {
    let mut ddg = mockito::Server::new_async().await;
    let ddg_mock = ddg
        .mock("GET", mockito::Matcher::Regex(r"^/lite/\?q=".to_string()))
        .with_status(200)
        .with_body(ddg_html("DDG bridge", "https://ddg.example/bridge"))
        .create_async()
        .await;
    let mut firecrawl = mockito::Server::new_async().await;
    let firecrawl_mock = firecrawl
        .mock("POST", mockito::Matcher::Any)
        .expect(0)
        .create_async()
        .await;

    let tool = fanout_tool(None, &ddg.url());
    let result = tool
        .execute(json!({ "query": "bridge" }), &ctx())
        .await
        .expect("execute");
    assert!(result.success, "got: {}", result.output);
    assert!(result.output.contains("DDG bridge"));
    assert!(!result.output.contains("firecrawl.example"));
    ddg_mock.assert_async().await;
    firecrawl_mock.assert_async().await;
}

#[tokio::test]
async fn fan_out_configured_merges_recorded_firecrawl_results() {
    let mut ddg = mockito::Server::new_async().await;
    let _ddg_mock = ddg
        .mock("GET", mockito::Matcher::Regex(r"^/lite/\?q=".to_string()))
        .with_status(200)
        .with_body(ddg_html("DDG bridge", "https://ddg.example/bridge"))
        .create_async()
        .await;
    let mut firecrawl = mockito::Server::new_async().await;
    let firecrawl_mock = mock_firecrawl(&mut firecrawl, 200, &recorded_results().to_string()).await;

    let tool = fanout_tool(Some(make_tool().with_api_root(firecrawl.url())), &ddg.url());
    let result = tool
        .execute(json!({ "query": "bridge" }), &ctx())
        .await
        .expect("execute");
    assert!(result.success, "got: {}", result.output);
    assert!(result.output.contains("DDG bridge"));
    assert!(result.output.contains("Firecrawl bridge"));
    assert!(result.output.contains("https://firecrawl.example/bridge"));
    firecrawl_mock.assert_async().await;
}

#[tokio::test]
async fn fan_out_still_answers_when_firecrawl_returns_429() {
    let mut ddg = mockito::Server::new_async().await;
    let _ddg_mock = ddg
        .mock("GET", mockito::Matcher::Regex(r"^/lite/\?q=".to_string()))
        .with_status(200)
        .with_body(ddg_html("DDG bridge", "https://ddg.example/bridge"))
        .create_async()
        .await;
    let mut firecrawl = mockito::Server::new_async().await;
    let _firecrawl_mock = mock_firecrawl(&mut firecrawl, 429, r#"{"error":"rate_limited"}"#).await;

    let tool = fanout_tool(Some(make_tool().with_api_root(firecrawl.url())), &ddg.url());
    let result = tool
        .execute(json!({ "query": "bridge" }), &ctx())
        .await
        .expect("execute");
    assert!(result.success, "got: {}", result.output);
    assert!(result.output.contains("DDG bridge"));
    assert!(!result.output.contains("rate_limited"));
}

#[tokio::test]
async fn fan_out_still_answers_when_firecrawl_times_out() {
    let mut ddg = mockito::Server::new_async().await;
    let _ddg_mock = ddg
        .mock("GET", mockito::Matcher::Regex(r"^/lite/\?q=".to_string()))
        .with_status(200)
        .with_body(ddg_html("DDG bridge", "https://ddg.example/bridge"))
        .create_async()
        .await;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");

    let tool = fanout_tool(
        Some(
            make_tool()
                .with_api_root(format!("http://{addr}"))
                .with_timeout(Duration::from_millis(80)),
        ),
        &ddg.url(),
    );
    let result = tool
        .execute(json!({ "query": "bridge" }), &ctx())
        .await
        .expect("execute");
    assert!(result.success, "got: {}", result.output);
    assert!(result.output.contains("DDG bridge"));
    drop(listener);
}

// ---- Registration gating: off unless enabled AND keyed (#3191) ----

use crate::brain::tools::registry::ToolRegistry;
use crate::cli::tool_setup::register_core_agent_tools;
use crate::config::{Config, ProviderConfig, WebSearchProviders};
use crate::db::Database;

fn firecrawl_config(enabled: bool, api_key: Option<&str>) -> Config {
    let mut config = Config::default();
    config.providers.web_search = Some(WebSearchProviders {
        firecrawl: api_key.map(|k| ProviderConfig {
            enabled,
            api_key: Some(k.to_string()),
            ..Default::default()
        }),
        ..Default::default()
    });
    config
}

async fn gated_registry(config: &Config) -> Arc<ToolRegistry> {
    let db = Database::connect_in_memory().await.expect("in-memory db");
    db.run_migrations().await.expect("migrations");
    let registry = Arc::new(ToolRegistry::new());
    let _subagent_manager = register_core_agent_tools(&registry, &db, config, false);
    registry
}

#[tokio::test]
async fn firecrawl_registers_only_when_enabled_and_keyed() {
    let registry = gated_registry(&firecrawl_config(true, Some("k"))).await;
    assert!(registry.has_tool("firecrawl_search"));
    assert!(registry.has_tool("web_search"));

    let registry = gated_registry(&firecrawl_config(true, Some(""))).await;
    assert!(!registry.has_tool("firecrawl_search"));

    let registry = gated_registry(&firecrawl_config(false, Some("k"))).await;
    assert!(!registry.has_tool("firecrawl_search"));

    let registry = gated_registry(&firecrawl_config(true, None)).await;
    assert!(!registry.has_tool("firecrawl_search"));
    assert!(registry.has_tool("web_search"));
}
