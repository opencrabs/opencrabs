//! SerpApi Search Tool (#3192)
//!
//! Optional engine in the `web_search` fan-out. Registered only when
//! `[providers.web_search.serpapi]` is enabled with a non-empty key (the key
//! itself lives in keys.toml). Key required, no keyless mode.
//!
//! One `GET https://serpapi.com/search` with `api_key`, `engine`, `q`, `num`.
//! `engine` picks the SERP backend (default "google"; "bing", "yahoo",
//! "duckduckgo" and others are available), which is the capability Serper
//! does not cover. Results come back in `organic_results[]` as `title`,
//! `link`, `snippet`.

use super::error::{Result, ToolError};
use super::r#trait::{Tool, ToolCapability, ToolExecutionContext, ToolResult};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::Duration;

const DEFAULT_API_ROOT: &str = "https://serpapi.com";
const DEFAULT_ENGINE: &str = "google";
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(15);

/// SerpApi web search tool. Requires an API key from serpapi.com.
pub struct SerpApiSearchTool {
    api_key: String,
    engine: String,
    /// Test seam so mockito can stand in for serpapi.com.
    api_root: String,
    timeout: Duration,
}

impl SerpApiSearchTool {
    pub fn new(api_key: String, engine: String) -> Self {
        let engine = engine.trim();
        Self {
            api_key,
            engine: if engine.is_empty() {
                DEFAULT_ENGINE.to_string()
            } else {
                engine.to_string()
            },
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
        format!("{}/search", self.api_root.trim_end_matches('/'))
    }

    #[cfg(test)]
    pub(crate) fn engine(&self) -> &str {
        &self.engine
    }
}

#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct SerpApiSearchInput {
    pub(crate) query: String,
    #[serde(default = "default_max_results")]
    pub(crate) max_results: usize,
}

fn default_max_results() -> usize {
    5
}

#[derive(Debug, Deserialize)]
pub(crate) struct SerpApiResponse {
    #[serde(default)]
    pub(crate) organic_results: Vec<SerpApiOrganic>,
}

/// Only the fields we consume are declared; serde ignores the rest
/// (`position`, `date`, `sitelinks`, `search_metadata`, `search_parameters`,
/// `knowledge_graph`, ...).
#[derive(Debug, Deserialize)]
pub(crate) struct SerpApiOrganic {
    #[serde(default)]
    pub(crate) title: Option<String>,
    #[serde(default)]
    pub(crate) link: Option<String>,
    #[serde(default)]
    pub(crate) snippet: Option<String>,
}

#[async_trait]
impl Tool for SerpApiSearchTool {
    fn name(&self) -> &str {
        "serpapi_search"
    }

    fn description(&self) -> &str {
        "Search the web with SerpApi (Google by default, or Bing/Yahoo/DuckDuckGo \
         via the configured engine). Optional engine: only available when \
         configured with a key. Use `web_search` as the default (it fans out \
         across every configured engine, including this one when enabled); call \
         `serpapi_search` directly when you specifically want SerpApi results \
         from a non-Google SERP."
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
        let input: SerpApiSearchInput = serde_json::from_value(input.clone())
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
        let input: SerpApiSearchInput = serde_json::from_value(input)?;

        let num = input.max_results.to_string();

        // Borrow the process-wide client (#2843); the deadline rides on the request.
        let response = crate::utils::http::shared()
            .get(self.search_url())
            .timeout(self.timeout)
            .query(&[
                ("api_key", self.api_key.as_str()),
                ("engine", self.engine.as_str()),
                ("q", input.query.as_str()),
                ("num", num.as_str()),
            ])
            .send()
            .await
            .map_err(|e| ToolError::Execution(format!("SerpApi search request failed: {e}")))?;

        if !response.status().is_success() {
            let status = response.status();
            let body = response.text().await.unwrap_or_default();
            return Ok(ToolResult::error(format!(
                "SerpApi search failed with status {status}: {body}"
            )));
        }

        let serpapi_response: SerpApiResponse = response
            .json()
            .await
            .map_err(|e| ToolError::Execution(format!("Failed to parse SerpApi response: {e}")))?;

        let mut output = format!("Search results for: \"{}\"\n\n", input.query);

        let mut written = 0usize;
        for result in &serpapi_response.organic_results {
            let Some(url) = result
                .link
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
                .snippet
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
