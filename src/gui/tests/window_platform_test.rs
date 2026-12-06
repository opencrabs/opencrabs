use crate::window_platform::{DecorationChoice, decoration_choice};

#[test]
fn x11_gets_native_chrome_and_wayland_keeps_client_controls() {
    assert_eq!(
        decoration_choice(None, Some(":0")),
        DecorationChoice::Server
    );
    assert_eq!(
        decoration_choice(Some("wayland-0"), None),
        DecorationChoice::Client
    );
    assert_eq!(
        decoration_choice(Some("wayland-0"), Some(":0")),
        DecorationChoice::Client
    );
    assert_eq!(decoration_choice(None, None), DecorationChoice::Client);
    assert_eq!(
        decoration_choice(Some(" "), Some(":0")),
        DecorationChoice::Server
    );
}

#[test]
fn the_window_options_use_the_session_choice() {
    let app = include_str!("../app.rs");
    let linux = app
        .split("#[cfg(target_os = \"linux\")]")
        .find_map(|part| {
            part.split("#[cfg(not(target_os = \"linux\"))]")
                .next()
                .filter(|part| {
                    part.contains("window_decorations: Some(window_platform::current())")
                })
        })
        .expect("Linux decoration choice");
    assert!(linux.contains("window_decorations:"));
    assert!(
        app.contains(
            "#[cfg(not(target_os = \"linux\"))]\n                window_decorations: None,"
        )
    );
}
