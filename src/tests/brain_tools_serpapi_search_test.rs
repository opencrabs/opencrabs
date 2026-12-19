//! Tests for the optional SerpApi search engine (#3192).
//!
//! Off by default, key required (no keyless mode). When enabled with a key,
//! one GET to `/search` with `api_key`, `engine`, `q`, `num`. `engine`
//! defaults to google and can pick bing/yahoo/duckduckgo. Response parsing is
//! pinned to `organic_results[]` with `title`, `link`, `snippet`, and the
//! extras real payloads carry (`position`, `search_metadata`, `knowledge_graph`)
//! to prove the parser tolerates them.

use crate::brain::tools::Tool;
use crate::brain::tools::ToolCapability;
use crate::brain::tools::ToolExecutionContext;
use crate::brain::tools::serpapi_search::*;
use crate::brain::tools::web_search::WebSearchTool;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

fn ctx() -> ToolExecutionContext {
    ToolExecutionContext::new(Uuid::new_v4()).with_auto_approve(true)
}

fn make_tool() -> SerpApiSearchTool {
    SerpApiSearchTool::new("test-key".to_string(), "google".to_string())
}

fn recorded_results() -> serde_json::Value {
    json!({
        "search_metadata": { "id": "abc", "status": "Success" },
        "search_parameters": { "engine": "google", "q": "bridge" },
        "organic_results": [
            {
                "position": 1,
                "title": "SerpApi bridge",
                "link": "https://serpapi.example/bridge",
                "snippet": "It cost 40M according to SerpApi."
            },
            {
                "position": 2,
                "title": "Snippet only",
                "link": "https://serpapi.example/snippet",
                "snippet": "Uses the snippet field.",
                "date": "2 days ago"
            }
        ],
        "knowledge_graph": { "title": "Bridge" }
    })
}

fn ddg_html(title: &str, url: &str) -> String {
    format!(r#"<a class="result-link" href="{url}">{title}</a>"#)
}

#[test]
fn test_tool_name() {
    assert_eq!(make_tool().name(), "serpapi_search");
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
    let input: SerpApiSearchInput = serde_json::from_value(json!({ "query": "hello" })).unwrap();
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
    assert_eq!(make_tool().search_url(), "https://serpapi.com/search");
}

#[test]
fn test_engine_defaults_to_google_when_blank() {
    assert_eq!(make_tool().engine(), "google");
    let blank = SerpApiSearchTool::new("k".to_string(), "  ".to_string());
    assert_eq!(blank.engine(), "google");
    let bing = SerpApiSearchTool::new("k".to_string(), "bing".to_string());
    assert_eq!(bing.engine(), "bing");
}

/// Parser keeps title/link/snippet and ignores extras (position, date,
/// search_metadata, search_parameters, knowledge_graph).
#[test]
fn test_response_parsing() {
    let response: SerpApiResponse = serde_json::from_value(recorded_results()).unwrap();
    assert_eq!(response.organic_results.len(), 2);
    assert_eq!(
        response.organic_results[0].title.as_deref(),
        Some("SerpApi bridge")
    );
    assert_eq!(
        response.organic_results[0].link.as_deref(),
        Some("https://serpapi.example/bridge")
    );
    assert_eq!(
        response.organic_results[0].snippet.as_deref(),
        Some("It cost 40M according to SerpApi.")
    );
    assert_eq!(
        response.organic_results[1].snippet.as_deref(),
        Some("Uses the snippet field.")
    );
}

#[test]
fn test_response_without_organic_results_is_empty() {
    let response: SerpApiResponse = serde_json::from_value(json!({})).unwrap();
    assert!(response.organic_results.is_empty());

    let error_body: SerpApiResponse =
        serde_json::from_value(json!({ "error": "Invalid API key" })).unwrap();
    assert!(error_body.organic_results.is_empty());
}

async fn mock_serpapi(server: &mut mockito::Server, status: usize, body: &str) -> mockito::Mock {
    server
        .mock("GET", "/search")
        .match_query(mockito::Matcher::Regex(r"api_key=test-key".to_string()))
        .with_status(status)
        .with_header("content-type", "application/json")
        .with_body(body)
        .create_async()
        .await
}

#[tokio::test]
async fn request_sends_key_engine_query_and_num() {
    let mut server = mockito::Server::new_async().await;
    let mock = server
        .mock("GET", "/search")
        .match_query(mockito::Matcher::Regex(r"api_key=test-key".to_string()))
        .match_query(mockito::Matcher::Regex(r"engine=google".to_string()))
        .match_query(mockito::Matcher::Regex(r"q=bridge".to_string()))
        .match_query(mockito::Matcher::Regex(r"num=5".to_string()))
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
    assert!(result.output.contains("SerpApi bridge"));
    assert!(
        result
            .output
            .contains("URL: https://serpapi.example/bridge")
    );
    assert!(result.output.contains("Uses the snippet field."));
    mock.assert_async().await;
}

#[tokio::test]
async fn configured_engine_is_forwarded() {
    let mut server = mockito::Server::new_async().await;
    let mock = server
        .mock("GET", "/search")
        .match_query(mockito::Matcher::Regex(r"engine=bing".to_string()))
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(recorded_results().to_string())
        .create_async()
        .await;

    let tool = SerpApiSearchTool::new("test-key".to_string(), "bing".to_string())
        .with_api_root(server.url());
    let result = tool
        .execute(json!({ "query": "bridge" }), &ctx())
        .await
        .expect("execute");
    assert!(result.success, "got: {}", result.output);
    mock.assert_async().await;
}

#[tokio::test]
async fn non_2xx_is_a_failed_result() {
    let mut server = mockito::Server::new_async().await;
    let _mock = mock_serpapi(&mut server, 429, r#"{"error":"rate_limited"}"#).await;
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
    let _mock = mock_serpapi(&mut server, 200, "{not-json").await;
    let tool = make_tool().with_api_root(server.url());
    let err = tool
        .execute(json!({ "query": "bridge" }), &ctx())
        .await
        .expect_err("malformed JSON should fail parse");
    let msg = err.to_string();
    assert!(
        msg.contains("Failed to parse SerpApi response"),
        "got: {msg}"
    );
}

#[tokio::test]
async fn timeout_is_an_execution_error() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let tool = make_tool()
        .with_api_root(format!("http://{addr}"))
        .with_timeout(Duration::from_millis(80));
    let err = tool
        .execute(json!({ "query": "bridge" }), &ctx())
        .await
        .expect_err("timeout should fail the request");
    let msg = err.to_string();
    assert!(msg.contains("SerpApi search request failed"), "got: {msg}");
    drop(listener);
}

fn fanout_tool(serpapi: Option<SerpApiSearchTool>, ddg_base: &str) -> WebSearchTool {
    WebSearchTool::new(None, None, None, None, None, serpapi.map(Arc::new))
        .with_ddg_base_url(ddg_base)
}

#[tokio::test]
async fn fan_out_unconfigured_does_not_call_serpapi() {
    let mut ddg = mockito::Server::new_async().await;
    let ddg_mock = ddg
        .mock("GET", mockito::Matcher::Regex(r"^/lite/\?q=".to_string()))
        .with_status(200)
        .with_body(ddg_html("DDG bridge", "https://ddg.example/bridge"))
        .create_async()
        .await;
    let mut serpapi = mockito::Server::new_async().await;
    let serpapi_mock = serpapi
        .mock("GET", mockito::Matcher::Any)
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
    assert!(!result.output.contains("serpapi.example"));
    ddg_mock.assert_async().await;
    serpapi_mock.assert_async().await;
}

#[tokio::test]
async fn fan_out_configured_merges_recorded_serpapi_results() {
    let mut ddg = mockito::Server::new_async().await;
    let _ddg_mock = ddg
        .mock("GET", mockito::Matcher::Regex(r"^/lite/\?q=".to_string()))
        .with_status(200)
        .with_body(ddg_html("DDG bridge", "https://ddg.example/bridge"))
        .create_async()
        .await;
    let mut serpapi = mockito::Server::new_async().await;
    let serpapi_mock = mock_serpapi(&mut serpapi, 200, &recorded_results().to_string()).await;

    let tool = fanout_tool(Some(make_tool().with_api_root(serpapi.url())), &ddg.url());
    let result = tool
        .execute(json!({ "query": "bridge" }), &ctx())
        .await
        .expect("execute");
    assert!(result.success, "got: {}", result.output);
    assert!(result.output.contains("DDG bridge"));
    assert!(result.output.contains("SerpApi bridge"));
    assert!(result.output.contains("https://serpapi.example/bridge"));
    serpapi_mock.assert_async().await;
}

#[tokio::test]
async fn fan_out_still_answers_when_serpapi_returns_429() {
    let mut ddg = mockito::Server::new_async().await;
    let _ddg_mock = ddg
        .mock("GET", mockito::Matcher::Regex(r"^/lite/\?q=".to_string()))
        .with_status(200)
        .with_body(ddg_html("DDG bridge", "https://ddg.example/bridge"))
        .create_async()
        .await;
    let mut serpapi = mockito::Server::new_async().await;
    let _serpapi_mock = mock_serpapi(&mut serpapi, 429, r#"{"error":"rate_limited"}"#).await;

    let tool = fanout_tool(Some(make_tool().with_api_root(serpapi.url())), &ddg.url());
    let result = tool
        .execute(json!({ "query": "bridge" }), &ctx())
        .await
        .expect("execute");
    assert!(result.success, "got: {}", result.output);
    assert!(result.output.contains("DDG bridge"));
    assert!(!result.output.contains("rate_limited"));
}

#[tokio::test]
async fn fan_out_still_answers_when_serpapi_times_out() {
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

// ---- Registration gating: off unless enabled AND keyed (#3192) ----

use crate::brain::tools::registry::ToolRegistry;
use crate::cli::tool_setup::register_core_agent_tools;
use crate::config::{Config, ProviderConfig, WebSearchProviders};
use crate::db::Database;

fn serpapi_config(enabled: bool, api_key: Option<&str>, engine: Option<&str>) -> Config {
    let mut config = Config::default();
    config.providers.web_search = Some(WebSearchProviders {
        serpapi: api_key.map(|k| ProviderConfig {
            enabled,
            api_key: Some(k.to_string()),
            engine: engine.map(str::to_string),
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
async fn serpapi_registers_only_when_enabled_and_keyed() {
    let registry = gated_registry(&serpapi_config(true, Some("k"), None)).await;
    assert!(registry.has_tool("serpapi_search"));
    assert!(registry.has_tool("web_search"));

    let registry = gated_registry(&serpapi_config(true, Some("k"), Some("bing"))).await;
    assert!(registry.has_tool("serpapi_search"));

    let registry = gated_registry(&serpapi_config(true, Some(""), None)).await;
    assert!(!registry.has_tool("serpapi_search"));

    let registry = gated_registry(&serpapi_config(false, Some("k"), None)).await;
    assert!(!registry.has_tool("serpapi_search"));

    let registry = gated_registry(&serpapi_config(true, None, None)).await;
    assert!(!registry.has_tool("serpapi_search"));
    assert!(registry.has_tool("web_search"));
}
