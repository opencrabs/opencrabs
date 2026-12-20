//! Split panes, stage one (#2438): the chat shows two sessions side by side
//! (`ctrl+shift+|`) or stacked (`ctrl+shift+_`). This module holds the chord
//! and the layout rule; the window owns the panes and their transcripts.

use serde::{Deserialize, Serialize};

/// How the two panes sit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Layout {
    /// Side by side, a vertical divider: `ctrl+shift+|`.
    Side,
    /// One above the other, a horizontal divider: `ctrl+shift+_`.
    Stack,
}

impl Layout {
    /// The label the menu and the dialog print for this layout.
    pub fn label(self) -> &'static str {
        match self {
            Layout::Side => "|",
            Layout::Stack => "_",
        }
    }

    /// Whether the second pane is laid out as a column rather than a row.
    pub fn is_stacked(self) -> bool {
        matches!(self, Layout::Stack)
    }
}

/// The narrowest a pane may be dragged to, in px (#2476). Below this a pane
/// stops being a transcript and becomes a strip, so the drag stops here while
/// the span can afford it.
pub const MIN_PANE_PX: f32 = 240.0;

/// The share a pane keeps when the span cannot afford [`MIN_PANE_PX`] panes
/// (#2684). A fixed floor eats the whole range once the split gets narrow, so
/// a four pane window froze the dividers exactly where tuning mattered. Ten
/// percent per pane always leaves the pair a real range to trade in.
pub const MIN_PANE_RATIO: f32 = 0.1;

/// The share of the span the fixed floor may claim across every pane of a
/// split before it gives way to [`MIN_PANE_RATIO`]. Below this the panes are
/// still comfortable; above it a fixed floor would leave the drag nowhere to
/// go.
pub const FLOOR_BUDGET: f32 = 0.8;

/// The share the panes start from: an even split (#2473, #2476).
pub const EVEN_SHARE: f32 = 0.5;

/// The smallest share one pane of a `count` pane split may hold in `span` px
/// (#2684).
///
/// While the fixed [`MIN_PANE_PX`] floor fits inside [`FLOOR_BUDGET`] it is
/// the honest number: 240px is the width below which a pane stops being a
/// transcript. Once the span cannot afford that, the floor becomes
/// proportional, so a narrow split keeps a real range instead of freezing.
pub fn pane_floor(span: f32, count: usize) -> f32 {
    if !span.is_finite() || span <= 0.0 || count == 0 {
        return MIN_PANE_RATIO;
    }
    let fixed = MIN_PANE_PX / span;
    if fixed * count as f32 <= FLOOR_BUDGET && fixed < EVEN_SHARE {
        fixed
    } else {
        MIN_PANE_RATIO
    }
}

/// The first pane's share of the pane area after a drag step (#2476, #2684).
///
/// `travelled` is how far the pointer moved along the drag axis in px and
/// `span` is the pane area along that axis. The result is clamped so neither
/// pane can be dragged under [`pane_floor`], which keeps a fixed 240px floor
/// while the span can afford it and falls back to a proportional one when it
/// cannot: a divider that refuses to move is worse than a narrow pane.
pub fn share_after_drag(from_share: f32, travelled: f32, span: f32) -> f32 {
    if !span.is_finite() || span <= 0.0 {
        return from_share;
    }
    let floor = pane_floor(span, 2);
    (from_share + travelled / span).clamp(floor, 1.0 - floor)
}

/// The split chord for a keystroke holding control, or None (#2438, #2471).
///
/// The shifted glyph arrives as `key_char` on most layouts (`|` and `_`), and
/// as the base key with shift held on others (`\` and `-`), so both are
/// accepted. The glyph alone is enough: macOS folds shift into it and reports
/// `shift = false` for a keystroke that plainly typed `|` (`gpui`
/// `platform/mac/events.rs`), so demanding `control && shift` here meant the
/// chord could never fire on the window it was written for (#2471).
pub fn chord_layout(
    key: &str,
    key_char: Option<&str>,
    control: bool,
    shift: bool,
) -> Option<Layout> {
    if !control {
        return None;
    }
    match key_char.unwrap_or(key) {
        "|" => return Some(Layout::Side),
        "_" => return Some(Layout::Stack),
        _ => {}
    }
    // The base key still needs shift: ctrl+- is zoom out and a bare ctrl+\ is
    // nothing, so neither may open a pane.
    if !shift {
        return None;
    }
    match key {
        "\\" => Some(Layout::Side),
        "-" => Some(Layout::Stack),
        _ => None,
    }
}

/// Which way a rotation chord walks the caret between the panes (#2580, #2579).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaneRotation {
    /// `alt+tab`: the next pane, in the order the eye reads.
    Clockwise,
    /// The pane before it: `alt+shift+tab` where the platform delivers it,
    /// and `ctrl+shift+tab` in the window on every platform (#3519).
    Anticlockwise,
}

/// The rotation chord for a keystroke, or None (#2580, #2579, #3519).
///
/// Alt is the whole point of the forward chord. `Tab` alone belongs to the
/// emoji picker, the follow-up suggestion and the rail, so rotating on it
/// made the two fight for one keystroke in the window while the terminal
/// had already moved to Alt (#2580). The platform key is refused, so
/// `cmd+alt+tab` stays the window manager's, and alt with control is
/// refused too, so `ctrl+alt+tab` stays free instead of rotating by
/// accident.
///
/// The step back has two spellings. `alt+shift+tab` is the one the terminal
/// answers, and the window answers it wherever its platform delivers it. On
/// macOS it never arrives: the window toolkit hands any tab without a
/// character to the system input context first, and with alt held that
/// context swallows the key (#3519). Control skips that context, so the
/// window answers `ctrl+shift+tab` on every platform.
///
/// Shift is read from the modifier, and a shifted tab is also accepted as
/// `backtab`, because that is the spelling a terminal hands over once shift
/// has been folded into the key.
pub fn rotation_chord(
    key: &str,
    alt: bool,
    control: bool,
    platform: bool,
    shift: bool,
) -> Option<PaneRotation> {
    // `cmd+alt+tab` is the window manager's, `ctrl+alt+tab` stays free, and
    // any other key is not this chord.
    if platform || (alt && control) || !matches!(key, "tab" | "backtab") {
        return None;
    }
    // A shifted tab folded into the key is the `backtab` spelling (#2579).
    let shifted = shift || key == "backtab";
    match (alt, control, shifted) {
        // `alt+tab`: the next pane, in the order the eye reads.
        (true, false, false) => Some(PaneRotation::Clockwise),
        // `alt+shift+tab`: the pane before it, where the platform delivers it.
        (true, false, true) => Some(PaneRotation::Anticlockwise),
        // `ctrl+shift+tab`: the same step back, on every platform (#3519).
        (false, true, true) => Some(PaneRotation::Anticlockwise),
        // `ctrl+tab` is not this chord, and neither is a lone shift.
        _ => None,
    }
}

/// The leaf a rotation lands on (#2580, #2579).
///
/// `at` is the leaf the caret holds now and `len` how many leaves the tree
/// draws. A single leaf has nowhere to go, which is how the window tells a
/// live split from a full-width pane, and an `at` outside the tree is refused
/// rather than wrapped into a pane the user never saw.
pub fn rotated_index(at: usize, len: usize, rotation: PaneRotation) -> Option<usize> {
    if len < 2 || at >= len {
        return None;
    }
    Some(match rotation {
        PaneRotation::Clockwise => (at + 1) % len,
        PaneRotation::Anticlockwise => (at + len - 1) % len,
    })
}

/// Rows every pane spends on its own chrome: the top and bottom border.
pub const PANE_CHROME_ROWS: u16 = 2;

/// The fewest rows a pane's transcript may be squeezed to. Below this the
/// answer is not readable, so a pane gives up its strip instead of its body.
pub const PANE_BODY_FLOOR: u16 = 3;

/// Rows a pane's input takes. This is the TUI input box's real size: one
/// content row plus two borders, reused verbatim for the focused pane so
/// scroll and cursor math stay identical to the window input. The input does
/// not shrink on a short pane; the strip and the queue give way first.
pub const PANE_INPUT_ROWS: u16 = 3;

/// Rows a pane spends on its own compact footer: the model, the approval
/// policy and the pane's place in the split. It is the window status bar
/// moved inside the session panel, so it stays attached to the pane it
/// describes instead of spanning the whole window (#2575).
pub const PANE_FOOTER_ROWS: u16 = 1;

/// The fewest rows a compact plan strip can carry: the title row, the running
/// task and enough left over to read them apart.
pub const PANE_STRIP_MIN: u16 = 3;

/// The most rows a compact strip ever takes. Anything longer belongs in the
/// full checklist, which keeps the pane from turning into a plan viewer.
pub const PANE_STRIP_MAX: u16 = 4;

/// How a pane divides the rows inside its own border, top to bottom.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PaneRows {
    /// Transcript rows.
    pub body: u16,
    /// Compact plan strip rows, 0 when the pane cannot afford one.
    pub strip: u16,
    /// Queued-message preview rows, 0 when unaffordable or nothing queued.
    pub queue: u16,
    /// Input rows.
    pub input: u16,
    /// Footer rows at the very bottom of the pane, 0 when the pane cannot
    /// afford one.
    pub footer: u16,
}

impl PaneRows {
    /// Rows inside the pane's border, the sum the four fields must equal.
    pub fn inner(self) -> u16 {
        self.body + self.strip + self.queue + self.input + self.footer
    }
}

/// Rows a pane's compact plan strip may take (#2494).
///
/// The budget is pane-local on purpose: it reads the pane's own height and
/// nothing else, so two panes side by side can never take rows from each
/// other and moving focus cannot resize a strip. The yield order is fixed:
/// the transcript floor is reserved first, then the input, and the strip gets
/// whatever is left. A pane too short for [`PANE_STRIP_MIN`] rows after both
/// gets no strip at all, which is why an unfocused pane with no plan and a
/// focused pane with one can sit next to each other without either blanking.
pub fn pane_strip_height(pane_height: u16, desired: u16) -> u16 {
    // A pane with no plan asks for nothing and gets nothing: the clamp below
    // only raises a real request to a readable minimum, it never invents one.
    if desired == 0 {
        return 0;
    }
    let inner = pane_height.saturating_sub(PANE_CHROME_ROWS);
    let room = inner
        .saturating_sub(PANE_INPUT_ROWS)
        .saturating_sub(PANE_BODY_FLOOR);
    if room < PANE_STRIP_MIN {
        return 0;
    }
    desired.clamp(PANE_STRIP_MIN, room.min(PANE_STRIP_MAX))
}

/// Divide one pane's inner rows into transcript, strip and input (#2494).
///
/// [`pane_strip_height`] does the strip budget; this places it. The input is
/// fixed: a pane with no input has no reason to be on screen, and the
/// transcript floor is what makes the strip give way on a short pane.
pub fn pane_rows(pane_height: u16, desired_strip: u16) -> PaneRows {
    pane_rows_with(pane_height, desired_strip, 0)
}

/// [`pane_rows`] with a queued-message strip (#2494).
///
/// `desired_queue` is the request in rows (1 when the pane's session has a
/// queued message, 0 otherwise). The queue is the first thing to yield: it is
/// transient state, so when the pane cannot hold the transcript floor, the
/// input, and the plan strip with room left over, the queued preview is the
/// row that disappears. The plan strip is budgeted before the queue for the
/// same reason: a plan in flight outlives one queued message.
pub fn pane_rows_with(pane_height: u16, desired_strip: u16, desired_queue: u16) -> PaneRows {
    let inner = pane_height.saturating_sub(PANE_CHROME_ROWS);
    // The footer is identity, not content: it is reserved before anything
    // else, but only when the pane can spare the row. It yields to the
    // transcript floor, because a pane too short to read is worse than a
    // pane without a label.
    let footer = if inner >= PANE_INPUT_ROWS + PANE_BODY_FLOOR + PANE_FOOTER_ROWS {
        PANE_FOOTER_ROWS
    } else {
        0
    };
    let work = inner.saturating_sub(footer);
    let input = PANE_INPUT_ROWS.min(work);
    // Budget the strip against the rows the footer left behind, expressed in
    // the pane-height terms `pane_strip_height` expects.
    let strip = pane_strip_height(work.saturating_add(PANE_CHROME_ROWS), desired_strip);
    let fixed = input.saturating_add(strip).saturating_add(PANE_BODY_FLOOR);
    let queue = if desired_queue > 0 && work >= fixed.saturating_add(desired_queue) {
        desired_queue
    } else {
        0
    };
    PaneRows {
        body: work
            .saturating_sub(input)
            .saturating_sub(strip)
            .saturating_sub(queue),
        strip,
        queue,
        input,
        footer,
    }
}
