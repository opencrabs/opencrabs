//! The crabs under the rail's logo (#3178, #3250): which crab this window is
//! talking to, and the others it can talk to.
//!
//! There is no column of its own. A click on the logo in the sidebar's brand
//! row unfolds the list under it: this machine's crab first, every paired one
//! in the store's order, and the row that pairs a new one last. The rail is a
//! cached view (#2933), so the list reaches it as a [`StripFrame`] of plain
//! data inside the rail's own frame, and the rows are minted there with the
//! rail's listeners. What lives here is the data, the paint of one crab's
//! square, and the Seeker's rows, so the list and the Seeker read the same
//! frame.
//!
//! Two rules the paint follows, both from the mockup that was approved:
//!
//! 1. **The accent belongs to the selection alone.** The ring and the text of
//!    the crab the window holds are the only orange in the list; a crab that
//!    is merely online gets a green dot, not a glow.
//! 2. **Health never moves a crab.** Order is the store's, so the row under
//!    the pointer cannot slide away between the press and the release.

use gpui::{AnyElement, Div, IntoElement, SharedString, div, prelude::*, rems, rgb};

use crate::instances::{Health, InstanceEntry, badge_tint, badge_title, health_mark};
use crate::palette;
use opencrabs::config::gui_theme;
use opencrabs::ui_core::palette::{CrabPick, PaletteAction, PaletteItem, PaletteKind};

/// A crab's square in rems: the rail's own mark slot (`RAIL_MARK_REMS`), so
/// the squares stand on the same axis as the logo above them.
pub(crate) const SQUARE_REM: f32 = 1.75;

/// One crab, resolved to what the paint reads.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct StripBadge {
    pub(crate) host_id: String,
    /// The mark the square draws: the owner's, or the label's initial.
    pub(crate) glyph: SharedString,
    /// The owner's name for it, as the row prints it.
    pub(crate) label: SharedString,
    /// The full label, URL and probe state, for the hover title.
    pub(crate) title: SharedString,
    pub(crate) health: Health,
}

impl StripBadge {
    fn from_entry(entry: &InstanceEntry, now: u64) -> Self {
        Self {
            host_id: entry.host_id().to_string(),
            glyph: SharedString::from(entry.glyph()),
            label: SharedString::from(entry.label().to_string()),
            title: SharedString::from(badge_title(entry, now)),
            health: entry.health,
        }
    }
}

/// Everything the list paints, resolved by the window.
///
/// `PartialEq` is load-bearing: it rides inside the rail's frame, and an equal
/// frame notifies nothing, so the probe cadence, the selection and the fold
/// are the only things that can wake the rail for it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct StripFrame {
    pub(crate) badges: Vec<StripBadge>,
    /// The paired crab the window holds; `None` is this machine's own.
    pub(crate) selected: Option<String>,
    /// The pairing modal is open, so the pairing row draws pressed.
    pub(crate) pairing: bool,
    /// The logo was clicked and the list is unfolded.
    pub(crate) open: bool,
}

impl StripFrame {
    /// Build from the window's model. `now` is the same clock the panel prints,
    /// so "offline há 5 min" cannot disagree between the two.
    pub(crate) fn from_model(
        model: &crate::instances::Instances,
        now: u64,
        selected: Option<&str>,
        pairing: bool,
        open: bool,
    ) -> Self {
        Self {
            badges: model
                .entries()
                .iter()
                .map(|entry| StripBadge::from_entry(entry, now))
                .collect(),
            selected: selected.map(str::to_string),
            pairing,
            open,
        }
    }
}

/// The Seeker's rows for the crabs, read from the same frame the rail's list
/// reads.
///
/// `None` is `[gui] instance_rail` off, and then there is not one row: the
/// Seeker must not offer a feature the window does not draw. With it on there
/// is a "trocar para" row for this crab and one per paired crab, the pairing
/// row, and per crab the "esquecer" and "nova morada" rows.
pub(crate) fn seeker_items(frame: Option<&StripFrame>) -> Vec<PaletteItem> {
    let Some(frame) = frame else {
        return Vec::new();
    };
    let crab = |title: String, subtitle: String, keywords: &str, pick: CrabPick| {
        PaletteItem::new(
            title,
            subtitle,
            PaletteKind::Action,
            PaletteAction::Crab(pick),
        )
        .with_keywords(keywords)
    };
    let mut items = vec![crab(
        "trocar para este crab".to_string(),
        "volta ao crab desta máquina".to_string(),
        "crab instance remote switch home local troca casa",
        CrabPick::Switch(None),
    )];
    for badge in &frame.badges {
        items.push(crab(
            format!("trocar para {}", badge.label),
            badge.title.to_string(),
            "crab instance remote switch open troca abrir",
            CrabPick::Switch(Some(badge.host_id.clone())),
        ));
    }
    items.push(crab(
        "emparelhar um crab".to_string(),
        "liga esta janela a um crab noutra máquina".to_string(),
        "crab instance remote pair add connect emparelhar novo",
        CrabPick::Pair,
    ));
    for badge in &frame.badges {
        items.push(crab(
            format!("esquecer {}", badge.label),
            "apaga o emparelhamento; voltar a falar com ele pede um código novo".to_string(),
            "crab instance remote forget remove unpair esquecer apagar",
            CrabPick::Forget(badge.host_id.clone()),
        ));
        items.push(crab(
            format!("nova morada de {}", badge.label),
            "aceita só um endereço onde o mesmo crab responde".to_string(),
            "crab instance remote address url repoint moved endereço morada",
            CrabPick::Repoint(badge.host_id.clone()),
        ));
    }
    items
}

/// This machine's square: the logo in a rounded square, ringed with the
/// accent while it is the crab the window holds.
pub(crate) fn home_square(held: bool) -> Div {
    let p = palette::current();
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(rems(SQUARE_REM))
        // A rounded square, like the rail's session marks and the topic tabs:
        // the list is part of the same chrome, and a circle among squares read
        // as a different widget (#3133).
        .rounded_md()
        .bg(rgb(p.panel_hi))
        .border_1()
        .border_color(rgb(if held { p.accent } else { p.track }))
        .child(crate::icon::banner_logo())
}

/// One paired crab's square: its own hue, its mark, and the health dot on its
/// shoulder.
///
/// Each crab wears a hue derived from its host id, so the list is
/// recognisable before any label is read. The wash and the ring are the same
/// hue at two strengths; the glyph mixes with the palette's own text colour,
/// which keeps it legible in the light theme too.
pub(crate) fn badge_square(badge: &StripBadge, held: bool) -> Div {
    let p = palette::current();
    let dot = match badge.health {
        Health::Up { .. } => p.green,
        Health::Down { .. } => p.red,
        Health::Unknown => p.text_faint,
    };
    let hue = tint_hue(badge_tint(&badge.host_id), &p);
    let wash = gui_theme::mix(p.panel, hue, 30, 100);
    let ring = gui_theme::mix(p.panel, hue, 62, 100);
    let glyph = gui_theme::mix(hue, p.text, 40, 100);
    let text = if held { p.accent } else { glyph };
    div()
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(rems(SQUARE_REM))
        .rounded_md()
        .bg(rgb(wash))
        .border_1()
        .border_color(rgb(if held { p.accent } else { ring }))
        .child(mark(badge, text, held))
        // The dot is the only thing health changes, and it sits on the
        // square's shoulder so it never widens the row.
        .child(
            div()
                .absolute()
                .bottom(rems(-0.125))
                .right(rems(-0.125))
                .flex()
                .items_center()
                .justify_center()
                .size(rems(0.5))
                .rounded_full()
                .bg(rgb(dot))
                .child(
                    div()
                        .text_size(rems(0.4375))
                        .text_color(rgb(p.bg))
                        .child(SharedString::from(health_mark(badge.health))),
                ),
        )
}

/// The pairing row's square: a quiet `+`, drawn pressed while the pairing
/// modal is open.
pub(crate) fn pair_square(pressed: bool) -> Div {
    let p = palette::current();
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(rems(SQUARE_REM))
        .rounded_md()
        .bg(rgb(if pressed { p.panel_hi } else { p.bg }))
        .border_1()
        .border_color(rgb(p.track))
        .child(
            div()
                .text_size(rems(0.75))
                .text_color(rgb(if pressed { p.text_muted } else { p.text_faint }))
                .child(SharedString::from("+")),
        )
}

/// The hue a crab's colour slot wears in the live palette.
///
/// The slots are palette colours rather than computed hues, so every crab's
/// tint follows the theme: switch to the light theme and the washes lighten
/// with it instead of burning a hole in the paper.
fn tint_hue(slot: usize, p: &palette::Palette) -> u32 {
    match slot % crate::instances::BADGE_TINTS {
        0 => p.blue,
        1 => p.teal,
        2 => p.green,
        3 => p.amber,
        4 => p.accent,
        _ => p.red,
    }
}

/// What a square draws: the owner's picture when the mark is one, the mark's
/// characters otherwise.
///
/// A mark can be a letter, an emoji, or one of the embedded pictures the topic
/// tabs pick from (`topic:`/`img:` names). Resolving it here, instead of
/// storing two kinds of value, keeps one field in the store: a crab's icon and
/// a topic's icon are the same pick (#3133).
fn mark(badge: &StripBadge, text: u32, held: bool) -> AnyElement {
    if let Some(picture) = crate::topic_icons::tab_icon(&badge.glyph, SQUARE_REM * 0.62) {
        return picture;
    }
    div()
        .text_size(rems(0.6875))
        .when(held, |d| d.font_weight(gpui::FontWeight::BOLD))
        .text_color(rgb(text))
        .child(badge.glyph.clone())
        .into_any_element()
}
