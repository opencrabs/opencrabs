//! The six usage cards, drawn from the view model.
//!
//! Pure render functions over [`UsageViewModel`]: every string comes from the
//! view model's own formatting, every bar width from its `bar_ratio`, every
//! cache colour from its `HitBand`. Nothing here holds state or touches the
//! ledger, so the numbers on screen can only be the numbers the TUI would
//! report for the same period.
//!
//! Layout rules, learned the hard way on the first real window:
//! - Nothing is sized in `px`. Card widths, bars and text are rem-based, so
//!   the window's zoom scales the whole dashboard instead of leaving fixed
//!   islands behind.
//! - Cards wrap instead of clipping: each one asks for a 24rem column and
//!   grows into it, so a wide window shows two abreast and a narrow one shows
//!   one, with no breakpoint table to keep in sync.
//! - Names keep their full text and wrap when necessary. Project and model
//!   ledgers use real columns instead of one clipped label/value string.

use std::{cell::RefCell, collections::HashSet};

use crate::palette;
use gpui::{Context, Div, Stateful, div, prelude::*, relative, rems, rgb};

use opencrabs::ui_core::usage::view_model::{
    ActivityRow, DAILY_CHART_CAP, DailyRow, HitBand, MODEL_CARD_CAP, ModelRow, PROJECT_CARD_CAP,
    ProjectRow, RemainderRow, TOOL_CARD_CAP, ToolRow, UsageViewModel,
};

use crate::theme::{self, Size};

/// A card's preferred column width. Two fit abreast in the default 980px
/// window; below that they wrap to one.
const CARD_BASIS_REM: f32 = 24.0;
/// The track a bar draws inside. Fixed so ratios are comparable across rows.
const BAR_REM: f32 = 7.0;
/// The daily chart's box and column width. Rem-sized so window zoom keeps the
/// same proportions the rest of the screen has.
const CHART_HEIGHT_REM: f32 = 14.0;
const CHART_COLUMN_REM: f32 = 2.0;
/// Date labels and their gap get their own vertical room instead of shrinking
/// the plot inside the fixed-height chart.
const CHART_LABEL_SPACE_REM: f32 = 2.0;
/// Compact cache lines before the Enter breakdown takes over.
const CACHE_VISIBLE_MODELS: usize = 3;

/// The four summary cards, in the pinned strip's left-to-right order.
pub(crate) const KPI_TITLES: [&str; 4] = ["Tokens", "Cost (USD)", "Sessions", "Calls"];

/// Decorative usage tones follow the live accent instead of inventing a
/// second palette. These are the same 55% and 18% mixes used by `/theme` for
/// focus and selection, derived per paint so an accent change is immediate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ChartTones {
    pub strong: u32,
    pub mid: u32,
    pub soft: u32,
}

pub(crate) fn chart_tones() -> ChartTones {
    let shown = palette::current();
    ChartTones {
        strong: shown.accent,
        mid: opencrabs::config::gui_theme::mix(shown.bg, shown.accent, 55, 100),
        soft: opencrabs::config::gui_theme::mix(shown.bg, shown.accent, 18, 100),
    }
}

/// Which daily series feeds a KPI's four-segment strip. Sessions has no
/// per-day count in the ledger, so its strip reads active-day cadence from
/// call presence rather than inventing a session number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TrendMetric {
    Tokens,
    Cost,
    Sessions,
    Calls,
}

/// Four equal time buckets over the chronological chart rows. Each segment is
/// its bucket's share of the busiest bucket, so a strip is a shape, not an
/// absolute value.
pub(crate) fn trend_strip(chart: &[DailyRow], metric: TrendMetric) -> [f64; 4] {
    if chart.is_empty() {
        return [0.0; 4];
    }
    let mut sums = [0.0_f64; 4];
    for (index, row) in chart.iter().enumerate() {
        let bucket = index * 4 / chart.len();
        sums[bucket] += match metric {
            TrendMetric::Tokens => row.tokens as f64,
            TrendMetric::Cost => row.cost,
            TrendMetric::Sessions => {
                if row.calls > 0 {
                    1.0
                } else {
                    0.0
                }
            }
            TrendMetric::Calls => row.calls as f64,
        };
    }
    let busiest = sums.iter().copied().fold(0.0_f64, f64::max);
    if busiest <= 0.0 {
        return [0.0; 4];
    }
    sums.map(|sum| sum / busiest)
}

/// Which cards a desktop-local expansion can widen. The shared card grid and
/// its focus contract never see this state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum ExpandableCard {
    Projects,
    Models,
    Tools,
}

thread_local! {
    /// Collapsed is the default every launch, so nothing here is persisted.
    static EXPANDED_CARDS: RefCell<HashSet<ExpandableCard>> = RefCell::new(HashSet::new());
}

fn card_is_expanded(kind: ExpandableCard) -> bool {
    EXPANDED_CARDS.with(|set| set.borrow().contains(&kind))
}

fn toggle_card(kind: ExpandableCard) {
    EXPANDED_CARDS.with(|set| {
        if set.borrow().contains(&kind) {
            set.borrow_mut().remove(&kind);
        } else {
            set.borrow_mut().insert(kind);
        }
    });
}

fn text(s: impl Into<gpui::SharedString>, size: Size, color: u32) -> Div {
    theme::text(s, size, color)
}

/// A horizontal ratio bar: muted track, filled portion scaled by `ratio`
/// (already computed by the view model's own ratio() helper).
fn bar(ratio: f64, color: u32) -> Div {
    div()
        .flex_basis(rems(BAR_REM))
        .flex_grow()
        .flex_shrink_0()
        .h(rems(0.32))
        .rounded_sm()
        .bg(rgb(palette::current().track))
        .child(
            div()
                .h_full()
                .rounded_sm()
                .bg(rgb(color))
                .w(relative(ratio.clamp(0.0, 1.0) as f32)),
        )
}

/// Card shell: dark panel, muted title, content stacked under it. The card
/// itself clips, so a child that mis-measures can never paint past the panel
/// onto its neighbour.
fn card_shell(title: &str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(rems(0.5))
        .flex_basis(rems(CARD_BASIS_REM))
        .flex_grow()
        .flex_shrink()
        .bg(rgb(palette::current().panel))
        .rounded_md()
        .overflow_hidden()
        .p(rems(1.0))
        .child(text(
            title.to_string(),
            Size::Sm,
            palette::current().text_title,
        ))
}

/// A `label … value` line. The row wraps, so a narrow card stacks the value
/// under the label instead of clipping it. Both sides shrink, and the value
/// group ellipsizes as a last resort so it never paints past the card edge.
fn row(left: Div, right: Div) -> Div {
    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(rems(0.5))
        .child(left.flex_grow().flex_shrink().min_w(rems(4.0)))
        .child(right.flex_shrink().min_w_0().truncate())
}

fn empty_note(what: &str) -> Div {
    text(
        format!("no {what} recorded yet"),
        Size::Xs,
        palette::current().text_faint,
    )
}

/// A four-segment strip on a summary card. These shapes are intentionally
/// secondary to the value above them: they show where the period concentrated,
/// not four extra numbers to read.
fn trend_strip_view(values: [f64; 4]) -> Div {
    let tones = chart_tones();
    let mut strip = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(rems(0.2))
        .pt(rems(0.45));
    for ratio in values {
        let height = (0.2 + ratio as f32 * 0.55).clamp(0.2, 0.75);
        let color = if ratio >= 0.75 {
            tones.strong
        } else if ratio >= 0.4 {
            tones.mid
        } else {
            tones.soft
        };
        strip = strip.child(
            div()
                .w(rems(1.35))
                .h(rems(height))
                .rounded_sm()
                .bg(rgb(color)),
        );
    }
    strip
}

/// Which accent tone a chronological column gets. The latest days carry the
/// strongest tone, while the shape still comes from relative token height.
fn chart_color(index: usize, len: usize) -> u32 {
    let position = (index + 1) as f32 / len.max(1) as f32;
    let tones = chart_tones();
    if position >= 0.75 {
        tones.strong
    } else if position >= 0.4 {
        tones.mid
    } else {
        tones.soft
    }
}

/// Bar heights in rem for the charted days, the charted busiest day at
/// `plot_height`. Ratios arrive against the whole period's busiest day, which
/// can sit outside the chart, so they are rescaled to the window. A day with
/// no tokens keeps a sliver so its column still reads as present.
pub(crate) fn chart_heights(rows: &[DailyRow], plot_height: f32) -> Vec<f32> {
    let chart_peak = rows.iter().map(|row| row.bar_ratio).fold(0.0, f64::max);
    rows.iter()
        .map(|row| {
            let scaled = if chart_peak > 0.0 {
                row.bar_ratio / chart_peak
            } else {
                0.0
            };
            (scaled as f32 * plot_height).max(0.2)
        })
        .collect()
}

/// Daily Activity: oldest to newest, capped before painting. The busy chart
/// is a chart, not the fourteen-row ledger the old window repeated under the
/// summary.
fn daily_chart_card(rows: &[DailyRow], older_count: usize) -> Div {
    let mut body = card_shell("Daily activity · tokens");
    if rows.is_empty() {
        return body.child(empty_note("days"));
    }
    let peak = rows.iter().max_by_key(|row| row.tokens).unwrap_or(&rows[0]);
    let plot_height = CHART_HEIGHT_REM - CHART_LABEL_SPACE_REM;
    let heights = chart_heights(rows, plot_height);
    let mut chart = div()
        .flex()
        .flex_row()
        .items_end()
        .gap(rems(0.35))
        .h(rems(CHART_HEIGHT_REM));
    for ((index, row), height) in rows.iter().enumerate().zip(heights) {
        let column = div()
            .flex()
            .flex_col()
            .items_center()
            .justify_end()
            .gap(rems(0.25))
            .flex_basis(rems(CHART_COLUMN_REM))
            .flex_grow()
            .flex_shrink()
            .min_w_0()
            .child(
                div()
                    .w_full()
                    .h(rems(height))
                    .flex_shrink_0()
                    .rounded_sm()
                    .bg(rgb(chart_color(index, rows.len()))),
            )
            .child(
                text(
                    row.short_date.clone(),
                    Size::Xs,
                    palette::current().text_faint,
                )
                .truncate(),
            );
        chart = chart.child(column);
    }
    body = body.child(chart).child(
        div()
            .w_full()
            .h(rems(0.1))
            .rounded_sm()
            .bg(rgb(palette::current().track)),
    );
    // The peak annotation lives on its own caption line, not inside a 2rem
    // column where it would force that column wider than its neighbours and
    // clip the chart at narrow widths or high zoom.
    body = body.child(text(
        format!("peak {} · {}", peak.short_date, peak.tokens_str),
        Size::Xs,
        palette::current().text_muted,
    ));
    if older_count > 0 {
        body = body.child(text(
            format!("{older_count} older days rolled into history"),
            Size::Xs,
            palette::current().text_faint,
        ));
    }
    body
}

/// A plain table model consumed directly by the GUI renderer. The first
/// column is the full name; later columns are numeric and right aligned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Table {
    pub headers: Vec<String>,
    pub rows: Vec<TableRow>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableRow {
    pub cells: Vec<String>,
    pub faint: bool,
    pub estimated: bool,
}

impl TableRow {
    fn new(cells: Vec<String>) -> Self {
        Self {
            cells,
            faint: false,
            estimated: false,
        }
    }
}

pub(crate) fn project_table(rows: &[ProjectRow]) -> Table {
    Table {
        headers: ["Project", "Cost", "Tokens", "Sessions"]
            .into_iter()
            .map(str::to_string)
            .collect(),
        rows: rows
            .iter()
            .map(|project| {
                TableRow::new(vec![
                    project.name.clone(),
                    project.cost_str.clone(),
                    project.tokens_str.clone(),
                    project.sessions_str.clone(),
                ])
            })
            .collect(),
    }
}

pub(crate) fn model_table(rows: &[ModelRow]) -> Table {
    // Match the terminal: an entirely unmeasured cache column is omitted,
    // while a row without its own split stays blank rather than claiming 0%.
    let show_cache = rows.iter().any(|model| model.cache_cell.is_some());
    let mut headers = vec!["Model", "Cost", "Tokens"];
    if show_cache {
        headers.push("Cache");
    }
    headers.push("Requests");
    let mut painted = Vec::new();
    for model in rows {
        let mut cells = vec![
            model.name.clone(),
            model.cost_str.clone(),
            model.tokens_str.clone(),
        ];
        if show_cache {
            cells.push(
                model
                    .cache_cell
                    .as_deref()
                    .and_then(|cell| cell.split_whitespace().next())
                    .unwrap_or("")
                    .to_string(),
            );
        }
        cells.push(model.calls_str.clone());
        painted.push(TableRow {
            estimated: model.estimated,
            ..TableRow::new(cells)
        });
        for (index, variant) in model.variants.iter().enumerate() {
            let prefix = if index + 1 == model.variants.len() {
                "└─ "
            } else {
                "├─ "
            };
            let mut cells = vec![
                format!("{prefix}{}", variant.name),
                variant.cost_str.clone(),
                variant.tokens_str.clone(),
            ];
            if show_cache {
                cells.push(String::new());
            }
            cells.push(variant.calls_str.clone());
            painted.push(TableRow {
                faint: true,
                ..TableRow::new(cells)
            });
        }
    }
    Table {
        headers: headers.into_iter().map(str::to_string).collect(),
        rows: painted,
    }
}

fn table_line(cells: &[String], faint: bool, estimated: bool, header: bool) -> Div {
    let mut line = div()
        .flex()
        .flex_row()
        .items_start()
        .gap(rems(0.5))
        .py(rems(0.15));
    for (index, value) in cells.iter().enumerate() {
        let color = if header {
            palette::current().text_muted
        } else if index == 1 && estimated {
            palette::current().amber
        } else if faint {
            palette::current().text_faint
        } else if index == 0 {
            palette::current().text_strong
        } else {
            palette::current().text_muted
        };
        let cell = text(value.clone(), Size::Xs, color);
        line = line.child(if index == 0 {
            // No truncation: a long project or model name wraps in its own
            // flexible column while the numeric columns shrink in step.
            cell.flex_1().min_w_0()
        } else {
            // Numeric columns share one basis and shrink together, so a
            // narrow card ellipsizes a value inside its own column instead
            // of painting it over the name. Right alignment keeps every row
            // lined up at any width or zoom.
            cell.flex_basis(rems(6.0))
                .flex_shrink()
                .min_w_0()
                .text_right()
                .truncate()
        });
    }
    line
}

fn table(table: &Table) -> Div {
    let mut body = div()
        .flex()
        .flex_col()
        .child(table_line(&table.headers, false, false, true));
    for row in &table.rows {
        body = body.child(table_line(&row.cells, row.faint, row.estimated, false));
    }
    body
}

fn wide_card_shell(title: &str) -> Div {
    // Project/model tables need the whole row at the standard window width;
    // squeezing five columns into a half-width card was what produced the
    // clipped names and overlapping values.
    card_shell(title).flex_basis(rems(46.0))
}

/// The collapsed card shows its top rows; expanding is a local paint choice,
/// never a view-model mutation. All variants stay attached to their model.
pub(crate) fn visible_rows<T>(rows: &[T], cap: usize, expanded: bool) -> &[T] {
    if expanded || rows.len() <= cap {
        rows
    } else {
        &rows[..cap]
    }
}

/// A collapsed card reports how much it is hiding, with rolled-up totals when
/// the view model has them. An expanded card offers the way back.
pub(crate) fn more_label(
    expanded: bool,
    hidden: usize,
    remainder: Option<&RemainderRow>,
) -> String {
    let mut label = if expanded {
        "collapse".to_string()
    } else {
        format!("+{hidden} more")
    };
    let Some(remainder) = remainder else {
        return label;
    };
    let parts = [
        remainder
            .cost_str
            .as_ref()
            .map(|cost| format!("cost {cost}")),
        remainder
            .tokens_str
            .as_ref()
            .map(|tokens| format!("{tokens} tokens")),
        remainder
            .calls_str
            .as_ref()
            .map(|calls| format!("{calls} calls")),
    ];
    let totals = parts.into_iter().flatten().collect::<Vec<_>>().join(" · ");
    if !totals.is_empty() {
        label.push_str(" · ");
        label.push_str(&totals);
    }
    label
}

/// Expand or collapse without changing the shared card index ring. Plain
/// clickable rows are the established dashboard idiom, so this adds no state
/// machine or keyboard binding of its own.
fn more_row(
    kind: ExpandableCard,
    expanded: bool,
    hidden: usize,
    remainder: Option<&RemainderRow>,
    cx: &mut Context<crate::Dashboard>,
) -> Stateful<Div> {
    let shown = palette::current();
    let id = match kind {
        ExpandableCard::Projects => "usage-more-projects",
        ExpandableCard::Models => "usage-more-models",
        ExpandableCard::Tools => "usage-more-tools",
    };
    div()
        .id(id)
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .mt(rems(0.35))
        .px(rems(0.6))
        .py(rems(0.35))
        .rounded_sm()
        .cursor_pointer()
        .hover(|row| row.bg(rgb(shown.panel_hi)))
        .on_click(cx.listener(move |_this, _event, _window, cx| {
            toggle_card(kind);
            cx.notify();
        }))
        .child(text(
            more_label(expanded, hidden, remainder),
            Size::Xs,
            shown.accent,
        ))
        .child(text(
            if expanded { "show top rows" } else { "expand" },
            Size::Xs,
            shown.text_faint,
        ))
}

/// By Project: full name, cost, tokens and sessions in separate columns.
fn projects_card(
    rows: &[ProjectRow],
    remainder: &Option<RemainderRow>,
    cx: &mut Context<crate::Dashboard>,
) -> Div {
    let expanded = card_is_expanded(ExpandableCard::Projects);
    let mut body = wide_card_shell("By project · cost, tokens, sessions");
    if rows.is_empty() {
        return body.child(empty_note("projects"));
    }
    body = body.child(table(&project_table(visible_rows(
        rows,
        PROJECT_CARD_CAP,
        expanded,
    ))));
    if rows.len() > PROJECT_CARD_CAP {
        body = body.child(more_row(
            ExpandableCard::Projects,
            expanded,
            rows.len() - PROJECT_CARD_CAP,
            remainder.as_ref(),
            cx,
        ));
    }
    body
}

/// By Model: parent and variant rows share aligned columns, including the
/// measured cache percentage when the ledger has one.
fn models_card(
    rows: &[ModelRow],
    remainder: &Option<RemainderRow>,
    cx: &mut Context<crate::Dashboard>,
) -> Div {
    let expanded = card_is_expanded(ExpandableCard::Models);
    let mut body = wide_card_shell("By model · cost, tokens, cache, requests");
    if rows.is_empty() {
        return body.child(empty_note("models"));
    }
    body = body.child(table(&model_table(visible_rows(
        rows,
        MODEL_CARD_CAP,
        expanded,
    ))));
    if rows.len() > MODEL_CARD_CAP {
        body = body.child(more_row(
            ExpandableCard::Models,
            expanded,
            rows.len() - MODEL_CARD_CAP,
            remainder.as_ref(),
            cx,
        ));
    }
    body
}

/// Core Tools: name, calls, bar against the top tool.
fn tools_card(
    rows: &[ToolRow],
    remainder: &Option<RemainderRow>,
    cx: &mut Context<crate::Dashboard>,
) -> Div {
    let expanded = card_is_expanded(ExpandableCard::Tools);
    let mut body = card_shell("Core tools · calls");
    if rows.is_empty() {
        return body.child(empty_note("tool calls"));
    }
    for t in visible_rows(rows, TOOL_CARD_CAP, expanded) {
        body = body.child(row(
            text(t.name.clone(), Size::Xs, palette::current().text_normal),
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(rems(0.5))
                .child(bar(t.bar_ratio, chart_tones().mid))
                .child(text(
                    t.call_count.to_string(),
                    Size::Xs,
                    palette::current().text_muted,
                )),
        ));
    }
    if rows.len() > TOOL_CARD_CAP {
        body = body.child(more_row(
            ExpandableCard::Tools,
            expanded,
            rows.len() - TOOL_CARD_CAP,
            remainder.as_ref(),
            cx,
        ));
    }
    body
}

/// By Activity: category, cost, turns, one-shot share, bar against the
/// costliest category. The eight-row cap lives in the shared view model.
fn activities_card(rows: &[ActivityRow]) -> Div {
    let mut body = card_shell("By activity · cost, turns, one-shot");
    if rows.is_empty() {
        return body.child(empty_note("activity"));
    }
    for a in rows {
        body = body.child(
            div()
                .flex()
                .flex_col()
                .gap(rems(0.2))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(rems(0.5))
                        .child(text(
                            a.category.clone(),
                            Size::Xs,
                            palette::current().text_normal,
                        ))
                        .child(
                            text(
                                format!(
                                    "{} · {} turns · {} one-shot",
                                    a.cost_str, a.turns, a.one_shot_str
                                ),
                                Size::Xs,
                                palette::current().text_muted,
                            )
                            .truncate(),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .w_full()
                        .child(bar(a.bar_ratio, chart_tones().soft)),
                ),
        );
    }
    body
}

fn band_color(b: HitBand) -> u32 {
    match b {
        HitBand::High => palette::current().green,
        HitBand::Mid => palette::current().amber,
        HitBand::Low => palette::current().red,
    }
}

/// Cache Efficiency sits beside the chart instead of competing with the
/// project table. Three model lines and savings answer the useful question;
/// the existing Enter breakdown owns the full price arithmetic.
fn cache_card(cache: &Option<opencrabs::ui_core::usage::view_model::CacheView>) -> Div {
    let mut body = card_shell("Cache efficiency · read hits");
    let Some(c) = cache else {
        return body.child(empty_note("cache splits"));
    };
    body = body.child(row(
        text(
            "overall".to_string(),
            Size::Xs,
            palette::current().text_muted,
        ),
        text(
            format!("{:.0}%", c.overall_pct),
            Size::Sm,
            band_color(c.overall_band),
        ),
    ));
    if c.models.is_empty() {
        if let Some(line) = &c.fallback_line {
            body = body.child(text(line.clone(), Size::Xs, palette::current().text_muted));
        }
    } else {
        for m in c.models.iter().take(CACHE_VISIBLE_MODELS) {
            body = body.child(row(
                text(m.model.clone(), Size::Xs, palette::current().text_normal),
                text(
                    format!(
                        "{:.0}% · {} cached · {} saved",
                        m.hit_pct, m.cached_str, m.saved_str
                    ),
                    Size::Xs,
                    band_color(m.band),
                ),
            ));
        }
        if c.models.len() > CACHE_VISIBLE_MODELS {
            body = body.child(text(
                format!(
                    "+{} more models in the price breakdown",
                    c.models.len() - CACHE_VISIBLE_MODELS
                ),
                Size::Xs,
                palette::current().text_faint,
            ));
        }
    }
    body = body.child(text(
        format!("{} saved against full input rates", c.total.saved_str),
        Size::Xs,
        palette::current().text_muted,
    ));
    body = body.child(text(
        c.footnote1.clone(),
        Size::Xs,
        palette::current().text_faint,
    ));
    body.child(text(
        "Enter: full cache-price breakdown",
        Size::Xs,
        palette::current().text_faint,
    ))
}

/// One visible period-switcher segment. The window attaches its click and
/// keyboard handling; this only paints the active state.
pub fn period_tab(label: &str, active: bool) -> Div {
    div()
        .px(rems(0.75))
        .py(rems(0.35))
        .rounded_md()
        .bg(rgb(if active {
            palette::current().panel_hi
        } else {
            palette::current().panel
        }))
        .border_1()
        .border_color(rgb(if active {
            palette::current().focus
        } else {
            palette::current().track
        }))
        .child(text(
            label.to_string(),
            Size::Xs,
            if active {
                palette::current().text_strong
            } else {
                palette::current().text_muted
            },
        ))
}

/// Curated chart data, with a compatibility path for a newer window paired
/// with an older host: legacy daily rows were newest-first, so reverse them
/// locally and cap them before painting.
pub(crate) fn chart_rows(vm: &UsageViewModel) -> (Vec<DailyRow>, usize) {
    let legacy = vm.daily_chart.is_empty() && !vm.daily.is_empty();
    let mut rows = if legacy {
        vm.daily.iter().rev().cloned().collect::<Vec<_>>()
    } else {
        vm.daily_chart.clone()
    };
    rows.truncate(DAILY_CHART_CAP);
    let older = if legacy {
        vm.daily_older_count
            .max(vm.daily.len().saturating_sub(DAILY_CHART_CAP))
    } else {
        vm.daily_older_count
    };
    (rows, older)
}

fn focus_card(card: Div, index: usize, focused: usize) -> Div {
    let color = if index == focused {
        palette::current().focus
    } else {
        palette::current().panel
    };
    card.border_1().border_color(rgb(color))
}

/// The whole dashboard body: four pinned summary cells with mini-trends, a
/// chart/cache pair, then the bounded secondary cards. Focus indices stay
/// 0 daily, 1 projects, 2 models, 3 tools, 4 activity, 5 cache regardless of
/// the visual grouping, so the key layer and its Enter contract do not move.
pub fn dashboard(vm: &UsageViewModel, focused: usize, cx: &mut Context<crate::Dashboard>) -> Div {
    let (chart, older_count) = chart_rows(vm);
    let token_trend = trend_strip(&chart, TrendMetric::Tokens);
    let cost_trend = trend_strip(&chart, TrendMetric::Cost);
    let session_trend = trend_strip(&chart, TrendMetric::Sessions);
    let call_trend = trend_strip(&chart, TrendMetric::Calls);
    let daily = focus_card(
        daily_chart_card(&chart, older_count).flex_basis(rems(30.0)),
        0,
        focused,
    );
    let cache = focus_card(cache_card(&vm.cache).flex_basis(rems(20.0)), 5, focused);
    let projects = focus_card(
        projects_card(&vm.projects, &vm.projects_remainder, cx),
        1,
        focused,
    );
    let models = focus_card(
        models_card(&vm.models, &vm.models_remainder, cx),
        2,
        focused,
    );
    let tools = focus_card(tools_card(&vm.tools, &vm.tools_remainder, cx), 3, focused);
    let activities = focus_card(activities_card(&vm.activities), 4, focused);

    div()
        .flex()
        .flex_col()
        .gap(rems(1.0))
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap(rems(0.75))
                .child(cell(
                    KPI_TITLES[0],
                    &vm.summary.tokens_str,
                    None,
                    token_trend,
                ))
                .child(cell(
                    KPI_TITLES[1],
                    &vm.summary.cost_str,
                    vm.summary.unpriced_marker.as_deref(),
                    cost_trend,
                ))
                .child(cell(
                    KPI_TITLES[2],
                    &vm.summary.sessions_str,
                    None,
                    session_trend,
                ))
                .child(cell(KPI_TITLES[3], &vm.summary.calls_str, None, call_trend)),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_start()
                .gap(rems(0.75))
                .child(daily)
                .child(cache),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_start()
                .gap(rems(0.75))
                .child(projects)
                .child(models)
                .child(tools)
                .child(activities),
        )
}

/// One pinned summary cell: unit-bearing label, formatted value, mini-trend,
/// and the existing unpriced warning. No new summary arithmetic lives here.
fn cell(label: &str, value: &str, footnote: Option<&str>, trend: [f64; 4]) -> Div {
    let mut c = div()
        .flex()
        .flex_col()
        .gap(rems(0.25))
        .flex_basis(rems(9.0))
        .flex_grow()
        .flex_shrink()
        .bg(rgb(crate::palette::current().panel_hi))
        .rounded_md()
        .px(rems(1.0))
        .py(rems(0.6))
        .child(text(
            label.to_string(),
            Size::Xs,
            palette::current().text_muted,
        ))
        .child(
            div()
                .truncate()
                .child(text(value.to_string(), Size::Xl, palette::current().text)),
        )
        .child(trend_strip_view(trend));
    if let Some(note) = footnote {
        c = c.child(text(note.to_string(), Size::Xs, palette::current().warn));
    }
    c
}
