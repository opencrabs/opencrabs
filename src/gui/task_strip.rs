//! The running detached command's strip above the input.
//!
//! Moved out of the crate root as pure code motion: the functions, their
//! comments and their tests are unchanged, only the module boundary is new.

use super::*;

/// What a click on the task strip runs: the window mints it, the strip only
/// calls it.
pub(crate) type StripTap = Rc<dyn Fn(&mut Window, &mut App)>;

/// The running detached command, above the input.
///
/// Same formatter as the TUI (`tui::render::background`), so the two surfaces
/// cannot disagree about what a running task looks like. No border and no
/// percentage width: it sits in the column flow and disappears when idle. It
/// aligns to the chat's right edge and prints in the palette's cyan, which is
/// where the owner reads a background job (#2617).
///
/// The right alignment is not the whole row: the label keeps a gutter and a
/// clip, so in a narrow pane it stops at the pane's padding instead of
/// touching the border, and a long command ellipsizes instead of painting
/// over the neighbouring leaf (#2622).
///
/// A plain click, the press and release the drag test below lets through,
/// opens the session's task list. `on_tap` is that click, minted by the
/// window, and `None` leaves the strip a label. A drag is the copy gesture
/// (#2678): the window also mints what a drag copies, `on_copy`, so the
/// clipboard can take the roster's full commands rather than the folded
/// label this strip paints (#3209). `None` leaves the drag nothing to do.
pub(crate) fn task_strip(text: String, on_tap: Option<StripTap>, on_copy: Option<StripTap>) -> Div {
    // The press outlives the frame it landed in. The strip is rebuilt on every
    // render, and while a turn streams or the elapsed time ticks a render
    // lands between most presses and their release: a press kept in a cell
    // minted here was gone by the time the release looked for it, so the
    // click opened the list only when no frame happened to fall in between.
    thread_local! {
        static STRIP_PRESS: std::cell::Cell<Option<Point<Pixels>>> =
            const { std::cell::Cell::new(None) };
    }
    let clickable = on_tap.is_some();
    div()
        .when(clickable, |d| d.cursor_pointer())
        .flex()
        .flex_row()
        .items_center()
        .justify_end()
        .w_full()
        .min_w_0()
        .gap_2()
        .px_2()
        .text_xs()
        .text_color(rgb(palette::current().teal))
        .on_mouse_down(MouseButton::Left, move |ev, _window, _app| {
            STRIP_PRESS.with(|press| press.set(Some(ev.position)));
        })
        .on_mouse_up(MouseButton::Left, move |ev, window, app| {
            let Some(from) = STRIP_PRESS.with(|press| press.take()) else {
                return;
            };
            if (ev.position - from).magnitude() <= 2.0 {
                if let Some(tap) = on_tap.as_ref() {
                    tap(window, app);
                }
                return;
            }
            if let Some(copy) = on_copy.as_ref() {
                copy(window, app);
            }
        })
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .truncate()
                .child(SharedString::from(format!("⏳ {text}"))),
        )
}

/// One open task's output as the window last read it.
pub(crate) struct TaskTail {
    pub(crate) read_at: std::time::Instant,
    pub(crate) path: Option<opencrabs::brain::agent::service::TaskOutput>,
    pub(crate) text: Option<SharedString>,
}

/// One open task's output when the task runs on a PAIRED crab (#3323).
///
/// The path is the HOST's, so it is a name and not something this process can
/// open: the text beside it is what the host read and scrubbed for us. A
/// separate type from [`TaskTail`] on purpose, because the two must never be
/// confused at a call site: one is a file here, the other is a file there.
pub(crate) struct RemoteTaskTail {
    pub(crate) read_at: std::time::Instant,
    /// The host's path for the output, printed in the detail's subtitle so a
    /// reader can go and look at it on that machine.
    pub(crate) path: Option<String>,
    pub(crate) text: Option<SharedString>,
}
