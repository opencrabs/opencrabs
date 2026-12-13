use crate::ui_core::usage::data::{
    ActivityStats, CacheStats, DailyStats, DashboardData, ModelCacheStat, ModelEntry, ModelVariant,
    Period, ProjectStats, SummaryStats, ToolStats,
};
use crate::ui_core::usage::pricing::CacheCost;
use crate::ui_core::usage::view_model::{
    DAILY_CHART_CAP, HitBand, MODEL_CARD_CAP, PROJECT_CARD_CAP, TOOL_CARD_CAP, UsageViewModel,
    window_label,
};

fn model(name: &str) -> ModelEntry {
    ModelEntry {
        model: name.into(),
        tokens: 700,
        cost: 1.5,
        calls: 11,
        estimated: true,
        cache_read_tokens: Some(350),
        cache_split_tokens: 700,
        variants: vec![
            ModelVariant {
                name: "qwen-3.6-35b-a3b".into(),
                tokens: 10,
                cost: 0.01,
                calls: 1,
            },
            ModelVariant {
                name: "qwen3.6-35b-a3b-preview".into(),
                tokens: 100,
                cost: 0.2,
                calls: 2,
            },
        ],
    }
}

fn fixture() -> DashboardData {
    DashboardData {
        summary: SummaryStats {
            total_tokens: 1_000_000,
            total_cost: 12.5,
            session_count: 7,
            call_count: 42,
            unpriced_tokens: 250_000,
        },
        daily: vec![
            DailyStats {
                date: "2026-04-14".into(),
                tokens: 300,
                cost: 0.1,
                calls: 3,
            },
            DailyStats {
                date: "2026-04-15".into(),
                tokens: 900,
                cost: 0.3,
                calls: 9,
            },
        ],
        projects: vec![ProjectStats {
            project: "opencrabs".into(),
            cost: 5.0,
            tokens: 500,
            sessions: 2,
        }],
        models: vec![model("qwen3.6-35b-a3b")],
        tools: vec![
            ToolStats {
                tool_name: "bash".into(),
                call_count: 40,
            },
            ToolStats {
                tool_name: "read".into(),
                call_count: 10,
            },
        ],
        activities: vec![ActivityStats {
            category: "coding".into(),
            cost: 3.0,
            turns: 12,
            one_shot_pct: 58.6,
        }],
        cache: Some(CacheStats {
            cache_hit_pct: 64.0,
            cached_tokens: 640,
            total_input_tokens: 1000,
            per_model: vec![ModelCacheStat {
                model: "m1".into(),
                cache_hit_pct: 25.0,
                cached_tokens: 250,
                cache_creation_tokens: 10,
                cost: CacheCost {
                    read_cost: 0.10,
                    write_cost: 0.05,
                    full_rate_cost: 0.40,
                    saved: 0.30,
                },
                input_per_m: 1.0,
                cache_read_per_m: 0.25,
                estimated: true,
            }],
        }),
    }
}

#[test]
fn builds_all_six_card_sections_without_changing_legacy_daily_order() {
    let vm = UsageViewModel::build(&fixture(), Period::Month);
    assert_eq!(vm.period_label, Period::Month.label());
    assert_eq!(vm.daily.len(), 2);
    assert_eq!(vm.projects.len(), 1);
    assert_eq!(vm.models.len(), 1);
    assert_eq!(vm.tools.len(), 2);
    assert_eq!(vm.activities.len(), 1);
    assert!(vm.cache.is_some());
    assert_eq!(vm.daily[0].short_date, "04-15");
    assert_eq!(vm.daily[1].short_date, "04-14");
    assert!((vm.daily[0].bar_ratio - 1.0).abs() < 1e-9);
    assert!((vm.daily[1].bar_ratio - 1.0 / 3.0).abs() < 1e-9);
}

#[test]
fn summary_carries_estimate_marker_and_unpriced_share() {
    let vm = UsageViewModel::build(&fixture(), Period::AllTime);
    assert_eq!(vm.summary.cost_str, "~$12.50");
    assert_eq!(vm.summary.unpriced_marker, Some(" (25% unpriced)".into()));
    assert_eq!(vm.summary.sessions_str, "7");
    assert_eq!(vm.summary.calls_str, "42");
}

#[test]
fn daily_chart_is_chronological_and_capped_at_fourteen_recent_days() {
    let mut data = fixture();
    data.daily = (1..=16)
        .map(|day| DailyStats {
            date: format!("2026-04-{day:02}"),
            tokens: i64::from(day),
            cost: f64::from(day) / 10.0,
            calls: i64::from(day),
        })
        .collect();
    let vm = UsageViewModel::build(&data, Period::Month);
    assert_eq!(vm.daily_chart.len(), DAILY_CHART_CAP);
    assert_eq!(vm.daily_older_count, 2);
    assert_eq!(vm.daily_chart.first().unwrap().short_date, "04-03");
    assert_eq!(vm.daily_chart.last().unwrap().short_date, "04-16");
    assert!(
        vm.daily_chart
            .windows(2)
            .all(|pair| pair[0].short_date.as_str() < pair[1].short_date.as_str())
    );
    assert_eq!(vm.daily.first().unwrap().short_date, "04-16");
    assert_eq!(vm.daily_chart.last().unwrap().tokens, 16);
    assert_eq!(vm.daily_chart.last().unwrap().calls, 16);
}

#[test]
fn all_periods_name_their_real_window() {
    for (period, label) in [
        (Period::Today, "Last 24 hours"),
        (Period::Week, "Rolling 7 days"),
        (Period::Month, "Rolling 30 days"),
        (Period::AllTime, "All time"),
    ] {
        assert_eq!(window_label(period), label);
        assert_eq!(
            UsageViewModel::build(&fixture(), period).window_label,
            label
        );
    }
}

#[test]
fn hidden_rows_have_counts_and_summed_remainders() {
    let mut data = fixture();
    data.projects = (0..12)
        .map(|index| ProjectStats {
            project: format!("project-{index}"),
            cost: 0.5,
            tokens: 100,
            sessions: 1,
        })
        .collect();
    data.models = (0..12)
        .map(|index| model(&format!("model-{index}")))
        .collect();
    data.tools = (1..=10)
        .map(|calls| ToolStats {
            tool_name: format!("tool-{calls}"),
            call_count: calls,
        })
        .collect();
    let vm = UsageViewModel::build(&data, Period::AllTime);
    let projects = vm.projects_remainder.unwrap();
    assert_eq!(projects.count, 2);
    assert_eq!(projects.cost_str.as_deref(), Some("$1.00"));
    assert_eq!(projects.tokens_str.as_deref(), Some("200"));
    let models = vm.models_remainder.unwrap();
    assert_eq!(models.count, 2);
    assert_eq!(models.cost_str.as_deref(), Some("~$3.00"));
    assert_eq!(models.tokens_str.as_deref(), Some("1K"));
    let tools = vm.tools_remainder.unwrap();
    assert_eq!(tools.count, 2);
    assert_eq!(tools.calls_str.as_deref(), Some("19"));
    assert_eq!(tools.cost_str, None);
}

#[test]
fn exact_card_caps_have_no_remainder() {
    let mut data = fixture();
    data.projects = (0..PROJECT_CARD_CAP)
        .map(|index| ProjectStats {
            project: index.to_string(),
            cost: 0.0,
            tokens: 0,
            sessions: 0,
        })
        .collect();
    data.models = (0..MODEL_CARD_CAP)
        .map(|index| model(&index.to_string()))
        .collect();
    data.tools = (0..TOOL_CARD_CAP)
        .map(|index| ToolStats {
            tool_name: index.to_string(),
            call_count: 0,
        })
        .collect();
    let vm = UsageViewModel::build(&data, Period::AllTime);
    assert!(vm.projects_remainder.is_none());
    assert!(vm.models_remainder.is_none());
    assert!(vm.tools_remainder.is_none());
}

#[test]
fn model_variants_drop_cosmetic_aliases_only() {
    let vm = UsageViewModel::build(&fixture(), Period::Week);
    let model = &vm.models[0];
    assert_eq!(model.variants.len(), 1);
    assert_eq!(model.variants[0].name, "qwen3.6-35b-a3b-preview");
    assert_eq!(model.cost_str, "~$1.50");
    assert_eq!(model.cache_cell.as_deref(), Some("50% cache"));
}

#[test]
fn tool_ratios_measure_against_the_top_tool() {
    let vm = UsageViewModel::build(&fixture(), Period::AllTime);
    assert!((vm.tools[0].bar_ratio - 1.0).abs() < 1e-9);
    assert!((vm.tools[1].bar_ratio - 0.25).abs() < 1e-9);
}

#[test]
fn cache_bands_follow_the_traffic_thresholds() {
    let vm = UsageViewModel::build(&fixture(), Period::AllTime);
    let cache = vm.cache.expect("fixture has cache");
    assert_eq!(cache.overall_band, HitBand::High);
    assert_eq!(cache.models[0].band, HitBand::Low);
    assert_eq!(cache.models[0].rate_str, "$0.25");
    assert_eq!(cache.models[0].read_str, "~$0.100");
    assert_eq!(cache.total.read_str, "~$0.100");
    assert_eq!(cache.total.saved_str, "~$0.300");
    assert!(cache.footnote1.contains("64% of input tokens"));
    assert!(cache.fallback_line.is_none());
}

#[test]
fn empty_ledger_builds_empty_curated_sections_without_markers() {
    let vm = UsageViewModel::build(&DashboardData::default(), Period::Today);
    assert_eq!(vm.summary.unpriced_marker, None);
    assert!(vm.daily.is_empty() && vm.models.is_empty() && vm.tools.is_empty());
    assert!(vm.daily_chart.is_empty());
    assert_eq!(vm.daily_older_count, 0);
    assert!(vm.projects_remainder.is_none());
    assert!(vm.models_remainder.is_none());
    assert!(vm.tools_remainder.is_none());
    assert!(vm.cache.is_none());
}

#[test]
fn an_older_paired_host_payload_still_deserializes() {
    let vm = UsageViewModel::build(&fixture(), Period::Today);
    let mut json = serde_json::to_value(vm).unwrap();
    let object = json.as_object_mut().unwrap();
    for key in [
        "window_label",
        "daily_chart",
        "daily_older_count",
        "projects_remainder",
        "models_remainder",
        "tools_remainder",
    ] {
        object.remove(key);
    }
    for row in object.get_mut("daily").unwrap().as_array_mut().unwrap() {
        let row = row.as_object_mut().unwrap();
        row.remove("tokens");
        row.remove("cost");
        row.remove("calls");
    }
    let decoded: UsageViewModel = serde_json::from_value(json).unwrap();
    assert_eq!(decoded.daily.len(), 2);
    assert!(decoded.daily_chart.is_empty());
    assert_eq!(decoded.daily_older_count, 0);
    assert!(decoded.projects_remainder.is_none());
}

#[test]
fn short_daily_dates_survive_unchanged() {
    let mut data = fixture();
    data.daily[0].date = "04-15".into();
    let vm = UsageViewModel::build(&data, Period::Today);
    assert_eq!(vm.daily[0].short_date, "04-15");
}
