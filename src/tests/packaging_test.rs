//! Packaging assertions.
//!
//! The release tarballs are the only thing most users ever touch, and the
//! pipeline that builds them is not compiled, so a dropped line there is
//! invisible to `cargo test` unless something reads the workflow. These tests
//! pin the packaging decisions that give the binaries an icon and a launcher:
//! the macOS app bundle, the two Linux desktop entries, and the Homebrew cask
//! scaffold.

use std::path::{Path, PathBuf};

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(rel: &str) -> String {
    let path = repo().join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

#[test]
fn the_release_workflow_bundles_the_macos_app() {
    let workflow = read(".github/workflows/release.yml");

    assert!(
        workflow.contains("scripts/package-macos-app.sh"),
        "the release workflow no longer invokes the macOS bundle script, so the tarball ships a bare Mach-O and macOS falls back to the generic exec glyph"
    );
    assert!(
        workflow.contains("--out dist"),
        "the bundle step does not write to dist/, so the archive step has nothing to pack"
    );
    assert!(
        workflow.contains("OpenCrabs.app"),
        "the archive step does not name OpenCrabs.app, so the bundle never reaches the tarball"
    );
    assert!(
        workflow.contains("contains(matrix.asset_suffix, 'macos')"),
        "the bundle step is not gated to macOS, so it would run on targets that have no bundle. The macOS rows in this matrix are `os: self-hosted`, so the gate must key off asset_suffix, never matrix.os"
    );
}

#[test]
fn every_release_archive_contains_its_operating_systems_readme() {
    let workflow = read(".github/workflows/release.yml");
    let archive = workflow
        .split("- name: Create archive")
        .nth(1)
        .and_then(|s| s.split("\n      - name:").next())
        .expect("the archive step exists");

    for platform in ["macos", "windows", "linux"] {
        let path = format!("packaging/{platform}/README.txt");
        let guide = read(&path);
        for required in ["opencrabs", "opencrabs-gui", "https://docs.opencrabs.com"] {
            assert!(guide.contains(required), "{path}: missing {required}");
        }
        assert!(
            archive.contains(&path)
                || archive.contains(&format!("packaging/{platform}/README.txt")),
            "the release archive does not copy {path}"
        );
    }
    assert_eq!(archive.matches("README.txt").count(), 10);
    for payload in [
        "OpenCrabs Desktop.app",
        "opencrabs-gui",
        "opencrabs-gui.exe",
    ] {
        assert!(
            archive.contains(payload) && archive.contains("refusing to publish a partial archive"),
            "archive preflight must reject a missing {payload} before packing"
        );
    }
}

#[test]
fn the_macos_readme_covers_quarantine_and_full_disk_access() {
    let guide = read("packaging/macos/README.txt");
    for required in [
        "/Applications/OpenCrabs.app",
        "/Applications/OpenCrabs Desktop.app",
        "xattr -dr com.apple.quarantine",
        "System Settings > Privacy & Security > Full Disk Access",
    ] {
        assert!(
            guide.contains(required),
            "macOS guide is missing {required}"
        );
    }
}

#[test]
fn the_prerelease_archive_contains_the_linux_readme() {
    let workflow = read(".github/workflows/prerelease.yml");
    assert!(workflow.contains("packaging/linux/README.txt"));
    assert!(workflow.contains("opencrabs-gui.desktop opencrabs.png README.txt"));
}

#[test]
fn the_release_workflow_ships_the_linux_desktop_files() {
    let workflow = read(".github/workflows/release.yml");

    for file in [
        "opencrabs.desktop",
        "opencrabs-gui.desktop",
        "opencrabs.png",
    ] {
        assert!(
            workflow.contains(file),
            "the release workflow does not pack {file}, so a Linux install has no menu entry and no icon"
        );
    }
    assert!(
        workflow.contains("packaging/linux/"),
        "the release workflow does not copy the files out of packaging/linux/, so the tar would fail on a missing path"
    );
}

#[test]
fn the_desktop_entry_declares_what_a_launcher_needs() {
    let entry = read("packaging/linux/opencrabs.desktop");

    assert!(
        entry.starts_with("[Desktop Entry]"),
        "a .desktop file must open with the [Desktop Entry] group"
    );
    for line in [
        "Type=Application",
        "Exec=opencrabs",
        "Icon=opencrabs",
        "Terminal=true",
        "Categories=Development;",
    ] {
        assert!(
            entry.lines().any(|l| l == line),
            "missing `{line}` in the desktop entry"
        );
    }
}

#[test]
fn linux_gui_app_id_matches_its_desktop_startup_class() {
    let app = read("src/gui/app.rs");
    let entry = read("packaging/linux/opencrabs-gui.desktop");

    assert!(
        app.contains("app_id: Some(\"opencrabs-gui\".into())"),
        "the Linux window app_id must stay aligned with the desktop entry"
    );
    assert!(
        entry
            .lines()
            .any(|line| line == "StartupWMClass=opencrabs-gui"),
        "the GUI launcher StartupWMClass must match WindowOptions.app_id"
    );
}

#[test]
fn the_gui_desktop_entry_launches_the_window() {
    let entry = read("packaging/linux/opencrabs-gui.desktop");

    assert!(
        entry.starts_with("[Desktop Entry]"),
        "a .desktop file must open with the [Desktop Entry] group"
    );
    for line in [
        "Type=Application",
        "Exec=opencrabs-gui",
        "Icon=opencrabs",
        "Terminal=false",
        "Categories=Development;",
    ] {
        assert!(
            entry.lines().any(|l| l == line),
            "missing `{line}` in the GUI desktop entry"
        );
    }
    assert!(
        !entry.lines().any(|l| l == "Exec=opencrabs"),
        "the GUI entry points at the terminal client, so a menu click opens a terminal instead of the window"
    );
}

#[test]
fn the_prerelease_workflow_ships_the_same_linux_desktop_files() {
    let workflow = read(".github/workflows/prerelease.yml");

    for file in [
        "opencrabs.desktop",
        "opencrabs-gui.desktop",
        "opencrabs.png",
    ] {
        assert!(
            workflow.contains(file),
            "the prerelease workflow does not pack {file}, so a prerelease install has one launcher fewer than a release install"
        );
    }
}

#[test]
fn the_bundle_script_emits_a_bundle_that_opens_the_window() {
    let script = read("scripts/package-macos-app.sh");

    assert!(
        script.contains(r#"DESKTOP_APP="$OUT/OpenCrabs Desktop.app""#),
        "the packaging script no longer emits OpenCrabs Desktop.app, so double-clicking the only bundle opens the terminal client and the window is reachable only from a shell"
    );
    assert!(
        script.contains("com.opencrabs.desktop"),
        "the second bundle reuses the terminal bundle's CFBundleIdentifier, and LaunchServices treats two bundles with one identifier as the same app"
    );
    // One plist per bundle: the terminal client must keep the name /evolve
    // replaces in place, the window must name the GUI binary.
    for exec in [
        "<string>opencrabs</string>",
        "<string>opencrabs-gui</string>",
    ] {
        assert!(
            script.contains(&format!("<key>CFBundleExecutable</key>\n    {exec}")),
            "no Info.plist in the packaging script declares CFBundleExecutable {exec}"
        );
    }
}

#[test]
fn the_release_workflow_packs_both_macos_bundles() {
    let workflow = read(".github/workflows/release.yml");

    assert!(
        workflow.contains("\"OpenCrabs Desktop.app\""),
        "the release workflow does not pack OpenCrabs Desktop.app, so the download carries the window with no way to launch it"
    );
    assert!(
        workflow.contains("OpenCrabs.app opencrabs opencrabs-gui")
            || workflow.contains("OpenCrabs.app \"OpenCrabs Desktop.app\""),
        "the archive step no longer names the macOS bundles"
    );
}

#[test]
fn the_installer_installs_both_macos_bundles() {
    let installer = read("src/scripts/install.sh");

    assert!(
        installer.contains("OpenCrabs Desktop.app"),
        "the macOS installer copies only OpenCrabs.app, so an install script user gets the terminal bundle and no window"
    );
}

#[test]
fn the_desktop_icon_matches_the_shipped_asset() {
    let shipped = std::fs::read(repo().join("packaging/linux/opencrabs.png"))
        .expect("packaging/linux/opencrabs.png is missing");
    let source =
        std::fs::read(repo().join("src/assets/icon.png")).expect("src/assets/icon.png is missing");

    assert_eq!(
        shipped, source,
        "the packaged desktop icon drifted from src/assets/icon.png"
    );
}

#[test]
fn the_homebrew_cask_installs_the_bundle() {
    let cask = read("packaging/homebrew/opencrabs.rb");

    assert!(
        cask.contains("app \"OpenCrabs.app\""),
        "the cask does not install OpenCrabs.app, so a Homebrew install would still have no Dock icon"
    );
    assert!(
        cask.contains("app \"OpenCrabs Desktop.app\""),
        "the cask installs only the terminal bundle, so a Homebrew user gets a Dock icon that opens a terminal instead of the window"
    );
    for suffix in ["macos-arm64.tar.gz", "macos-amd64.tar.gz"] {
        assert!(
            cask.contains(suffix),
            "the cask does not reference the {suffix} asset"
        );
    }
    assert!(
        cask.contains("Contents/MacOS/opencrabs"),
        "the cask does not expose the CLI binary"
    );
}

#[test]
fn the_bundle_script_is_executable() {
    let path = repo().join("scripts/package-macos-app.sh");
    // The binding is `_meta` because only the unix arm below reads it; the
    // metadata call itself is the assertion, so it stays unconditional.
    let _meta = std::fs::metadata(&path).expect("scripts/package-macos-app.sh is missing");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert!(
            _meta.permissions().mode() & 0o111 != 0,
            "scripts/package-macos-app.sh is not executable, so the workflow step fails with permission denied"
        );
    }

    let _ = Path::new(&path);
}
