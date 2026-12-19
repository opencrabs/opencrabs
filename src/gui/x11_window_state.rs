//! Native X11 maximize state for the saved window frame (#3296).
//!
//! GPUI 0.2.2 reports X11 maximization only when both axes are set. Cinnamon
//! can set only `_NET_WM_STATE_MAXIMIZED_VERT`, so the saved file used to lose
//! that state. This module reads the EWMH property without changing GPUI.

#[cfg(any(target_os = "linux", test))]
pub(crate) fn x11_session(wayland_display: Option<&str>, display: Option<&str>) -> bool {
    let wayland = wayland_display.is_some_and(|value| !value.trim().is_empty());
    let x11 = display.is_some_and(|value| !value.trim().is_empty());
    // GPUI chooses Wayland when both are available. XWayland must not turn
    // that session back into an X11 geometry probe (#2813).
    !wayland && x11
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn state_is_maximized(
    atoms: &[u32],
    vertical: u32,
    horizontal: u32,
    hidden: u32,
) -> bool {
    // A minimized window can retain its maximize atoms. Match GPUI's hidden
    // guard, but accept either axis instead of requiring both (#3296).
    !atoms.contains(&hidden) && (atoms.contains(&vertical) || atoms.contains(&horizontal))
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn maximized(gpui: bool) -> bool {
    gpui
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn rgba_to_argb_icon(width: u32, height: u32, rgba: &[u8]) -> Vec<u32> {
    let mut icon = Vec::with_capacity(rgba.len() / 4 + 2);
    icon.extend([width, height]);
    icon.extend(rgba.as_chunks::<4>().0.iter().map(|pixel| {
        (u32::from(pixel[3]) << 24)
            | (u32::from(pixel[0]) << 16)
            | (u32::from(pixel[1]) << 8)
            | u32::from(pixel[2])
    }));
    icon
}

#[cfg(target_os = "linux")]
fn window_icon_data() -> Option<Vec<u32>> {
    let image = image::load_from_memory(crate::icon::LOGO_PNG).ok()?;
    let rgba = image.to_rgba8();
    let (width, height) = rgba.dimensions();
    Some(rgba_to_argb_icon(width, height, rgba.as_raw()))
}

#[cfg(target_os = "linux")]
pub(crate) fn maximized(gpui: bool) -> bool {
    use std::cell::RefCell;

    thread_local! {
        static PROBE: RefCell<Option<platform::Probe>> = const { RefCell::new(None) };
    }
    PROBE.with(|probe| {
        probe
            .borrow_mut()
            .get_or_insert_with(platform::Probe::new)
            .maximized(gpui)
    })
}

#[cfg(target_os = "linux")]
mod platform {
    use super::{state_is_maximized, window_icon_data, x11_session};
    use std::time::{Duration, Instant};
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{
        Atom, AtomEnum, ConnectionExt as _, GetPropertyReply, PropMode, Window,
    };
    use x11rb::rust_connection::RustConnection;
    use x11rb::wrapper::ConnectionExt as _;

    const PROPERTY_POLL: Duration = Duration::from_millis(100);
    const CONNECT_RETRY: Duration = Duration::from_secs(1);

    pub(super) struct Probe {
        enabled: bool,
        connection: Option<X11Connection>,
        connect_attempted_at: Option<Instant>,
        polled_at: Option<Instant>,
        last_state: Option<bool>,
        icon_set: bool,
    }

    impl Probe {
        pub(super) fn new() -> Self {
            Self {
                enabled: x11_session(
                    std::env::var("WAYLAND_DISPLAY").ok().as_deref(),
                    std::env::var("DISPLAY").ok().as_deref(),
                ),
                connection: None,
                connect_attempted_at: None,
                polled_at: None,
                last_state: None,
                icon_set: false,
            }
        }

        pub(super) fn maximized(&mut self, gpui: bool) -> bool {
            if !self.enabled {
                return gpui;
            }
            let now = Instant::now();
            if self
                .polled_at
                .is_some_and(|at| now.duration_since(at) < PROPERTY_POLL)
            {
                return self.last_state.unwrap_or(gpui);
            }
            self.polled_at = Some(now);
            self.last_state = self.read_state(now);
            self.last_state.unwrap_or(gpui)
        }

        fn read_state(&mut self, now: Instant) -> Option<bool> {
            if self.connection.is_none() {
                if self
                    .connect_attempted_at
                    .is_some_and(|at| now.duration_since(at) < CONNECT_RETRY)
                {
                    return None;
                }
                self.connect_attempted_at = Some(now);
                self.connection = X11Connection::new();
            }
            let connection = self.connection.as_mut()?;
            let window = match connection.window {
                Some(window) => window,
                None => {
                    let window = connection.find_window()?;
                    connection.window = Some(window);
                    window
                }
            };
            if !self.icon_set {
                if let Some(icon) = window_icon_data() {
                    connection.set_icon(window, &icon);
                    self.icon_set = true;
                }
            }
            connection.maximized(window)
        }
    }

    struct X11Connection {
        connection: RustConnection,
        root: Window,
        atoms: Atoms,
        window: Option<Window>,
    }

    impl X11Connection {
        fn new() -> Option<Self> {
            let (connection, screen) = x11rb::connect(None).ok()?;
            let root = connection.setup().roots.get(screen)?.root;
            let atoms = Atoms::new(&connection)?;
            Some(Self {
                connection,
                root,
                atoms,
                window: None,
            })
        }

        fn find_window(&self) -> Option<Window> {
            self.candidate_windows()
                .into_iter()
                .find(|window| self.is_main_window(*window))
        }

        fn candidate_windows(&self) -> Vec<Window> {
            if let Some(reply) = self.property(
                self.root,
                self.atoms.client_list,
                AtomEnum::WINDOW,
                u32::MAX,
            ) && let Some(windows) = reply.value32()
            {
                let windows = windows.collect::<Vec<_>>();
                if !windows.is_empty() {
                    return windows;
                }
            }
            self.connection
                .query_tree(self.root)
                .ok()
                .and_then(|cookie| cookie.reply().ok())
                .map(|reply| reply.children)
                .unwrap_or_default()
        }

        fn is_main_window(&self, window: Window) -> bool {
            let pid = self.property(window, self.atoms.pid, AtomEnum::CARDINAL, 1);
            let own_process = pid.is_some_and(|reply| {
                reply
                    .value32()
                    .is_some_and(|mut values| values.next() == Some(std::process::id()))
            });
            if !own_process {
                return false;
            }
            // GPUI writes WM_NAME during window creation and _NET_WM_PID on
            // the same window. The pair avoids adopting another client.
            self.property(window, AtomEnum::WM_NAME.into(), AtomEnum::STRING, 64)
                .is_some_and(|reply| reply.value.as_slice() == b"OpenCrabs")
        }

        fn set_icon(&self, window: Window, icon: &[u32]) {
            let Some(atom) = intern(&self.connection, "_NET_WM_ICON") else {
                return;
            };
            if let Ok(cookie) = self.connection.change_property32(
                PropMode::REPLACE,
                window,
                atom,
                AtomEnum::CARDINAL,
                icon,
            ) {
                let _ = cookie.check();
            }
        }

        fn maximized(&self, window: Window) -> Option<bool> {
            let reply = self.property(window, self.atoms.state, AtomEnum::ATOM, u32::MAX)?;
            let atoms = reply.value32()?.collect::<Vec<_>>();
            Some(state_is_maximized(
                &atoms,
                self.atoms.maximized_vertical,
                self.atoms.maximized_horizontal,
                self.atoms.hidden,
            ))
        }

        fn property(
            &self,
            window: Window,
            property: Atom,
            kind: AtomEnum,
            length: u32,
        ) -> Option<GetPropertyReply> {
            self.connection
                .get_property(false, window, property, kind, 0, length)
                .ok()?
                .reply()
                .ok()
        }
    }

    struct Atoms {
        client_list: Atom,
        pid: Atom,
        state: Atom,
        maximized_vertical: Atom,
        maximized_horizontal: Atom,
        hidden: Atom,
    }

    impl Atoms {
        fn new(connection: &RustConnection) -> Option<Self> {
            Some(Self {
                client_list: intern(connection, "_NET_CLIENT_LIST")?,
                pid: intern(connection, "_NET_WM_PID")?,
                state: intern(connection, "_NET_WM_STATE")?,
                maximized_vertical: intern(connection, "_NET_WM_STATE_MAXIMIZED_VERT")?,
                maximized_horizontal: intern(connection, "_NET_WM_STATE_MAXIMIZED_HORZ")?,
                hidden: intern(connection, "_NET_WM_STATE_HIDDEN")?,
            })
        }
    }

    fn intern(connection: &RustConnection, name: &str) -> Option<Atom> {
        connection
            .intern_atom(false, name.as_bytes())
            .ok()?
            .reply()
            .ok()
            .map(|reply| reply.atom)
    }
}
