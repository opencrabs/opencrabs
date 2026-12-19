//! Desktop Usage cards stay a summary, not an uncapped database dump (#3435).
//! Pure curation and table tests live here; GPUI element behavior is pinned by
//! the shared dashboard key tests rather than a second input path.

use crate::usage_view::{
    KPI_TITLES, chart_heights, chart_rows, chart_scale, chart_tones, day_tooltip_line, model_table,
    more_label, project_table, visible_rows,
};
use opencrabs::ui_core::usage::view_model::{
    DailyRow, ModelRow, ModelVariantRow, ProjectRow, RemainderRow, SummaryView, UsageViewModel,
};

fn day(day: usize, tokens: i64, cost: f64, calls: i64) -> DailyRow {
    DailyRow {
        short_date: format!("12-{day:02}"),
        tokens_str: tokens.to_string(),
        bar_ratio: tokens as f64 / 1_000.0,
        tokens,
        cost,
        calls,
    }
}

fn vm_with_daily(daily: Vec<DailyRow>) -> UsageViewModel {
    UsageViewModel {
        period_label: "Week".into(),
        version: "test".into(),
        summary: SummaryView {
            tokens_str: "0".into(),
            cost_str: "$0.00".into(),
            sessions_str: "0".into(),
            calls_str: "0".into(),
            unpriced_marker: None,
        },
        daily,
        projects: Vec::new(),
        models: Vec::new(),
        tools: Vec::new(),
        activities: Vec::new(),
        cache: None,
        window_label: String::new(),
        daily_chart: Vec::new(),
        daily_older_count: 0,
        projects_remainder: None,
        models_remainder: None,
        tools_remainder: None,
    }
}

#[test]
fn curated_chart_is_already_chronological_and_keeps_its_remainder() {
    let mut vm = vm_with_daily(vec![
        day(3, 300, 3.0, 3),
        day(2, 200, 2.0, 2),
        day(1, 100, 1.0, 1),
    ]);
    vm.daily_chart = vec![day(1, 100, 1.0, 1), day(2, 200, 2.0, 2)];
    vm.daily_older_count = 5;

    let (rows, older) = chart_rows(&vm);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].short_date, "12-01");
    assert_eq!(rows[1].short_date, "12-02");
    assert_eq!(older, 5);
}

#[test]
fn legacy_daily_rows_are_reversed_and_capped_for_an_older_host() {
    let mut vm = vm_with_daily((1..=16).rev().map(|n| day(n, n as i64, 0.0, 1)).collect());
    let (rows, older) = chart_rows(&vm);
    assert_eq!(rows.len(), 14);
    assert_eq!(rows.first().unwrap().short_date, "12-01");
    assert_eq!(rows.last().unwrap().short_date, "12-14");
    assert_eq!(older, 2);

    vm.daily.clear();
    let (empty, older) = chart_rows(&vm);
    assert!(empty.is_empty());
    assert_eq!(older, 0);
}

#[test]
fn chart_heights_read_against_the_meter_axis() {
    // The meter tops out one round step above the window peak (400 -> 500),
    // so a bar's height is its tokens over that axis, not over the peak.
    let rows = vec![
        day(1, 100, 1.0, 1),
        day(2, 200, 2.0, 2),
        day(3, 400, 4.0, 4),
    ];
    assert_eq!(chart_scale(&rows), (500, 100));
    let heights = chart_heights(&rows, 12.0);
    for (actual, expected) in heights.iter().zip([2.4_f32, 4.8, 9.6]) {
        assert!((actual - expected).abs() < 1e-6, "{actual} vs {expected}");
    }
}

#[test]
fn ratio_only_rows_keep_the_old_peak_rescale_and_no_meter() {
    // An older host sends bar ratios without absolute token counts: there is
    // nothing to measure, so the chart keeps its window-peak shape.
    let mut rows = vec![day(1, 0, 0.0, 1), day(2, 0, 0.0, 2), day(3, 0, 0.0, 3)];
    for (row, ratio) in rows.iter_mut().zip([0.25, 0.5, 1.0]) {
        row.bar_ratio = ratio;
    }
    assert_eq!(chart_scale(&rows), (0, 0));
    let heights = chart_heights(&rows, 12.0);
    for (actual, expected) in heights.iter().zip([3.0_f32, 6.0, 12.0]) {
        assert!((actual - expected).abs() < 1e-6, "{actual} vs {expected}");
    }
}

#[test]
fn chart_heights_keep_a_sliver_for_days_without_tokens() {
    let rows = vec![day(1, 0, 0.0, 0), day(2, 0, 0.0, 0)];
    assert_eq!(chart_heights(&rows, 12.0), vec![0.2, 0.2]);
}

#[test]
fn a_daily_column_reads_its_own_date_tokens_and_calls() {
    // The chart drew fourteen bars and no per-day amount anywhere (#3498).
    let mut row = day(14, 201_200_000, 12.5, 37);
    row.tokens_str = "201.2M".into();
    assert_eq!(day_tooltip_line(&row), "12-14 · 201.2M tokens · 37 calls");
    // Cost stays out of the line: a day row carries no estimate flag, so a
    // printed cost could look exact while being an estimate.
    assert!(!day_tooltip_line(&row).contains('$'));
}

#[test]
fn a_day_without_tokens_still_has_a_hover_line() {
    // Its bar is a 0.2rem sliver, so the hover line is the only way to read it.
    let row = day(3, 0, 0.0, 0);
    assert_eq!(day_tooltip_line(&row), "12-03 · 0 tokens · 0 calls");
}

#[test]
fn every_daily_column_is_a_tooltip_target_and_the_peak_is_readable() {
    let source = include_str!("../usage_view.rs");
    let chart = source
        .split("fn daily_chart_card(")
        .nth(1)
        .and_then(|rest| rest.split("\n}").next())
        .expect("daily_chart_card() lives in usage_view.rs");
    // The id comes first, because gpui only tracks a tooltip on a stateful
    // element. Both sit on the column rather than the bar, so a day with no
    // tokens can still be hovered.
    let (_before, column) = chart
        .split_once(".id((\"usage-day\", index))")
        .expect("every daily column has a stable id");
    assert!(column.contains(".tooltip(move |_window, cx| crate::hint::note_tooltip("));
    assert!(chart.contains("day_tooltip_line(row)"));
    // The one amount readable without a mouse is no longer a faint Xs line.
    assert!(chart.contains(
        "format!(\"peak {} · {}\", peak.short_date, peak.tokens_str),\n        Size::Sm,\n        palette::current().text_normal,"
    ));
}

#[test]
fn summary_cards_draw_no_trend_strip() {
    // The four-block strips read as dots at card scale, and the Sessions one
    // counted active days, so a summary card carries its value alone (#3448).
    let source = include_str!("../usage_view.rs");
    assert!(!source.contains("trend_strip"));
    assert!(!source.contains("TrendMetric"));
}

#[test]
fn summary_card_warning_shares_the_label_line() {
    // The unpriced warning took a third line of its own, so the three cards
    // without one were stretched around a blank line (#3448). It now ends the
    // label line and every card is two lines tall.
    let source = include_str!("../usage_view.rs");
    let cell = source
        .split("fn cell(")
        .nth(1)
        .and_then(|rest| rest.split("\n}").next())
        .expect("cell() lives in usage_view.rs");
    let (head, rest) = cell
        .split_once(".child(head)")
        .expect("the label line is the card's first child");
    assert!(head.contains(".justify_between()"));
    assert!(head.contains("palette::current().warn"));
    assert!(!rest.contains("palette::current().warn"));
}

#[test]
fn secondary_cards_cap_and_expand_without_mutating_their_source() {
    let rows = (0..12).collect::<Vec<_>>();
    assert_eq!(visible_rows(&rows, 10, false), &rows[..10]);
    assert_eq!(visible_rows(&rows, 10, true), &rows[..]);
    assert_eq!(visible_rows(&rows[..10], 10, false), &rows[..10]);
    assert_eq!(rows.len(), 12);
}

#[test]
fn more_rows_report_hidden_count_and_aggregate_context() {
    let remainder = RemainderRow {
        count: 2,
        cost_str: Some("$4.00".into()),
        tokens_str: Some("1K".into()),
        calls_str: Some("8".into()),
    };
    assert_eq!(
        more_label(false, 2, Some(&remainder)),
        "+2 more · cost $4.00 · 1K tokens · 8 calls"
    );
    assert!(more_label(true, 2, Some(&remainder)).starts_with("collapse"));
    assert_eq!(more_label(false, 2, None), "+2 more");
}

#[test]
fn summary_labels_name_their_units() {
    assert_eq!(KPI_TITLES, ["Tokens", "Cost (USD)", "Sessions", "Calls"]);
}

#[test]
fn decorative_tones_come_from_the_active_accent() {
    let shown = crate::palette::current();
    let tones = chart_tones();
    assert_eq!(tones.strong, shown.accent);
    assert_eq!(
        tones.mid,
        opencrabs::config::gui_theme::mix(shown.bg, shown.accent, 55, 100)
    );
    assert_eq!(
        tones.soft,
        opencrabs::config::gui_theme::mix(shown.bg, shown.accent, 18, 100)
    );
}

#[test]
fn usage_render_includes_cache_header_without_truncating_model_names() {
    let long_name = "development/qwen3.7-max-20260520-preview".to_string();
    let table = model_table(&[ModelRow {
        name: long_name.clone(),
        cost_str: "~$1.23".into(),
        estimated: true,
        tokens_str: "45.6K".into(),
        calls_str: "12".into(),
        cache_cell: Some("87% cache".into()),
        variants: vec![ModelVariantRow {
            name: "qwen3.7-max-20260520".into(),
            cost_str: "$1.00".into(),
            tokens_str: "40.0K".into(),
            calls_str: "10".into(),
        }],
    }]);
    assert_eq!(
        table.headers,
        ["Model", "Cost", "Tokens", "Cache", "Requests"]
    );
    assert_eq!(table.rows[0].cells[0], long_name);
    assert_eq!(table.rows[0].cells[1], "~$1.23");
    assert!(table.rows[0].estimated);
    assert_eq!(table.rows[0].cells[3], "87%");
    assert_eq!(table.rows[1].cells[3], "");
    assert!(!table.rows[0].cells[0].contains('…'));
}

#[test]
fn usage_render_omits_empty_cache_column_and_keeps_project_names() {
    let table = model_table(&[ModelRow {
        name: "model-without-cache-data".into(),
        cost_str: "$0.00".into(),
        estimated: false,
        tokens_str: "0".into(),
        calls_str: "0".into(),
        cache_cell: None,
        variants: Vec::new(),
    }]);
    assert_eq!(table.headers, ["Model", "Cost", "Tokens", "Requests"]);

    let project = "Development / truelens regulatory compliance".to_string();
    let projects = project_table(&[ProjectRow {
        name: project.clone(),
        cost_str: "$2.34".into(),
        tokens_str: "67.8K".into(),
        sessions_str: "3".into(),
    }]);
    assert_eq!(projects.rows[0].cells[0], project);
    assert!(!projects.rows[0].cells[0].contains("..."));
}

#[test]
fn renderer_pins_keep_focus_enter_warnings_and_numeric_alignment() {
    let source = include_str!("../usage_view.rs");
    assert!(source.contains("flex_basis(rems(6.0))"));
    assert!(source.contains(".text_right()"));
    assert!(!source.contains(".flex_shrink_0().text_right()"));
    assert!(
        source.contains("focus_card(cache_card(&vm.cache).flex_basis(rems(20.0)), 5, focused)")
    );
    assert!(source.contains("toggle_card(kind);"));
    assert!(source.contains("cx.notify();"));
    assert!(source.contains(".take(CACHE_VISIBLE_MODELS)"));
    assert!(source.contains("Enter: full cache-price breakdown"));
    assert!(source.contains("vm.summary.unpriced_marker.as_deref()"));
    assert!(!source.contains("#[cfg(test)]"));
}

#[test]
fn the_meter_axis_stays_round_and_keeps_headroom() {
    let peak = |tokens: i64| vec![day(1, tokens, 0.0, 1)];
    assert_eq!(chart_scale(&peak(300_000_000)), (400_000_000, 100_000_000));
    assert_eq!(chart_scale(&peak(200_000_000)), (250_000_000, 50_000_000));
    assert_eq!(chart_scale(&peak(1_200)), (1_500, 500));
    assert_eq!(chart_scale(&peak(0)), (0, 0));
    assert_eq!(chart_scale(&[]), (0, 0));
}

#[test]
fn the_meter_is_additive_and_paints_round_ticks_on_the_right() {
    let source = include_str!("../usage_view.rs");
    let meter = source
        .split("fn chart_meter(")
        .nth(1)
        .and_then(|rest| rest.split("\n}").next())
        .expect("chart_meter() lives in usage_view.rs");
    assert!(meter.contains("compact_tokens(tick)"));
    assert!(meter.contains(".justify_between()"));
    assert!(meter.contains("palette::current().text_faint"));
    assert!(meter.contains("rems(CHART_LABEL_SPACE_REM)"));
    assert!(!meter.contains("px("));
    assert!(!meter.contains("0x"));
    let chart = source
        .split("fn daily_chart_card(")
        .nth(1)
        .and_then(|rest| rest.split("\n}").next())
        .expect("daily_chart_card() lives in usage_view.rs");
    // Added, not swapped in: the meter hangs off the same chart row, and the
    // peak caption plus the hover line stay exactly where #3498 put them.
    assert!(chart.contains(
        "if axis > 0 {\n        chart = chart.child(chart_meter(axis, step, plot_height));\n    }"
    ));
    assert!(chart.contains("format!(\"peak {} · {}\", peak.short_date, peak.tokens_str)"));
    assert!(chart.contains("day_tooltip_line(row)"));
}
