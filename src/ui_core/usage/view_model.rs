//! Plain-data view model for the usage dashboard.
//!
//! Every presentation decision that is not terminal geometry lives here:
//! formatted money and token cells, estimate (`~`) markers, bar ratios,
//! cache hit-rate bands, date slicing, variant alias filtering and the
//! breakdown footnotes. A terminal renderer and a GUI renderer both consume
//! these rows and cannot drift on what the numbers say, only on how they
//! paint them. No ratatui, no crossterm, no terminal types.

use super::data::{
    DashboardData, ModelEntry, Period, fmt_cost, fmt_tokens, is_cosmetic_alias_of_parent,
    normalize_model_for_grouping,
};
use crate::VERSION;
use serde::{Deserialize, Serialize};

/// Focusable cards in the dashboard, in focus order: 0 daily, 1 project,
/// 2 model, 3 tools, 4 activity, 5 cache. The layout consumes this as the
/// grid shape, so the count has one owner (here) and every renderer and
/// key handler follows it.
pub const USAGE_CARD_COUNT: usize = 6;

/// Desktop chart and card limits. The full rows stay available to the TUI and
/// to the desktop's per-card expansion controls.
pub const DAILY_CHART_CAP: usize = 14;
pub const PROJECT_CARD_CAP: usize = 10;
pub const MODEL_CARD_CAP: usize = 10;
pub const TOOL_CARD_CAP: usize = 8;

/// The exact rolling-window language shown beside the desktop period tabs.
pub fn window_label(period: Period) -> &'static str {
    match period {
        Period::Today => "Last 24 hours",
        Period::Week => "Rolling 7 days",
        Period::Month => "Rolling 30 days",
        Period::AllTime => "All time",
    }
}

/// Traffic-light band for a cache hit rate. Thresholds match the terminal
/// card: high >= 60%, mid >= 30%, low below that. Renderers map the band to
/// their own palette, so both stay in agreement on WHICH rates are bad.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HitBand {
    High,
    Mid,
    Low,
}

impl HitBand {
    fn from_pct(p: f64) -> Self {
        if p >= 60.0 {
            HitBand::High
        } else if p >= 30.0 {
            HitBand::Mid
        } else {
            HitBand::Low
        }
    }
}

/// Money cell with the default-table estimate marker (#1717): `~` in front
/// when the price came from the fallback table, so an estimate is never
/// read as a quoted rate.
fn money(cost: f64, estimated: bool) -> String {
    if estimated {
        format!("~{}", fmt_cost(cost))
    } else {
        fmt_cost(cost)
    }
}

/// The whole dashboard's prepared content for one period.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsageViewModel {
    pub period_label: String,
    pub version: String,
    pub summary: SummaryView,
    pub daily: Vec<DailyRow>,
    pub projects: Vec<ProjectRow>,
    pub models: Vec<ModelRow>,
    pub tools: Vec<ToolRow>,
    pub activities: Vec<ActivityRow>,
    pub cache: Option<CacheView>,
    #[serde(default)]
    pub window_label: String,
    /// Recent days in chronological order. `daily` remains newest-first for
    /// the TUI and older paired hosts.
    #[serde(default)]
    pub daily_chart: Vec<DailyRow>,
    #[serde(default)]
    pub daily_older_count: usize,
    #[serde(default)]
    pub projects_remainder: Option<RemainderRow>,
    #[serde(default)]
    pub models_remainder: Option<RemainderRow>,
    #[serde(default)]
    pub tools_remainder: Option<RemainderRow>,
}

/// Aggregate context for rows hidden behind a desktop card's cap. Fields that
/// do not apply to a section stay `None` instead of displaying invented zeros.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemainderRow {
    pub count: usize,
    #[serde(default)]
    pub cost_str: Option<String>,
    #[serde(default)]
    pub tokens_str: Option<String>,
    #[serde(default)]
    pub calls_str: Option<String>,
}

/// Pinned summary bar cells.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SummaryView {
    pub tokens_str: String,
    /// Total cost, `~`-prefixed when any By Model row is an estimate (#2249).
    pub cost_str: String,
    pub sessions_str: String,
    pub calls_str: String,
    /// `(N% unpriced)` marker, `None` when the ledger has no unpriced tokens.
    pub unpriced_marker: Option<String>,
}

/// One Daily Activity row, most recent day first. `bar_ratio` is this
/// day's tokens over the busiest day (0.0-1.0); renderers scale it to
/// their own bar width.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DailyRow {
    pub short_date: String,
    pub tokens_str: String,
    pub bar_ratio: f64,
    #[serde(default)]
    pub tokens: i64,
    #[serde(default)]
    pub cost: f64,
    #[serde(default)]
    pub calls: i64,
}

/// One By Project row with its display cells.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectRow {
    pub name: String,
    pub cost_str: String,
    pub tokens_str: String,
    pub sessions_str: String,
}

/// One By Model parent row. Variants are already filtered: cosmetic
/// aliases of the parent (separator/case differences only) are dropped,
/// because they duplicate the parent line without adding information.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelRow {
    pub name: String,
    pub cost_str: String,
    pub estimated: bool,
    pub tokens_str: String,
    pub calls_str: String,
    /// `NN% cache` when the ledger recorded a split for this model, `None`
    /// renders blank rather than an unmeasured zero (#2027).
    pub cache_cell: Option<String>,
    pub variants: Vec<ModelVariantRow>,
}

/// One quantization variant row under a parent model.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelVariantRow {
    pub name: String,
    pub cost_str: String,
    pub tokens_str: String,
    pub calls_str: String,
}

/// One Core Tools row. `bar_ratio` is this tool's calls over the top
/// tool's calls.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolRow {
    pub name: String,
    pub call_count: i64,
    pub bar_ratio: f64,
}

/// One By Activity row with its display cells. The raw cost and pct ride
/// along because column-width fitting measures the widest raw value, which
/// can exceed the rounded display string.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActivityRow {
    pub category: String,
    pub cost: f64,
    pub cost_str: String,
    pub turns: i64,
    pub one_shot_pct: f64,
    /// `NN%` one-shot share as displayed.
    pub one_shot_str: String,
    pub bar_ratio: f64,
}

/// Cache Efficiency card content, both the compact header view and the
/// price breakdown the Enter key opens (#2027).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CacheView {
    pub overall_pct: f64,
    pub overall_band: HitBand,
    /// Per-model rows, highest hit-rate first (as recorded).
    pub models: Vec<CacheModelRow>,
    /// `X / Y cached` line for ledgers with no per-model rows.
    pub fallback_line: Option<String>,
    /// TOTAL row cells of the price breakdown.
    pub total: BreakdownTotal,
    /// `NN% of input tokens were cache reads; writes cost $X on top`.
    pub footnote1: String,
    /// Static column legend under the breakdown.
    pub footnote2: String,
}

/// One per-model row: the card's `model … NN%` line and the breakdown's
/// money cells, `~`-marked when the rate is the default-table estimate.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CacheModelRow {
    pub model: String,
    pub hit_pct: f64,
    pub band: HitBand,
    pub cached_str: String,
    /// `~$0.12` cache-read rate per million.
    pub rate_str: String,
    pub read_str: String,
    pub full_rate_str: String,
    pub saved_str: String,
    pub estimated: bool,
}

/// Summed money cells for the breakdown's TOTAL row.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BreakdownTotal {
    pub cached_str: String,
    pub read_str: String,
    pub full_rate_str: String,
    pub saved_str: String,
}

impl UsageViewModel {
    /// Prepare the whole dashboard from one data fetch. Cheap: formatting
    /// only, no I/O, so renderers may call it per draw.
    pub fn build(data: &DashboardData, period: Period) -> Self {
        let daily = Self::build_daily(&data.daily);
        let (daily_chart, daily_older_count) = Self::build_daily_chart(&daily);
        Self {
            period_label: period.label().to_string(),
            version: VERSION.to_string(),
            summary: Self::build_summary(data),
            daily,
            projects: Self::build_projects(&data.projects),
            models: Self::build_models(&data.models),
            tools: Self::build_tools(&data.tools),
            activities: Self::build_activities(&data.activities),
            cache: data.cache.as_ref().map(Self::build_cache),
            window_label: window_label(period).to_string(),
            daily_chart,
            daily_older_count,
            projects_remainder: Self::build_projects_remainder(&data.projects),
            models_remainder: Self::build_models_remainder(&data.models),
            tools_remainder: Self::build_tools_remainder(&data.tools),
        }
    }

    fn build_summary(data: &DashboardData) -> SummaryView {
        let s = &data.summary;
        let estimated = data.models.iter().any(|m| m.estimated);
        let unpriced_marker = if s.total_tokens > 0 && s.unpriced_tokens > 0 {
            let pct = s.unpriced_tokens as f64 / s.total_tokens as f64 * 100.0;
            Some(format!(" ({pct:.0}% unpriced)"))
        } else {
            None
        };
        SummaryView {
            tokens_str: fmt_tokens(s.total_tokens),
            cost_str: money(s.total_cost, estimated),
            sessions_str: s.session_count.to_string(),
            calls_str: s.call_count.to_string(),
            unpriced_marker,
        }
    }

    fn build_daily(daily: &[super::data::DailyStats]) -> Vec<DailyRow> {
        let max_tokens = daily.iter().map(|d| d.tokens).max().unwrap_or(1);
        daily
            .iter()
            .rev()
            .map(|d| DailyRow {
                short_date: short_date(&d.date),
                tokens_str: fmt_tokens(d.tokens),
                bar_ratio: ratio(d.tokens as f64, max_tokens as f64),
                tokens: d.tokens,
                cost: d.cost,
                calls: d.calls,
            })
            .collect()
    }

    fn build_daily_chart(daily: &[DailyRow]) -> (Vec<DailyRow>, usize) {
        let older_count = daily.len().saturating_sub(DAILY_CHART_CAP);
        let chart = daily.iter().take(DAILY_CHART_CAP).rev().cloned().collect();
        (chart, older_count)
    }

    fn build_projects_remainder(projects: &[super::data::ProjectStats]) -> Option<RemainderRow> {
        if projects.len() <= PROJECT_CARD_CAP {
            return None;
        }
        let hidden = &projects[PROJECT_CARD_CAP..];
        Some(RemainderRow {
            count: hidden.len(),
            cost_str: Some(fmt_cost(hidden.iter().map(|row| row.cost).sum())),
            tokens_str: Some(fmt_tokens(
                hidden
                    .iter()
                    .fold(0_i64, |total, row| total.saturating_add(row.tokens)),
            )),
            calls_str: None,
        })
    }

    fn build_models_remainder(models: &[ModelEntry]) -> Option<RemainderRow> {
        if models.len() <= MODEL_CARD_CAP {
            return None;
        }
        let hidden = &models[MODEL_CARD_CAP..];
        let estimated = hidden.iter().any(|row| row.estimated);
        Some(RemainderRow {
            count: hidden.len(),
            cost_str: Some(money(hidden.iter().map(|row| row.cost).sum(), estimated)),
            tokens_str: Some(fmt_tokens(
                hidden
                    .iter()
                    .fold(0_i64, |total, row| total.saturating_add(row.tokens)),
            )),
            calls_str: None,
        })
    }

    fn build_tools_remainder(tools: &[super::data::ToolStats]) -> Option<RemainderRow> {
        if tools.len() <= TOOL_CARD_CAP {
            return None;
        }
        let hidden = &tools[TOOL_CARD_CAP..];
        Some(RemainderRow {
            count: hidden.len(),
            cost_str: None,
            tokens_str: None,
            calls_str: Some(
                hidden
                    .iter()
                    .fold(0_i64, |total, row| total.saturating_add(row.call_count))
                    .to_string(),
            ),
        })
    }

    fn build_projects(projects: &[super::data::ProjectStats]) -> Vec<ProjectRow> {
        projects
            .iter()
            .map(|p| ProjectRow {
                name: p.project.clone(),
                cost_str: fmt_cost(p.cost),
                tokens_str: fmt_tokens(p.tokens),
                sessions_str: p.sessions.to_string(),
            })
            .collect()
    }

    fn build_models(models: &[ModelEntry]) -> Vec<ModelRow> {
        models
            .iter()
            .map(|m| ModelRow {
                name: m.model.clone(),
                cost_str: money(m.cost, m.estimated),
                estimated: m.estimated,
                tokens_str: fmt_tokens(m.tokens),
                calls_str: m.calls.to_string(),
                cache_cell: m.cache_read_pct().map(|pct| format!("{pct:.0}% cache")),
                variants: m
                    .variants
                    .iter()
                    .filter(|v| {
                        normalize_model_for_grouping(&v.name) != m.model
                            && !is_cosmetic_alias_of_parent(&v.name, &m.model)
                    })
                    .map(|v| ModelVariantRow {
                        name: v.name.clone(),
                        cost_str: fmt_cost(v.cost),
                        tokens_str: fmt_tokens(v.tokens),
                        calls_str: v.calls.to_string(),
                    })
                    .collect(),
            })
            .collect()
    }

    fn build_tools(tools: &[super::data::ToolStats]) -> Vec<ToolRow> {
        let max_count = tools.first().map(|t| t.call_count).unwrap_or(1);
        tools
            .iter()
            .map(|t| ToolRow {
                name: t.tool_name.clone(),
                call_count: t.call_count,
                bar_ratio: ratio(t.call_count as f64, max_count as f64),
            })
            .collect()
    }

    fn build_activities(activities: &[super::data::ActivityStats]) -> Vec<ActivityRow> {
        let max_cost = activities.iter().map(|a| a.cost).fold(0.0_f64, f64::max);
        activities
            .iter()
            .map(|a| ActivityRow {
                category: a.category.clone(),
                cost: a.cost,
                cost_str: fmt_cost(a.cost),
                turns: a.turns,
                one_shot_pct: a.one_shot_pct,
                one_shot_str: format!("{}%", a.one_shot_pct as u32),
                bar_ratio: ratio(a.cost, max_cost),
            })
            .collect()
    }

    fn build_cache(cache: &super::data::CacheStats) -> CacheView {
        let totals = cache.cost_totals();
        let any_estimated = cache.per_model.iter().any(|m| m.estimated);
        CacheView {
            overall_pct: cache.cache_hit_pct,
            overall_band: HitBand::from_pct(cache.cache_hit_pct),
            fallback_line: if cache.per_model.is_empty() {
                Some(format!(
                    "{} / {} cached",
                    fmt_tokens(cache.cached_tokens),
                    fmt_tokens(cache.total_input_tokens)
                ))
            } else {
                None
            },
            models: cache
                .per_model
                .iter()
                .map(|ms| CacheModelRow {
                    model: ms.model.clone(),
                    hit_pct: ms.cache_hit_pct,
                    band: HitBand::from_pct(ms.cache_hit_pct),
                    cached_str: fmt_tokens(ms.cached_tokens),
                    // The rate column is always `$X.XX`; the estimate state
                    // is styling-only here (the text marker lives on the
                    // money columns).
                    rate_str: format!("${:.2}", ms.cache_read_per_m),
                    read_str: money(ms.cost.read_cost, ms.estimated),
                    full_rate_str: money(ms.cost.full_rate_cost, ms.estimated),
                    saved_str: money(ms.cost.saved, ms.estimated),
                    estimated: ms.estimated,
                })
                .collect(),
            total: BreakdownTotal {
                cached_str: fmt_tokens(cache.cached_tokens),
                read_str: money(totals.read_cost, any_estimated),
                full_rate_str: money(totals.full_rate_cost, any_estimated),
                saved_str: money(totals.saved, any_estimated),
            },
            footnote1: format!(
                " {:.0}% of input tokens were cache reads; writes cost {} on top",
                cache.cache_hit_pct,
                fmt_cost(totals.write_cost)
            ),
            footnote2: " saved = full rate - read rate; ~ = default table price".to_string(),
        }
    }
}

/// `MM-DD` short form of an ISO date, or the input untouched when it is
/// already short.
fn short_date(date: &str) -> String {
    if date.len() >= 10 {
        date.get(5..10)
            .map(str::to_string)
            .unwrap_or_else(|| date.to_string())
    } else {
        date.to_string()
    }
}

/// Share of `value` against `max`, guarded for a zero/absent maximum so
/// the renderer never divides by zero.
fn ratio(value: f64, max: f64) -> f64 {
    if max > 0.0 { value / max } else { 0.0 }
}
