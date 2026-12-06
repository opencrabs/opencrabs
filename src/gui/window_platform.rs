//! Window decoration choice, separate from the controls the window paints.
//!
//! X11 window managers such as Cinnamon's Muffin draw server decorations and
//! honour `WindowDecorations::Server`. Wayland still needs the client-side
//! controls from #2813 when its decoration protocol is unavailable.

#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DecorationChoice {
    Server,
    Client,
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn decoration_choice(
    wayland_display: Option<&str>,
    display: Option<&str>,
) -> DecorationChoice {
    let wayland = wayland_display.is_some_and(|value| !value.trim().is_empty());
    let x11 = display.is_some_and(|value| !value.trim().is_empty());
    match (wayland, x11) {
        (true, _) => DecorationChoice::Client,
        (false, true) => DecorationChoice::Server,
        // GPUI selects its own backend. Unknown sessions keep the older
        // fallback until the platform is known, rather than guessing X11.
        (false, false) => DecorationChoice::Client,
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn current() -> gpui::WindowDecorations {
    match decoration_choice(
        std::env::var("WAYLAND_DISPLAY").ok().as_deref(),
        std::env::var("DISPLAY").ok().as_deref(),
    ) {
        DecorationChoice::Server => gpui::WindowDecorations::Server,
        DecorationChoice::Client => gpui::WindowDecorations::Client,
    }
}
