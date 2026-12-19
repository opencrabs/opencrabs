//! Firecrawl Search Tool (#3191)
//!
//! Optional engine in the `web_search` fan-out. Registered only when
//! `[providers.web_search.firecrawl]` is enabled with a non-empty key
//! (the key itself lives in keys.toml). Key required, no keyless mode:
//! no query leaves the machine unless the user adds a key.
//!
//! One `POST https://api.firecrawl.dev/v2/search` with a Bearer key and
//! `{query, limit, origin}`. `origin` is Firecrawl's request-attribution
//! field: the server reads `req.body.origin` for logging and every official
//! SDK sends its own tag, so this carries `opencrabs`. Results come back in
//! `data.web[]` as `url`, `title`, `description`.

use super::error::{Result, ToolError};
use super::r#trait::{Tool, ToolCapability, ToolExecutionContext, ToolResult};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::Duration;

const DEFAULT_API_ROOT: &str = "https://api.firecrawl.dev";
const ORIGIN: &str = "opencrabs";
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(15);

/// Firecrawl web search tool. Requires an API key from firecrawl.dev.
pub struct FirecrawlSearchTool {
    api_key: String,
    /// Test seam so mockito can stand in for api.firecrawl.dev.
    api_root: String,
    timeout: Duration,
}

impl FirecrawlSearchTool {
    pub fn new(api_key: String) -> Self {
        Self {
            api_key,
            api_root: DEFAULT_API_ROOT.to_string(),
            timeout: DEFAULT_TIMEOUT,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_api_root(mut self, api_root: impl Into<String>) -> Self {
        self.api_root = api_root.into();
        self
    }

    #[cfg(test)]
    pub(crate) fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub(crate) fn search_url(&self) -> String {
        format!("{}/v2/search", self.api_root.trim_end_matches('/'))
    }
}

#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct FirecrawlSearchInput {
    pub(crate) query: String,
    #[serde(default = "default_max_results")]
    pub(crate) max_results: usize,
}

fn default_max_results() -> usize {
    5
}

/// Request body. `limit` is Firecrawl's result cap (1..=100); `origin`
/// tags the integration for attribution, the same field the official SDKs
/// send. Only the documented `{query, limit}` plus `origin` are sent.
#[derive(Debug, Serialize)]
pub(crate) struct FirecrawlRequest<'a> {
    pub(crate) query: &'a str,
    pub(crate) limit: usize,
    pub(crate) origin: &'a str,
}

#[derive(Debug, Deserialize)]
pub(crate) struct FirecrawlResponse {
    #[serde(default)]
    pub(crate) data: FirecrawlData,
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct FirecrawlData {
    #[serde(default)]
    pub(crate) web: Vec<FirecrawlWebResult>,
}

/// Only the fields we consume are declared; serde ignores the rest
/// (`position`, `category`, and the `images`/`news` sibling arrays).
#[derive(Debug, Deserialize)]
pub(crate) struct FirecrawlWebResult {
    #[serde(default)]
    pub(crate) url: Option<String>,
    #[serde(default)]
    pub(crate) title: Option<String>,
    #[serde(default)]
    pub(crate) description: Option<String>,
}

#[async_trait]
impl Tool for FirecrawlSearchTool {
    fn name(&self) -> &str {
        "firecrawl_search"
    }

    fn description(&self) -> &str {
        "Search the web with Firecrawl. Optional engine: only available when \
         configured with a key. Use `web_search` as the default (it fans out \
         across every configured engine, including this one when enabled); call \
         `firecrawl_search` directly when you specifically want Firecrawl results."
    }

    fn input_schema(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "Search query"
                },
                "max_results": {
                    "type": "integer",
                    "description": "Maximum number of results (default: 5)",
                    "default": 5,
                    "minimum": 1,
                    "maximum": 10
                }
            },
            "required": ["query"]
        })
    }

    fn capabilities(&self) -> Vec<ToolCapability> {
        vec![ToolCapability::Network]
    }

    fn requires_approval(&self) -> bool {
        false
    }

    fn validate_input(&self, input: &Value) -> Result<()> {
        let input: FirecrawlSearchInput = serde_json::from_value(input.clone())
            .map_err(|e| ToolError::InvalidInput(format!("Invalid input: {e}")))?;

        if input.query.trim().is_empty() {
            return Err(ToolError::InvalidInput("Query cannot be empty".to_string()));
        }

        if input.max_results == 0 || input.max_results > 10 {
            return Err(ToolError::InvalidInput(
                "max_results must be between 1 and 10".to_string(),
            ));
        }

        Ok(())
    }

    async fn execute(&self, input: Value, _context: &ToolExecutionContext) -> Result<ToolResult> {
        let input: FirecrawlSearchInput = serde_json::from_value(input)?;

        let body = FirecrawlRequest {
            query: &input.query,
            limit: input.max_results,
            origin: ORIGIN,
        };

        // Borrow the process-wide client (#2843); the deadline rides on the request.
        let response = crate::utils::http::shared()
            .post(self.search_url())
            .timeout(self.timeout)
            .header("Authorization", format!("Bearer {}", self.api_key))
            .header("Content-Type", "application/json")
            .json(&body)
            .send()
            .await
            .map_err(|e| ToolError::Execution(format!("Firecrawl search request failed: {e}")))?;

        if !response.status().is_success() {
            let status = response.status();
            let body = response.text().await.unwrap_or_default();
            return Ok(ToolResult::error(format!(
                "Firecrawl search failed with status {status}: {body}"
            )));
        }

        let firecrawl_response: FirecrawlResponse = response.json().await.map_err(|e| {
            ToolError::Execution(format!("Failed to parse Firecrawl response: {e}"))
        })?;

        let mut output = format!("Search results for: \"{}\"\n\n", input.query);

        let mut written = 0usize;
        for result in &firecrawl_response.data.web {
            let Some(url) = result
                .url
                .as_deref()
                .map(str::trim)
                .filter(|u| !u.is_empty())
            else {
                continue;
            };
            written += 1;
            let title = result
                .title
                .as_deref()
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .unwrap_or(url);
            output.push_str(&format!("{written}. {title}\n"));
            output.push_str(&format!("   URL: {url}\n"));
            if let Some(desc) = result
                .description
                .as_deref()
                .map(str::trim)
                .filter(|d| !d.is_empty())
            {
                output.push_str(&format!("   {desc}\n"));
            }
            output.push('\n');
        }

        if written == 0 {
            output.push_str("No results found. Try rephrasing your query.\n");
        }

        Ok(ToolResult::success(output))
    }
}
