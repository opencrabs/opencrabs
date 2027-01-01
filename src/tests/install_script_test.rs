// Witness for #2142: the one-line installer is what an agent pipes into bash,
// so it must be safe to run with nobody watching. Two defects lived here.
//
// 1. It could block forever on a sudo password prompt. An agent has no
//    terminal, so the prompt never gets answered and the run hangs with no
//    timeout. It now fails fast and names the writable-dir fix instead.
// 2. On macOS it built the asset name from `uname -s`, which is `Darwin`, so
//    it asked for `opencrabs-v0.5.11-darwin-arm64.tar.gz`. Every release
//    publishes `macos-arm64`, so the download 404'd and the installer had
//    never worked on a Mac. Confirmed against the real v0.5.11 assets.
//
// The checks are structural because the script talks to GitHub, which no test
// should depend on. Anything provable without a network belongs here.

use std::fs;

const SCRIPT: &str = "src/scripts/install.sh";

fn script() -> String {
    fs::read_to_string(SCRIPT).expect("install.sh readable")
}

/// Code lines only, so the doc comment explaining the rule cannot trip it.
fn code_lines() -> Vec<String> {
    script()
        .lines()
        .filter(|l| {
            let t = l.trim_start();
            !t.starts_with('#') && !t.is_empty()
        })
        .map(|l| l.to_string())
        .collect()
}

// Unix only: this one shells out to `bash -n`, and `bash` is not guaranteed
// on a Windows host. Every other test in this file is a string assertion
// against install.sh, so they stay portable.
#[cfg(unix)]
#[test]
fn the_installer_parses_as_bash() {
    let out = std::process::Command::new("bash")
        .arg("-n")
        .arg(SCRIPT)
        .output()
        .expect("bash available");
    assert!(
        out.status.success(),
        "install.sh does not parse: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn the_installer_never_waits_for_input() {
    // `read` blocks on a pipe that never sends anything. A prompt is the same
    // hang wearing a friendlier face.
    for line in code_lines() {
        let t = line.trim();
        assert!(
            !t.starts_with("read "),
            "install.sh calls `read`, which blocks forever with no stdin: {line}"
        );
        assert!(
            !t.contains("read -p") && !t.contains("read -r"),
            "install.sh prompts for input, which hangs an unattended run: {line}"
        );
    }
}

#[test]
fn sudo_never_prompts_unless_a_terminal_is_present() {
    // A bare `sudo` reads /dev/tty. With no terminal that is a wait that never
    // ends. It is allowed only on the branch guarded by the INTERACTIVE check.
    let src = script();
    assert!(
        src.contains("INTERACTIVE=1"),
        "install.sh must decide whether a terminal exists before using sudo"
    );
    assert!(
        src.contains("sudo -n"),
        "the unattended path must use `sudo -n`, which fails instead of prompting"
    );

    for line in code_lines() {
        let t = line.trim();
        // Only a line that STARTS with sudo is a command. "passwordless sudo
        // is not available" is prose inside an error message.
        if !t.starts_with("sudo ") || t.starts_with("sudo -n") {
            continue;
        }
        // The only permitted bare sudo is inside the as_root() interactive arm,
        // which is unreachable when INTERACTIVE=0.
        assert!(
            t == "sudo \"$@\"",
            "install.sh runs a bare `sudo` outside the guarded interactive arm, \
             which hangs an unattended run: {line}"
        );
    }
    assert!(
        src.contains("if [ -t 2 ] && [ -r /dev/tty ]"),
        "the interactive decision must check for a real terminal, not just stdin \
         (stdin is the curl pipe in `curl | bash`)"
    );
}

#[test]
fn the_macos_asset_name_matches_what_the_releases_publish() {
    // The regression that made macOS installs impossible: `uname -s` says
    // Darwin, the release assets say macos.
    let src = script();
    assert!(
        src.contains(r#"darwin) OS="macos""#),
        "install.sh must map darwin to macos before building the asset name, or \
         the download 404s on every Mac"
    );
    // The asset name must be built from the mapped value. The releases publish
    // macos-*, so a literal darwin anywhere in a filename is the old bug.
    assert!(
        src.contains(r#"FILENAME="opencrabs-${TAG}-${OS}-${ARCH}.tar.gz""#),
        "the asset name must come from the mapped OS, not from uname"
    );
    assert!(
        !src.contains("darwin-${ARCH}") && !src.contains("darwin-amd64"),
        "install.sh builds a darwin asset name, which no release publishes"
    );
}

#[test]
fn macos_permission_guidance_precedes_launch_and_never_opens_settings_unattended() {
    let src = script();
    for required in [
        "xattr -dr com.apple.quarantine",
        "System Settings > Privacy & Security > Full Disk Access",
        "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles",
    ] {
        assert!(src.contains(required), "installer is missing {required}");
    }
    let guidance = src
        .find("xattr -dr com.apple.quarantine")
        .expect("quarantine guidance");
    let handoff = src
        .find("# Hand the terminal to the crab")
        .expect("launch handoff");
    assert!(
        guidance < handoff,
        "permission guidance must precede launch"
    );
    let open = src
        .split("open \"x-apple.systempreferences")
        .next()
        .expect("settings opening has a guard");
    assert!(open.contains("if [ \"$INTERACTIVE\" -eq 1 ] && [ \"$WITH_LAUN\" -eq 1 ]"));
}

#[test]
fn windows_guidance_names_unblocking_and_smartscreen() {
    let src = fs::read_to_string("src/scripts/install.ps1").expect("install.ps1 readable");
    assert!(src.contains("Unblock-File"));
    assert!(src.contains("More info > Run anyway"));
}

#[test]
fn the_installer_verifies_the_download_before_unpacking() {
    let src = script();
    let verify = src
        .find("SHA256SUMS")
        .expect("install.sh must fetch SHA256SUMS");
    let extract = src
        .find("tar xzf")
        .expect("install.sh must extract the archive");
    assert!(
        verify < extract,
        "the checksum must be checked before the archive is unpacked, otherwise \
         a corrupt download is already on disk when it fails"
    );
    assert!(
        src.contains("Checksum mismatch"),
        "a mismatch must be a hard failure with a named reason"
    );
}

#[test]
fn a_missing_desktop_payload_aborts_before_any_binary_is_installed() {
    let unix = script();
    let readme = unix.find("${TMPDIR}/README.txt").expect("README preflight");
    let desktop = unix
        .find("Nothing was installed. The first desktop release is v0.6.0; pass --version v0.6.0.")
        .expect("desktop preflight");
    let rtk = unix
        .find(r#"install -m 755 "${TMPDIR}/rtk""#)
        .expect("rtk install");
    assert!(readme < desktop && desktop < rtk);
    for payload in ["OpenCrabs Desktop.app", "opencrabs-gui"] {
        assert!(
            unix.contains(payload),
            "missing Unix payload check: {payload}"
        );
    }
    assert!(!unix.contains("only the terminal client is available"));
    assert!(unix.contains(r#"[ "$CLIENT" != "terminal" ]; then"#));

    let windows = fs::read_to_string("src/scripts/install.ps1").expect("install.ps1 readable");
    let readme = windows
        .find("'README.txt'")
        .expect("Windows README preflight");
    let desktop = windows
        .find("pass -Version v0.6.0")
        .expect("Windows desktop preflight");
    let rtk = windows
        .find(r#"Join-Path $Dir "$RtkName.exe""#)
        .expect("Windows rtk check");
    let copy = windows.find("Copy-Item").expect("Windows copy");
    assert!(readme < desktop && desktop < copy && copy < rtk);
    assert!(windows.contains("$Client -ne 'desktop' -and -not"));
    assert!(windows.contains("$Client -ne 'terminal' -and -not"));
}

#[test]
fn the_installer_installs_the_helper_binary_beside_the_agent() {
    // Every archive ships rtk next to opencrabs. Installing only the agent
    // leaves a feature flag promising a helper that is not on disk.
    let src = script();
    assert!(
        src.contains("install -m 755 \"${TMPDIR}/rtk\""),
        "install.sh must install rtk, which every release archive ships"
    );
}

#[test]
fn the_installer_handles_both_archive_layouts() {
    // Up to v0.5.11 the macOS archive carries a loose binary. #2115 changed it
    // to OpenCrabs.app, so the installer has to accept either rather than
    // assume the one that happens to be current.
    let src = script();
    assert!(
        src.contains("OpenCrabs.app"),
        "install.sh must handle the bundled macOS layout from #2115"
    );
    assert!(
        src.contains("\"${TMPDIR}/opencrabs\""),
        "install.sh must still handle the loose-binary layout of older releases"
    );
}

#[test]
fn the_installer_offers_a_dry_run_and_a_dependency_opt_out() {
    let src = script();
    for flag in ["--dry-run", "--no-deps", "--dir", "--version"] {
        assert!(
            src.contains(flag),
            "install.sh must accept {flag}: a caller that cannot inspect what \
             will happen before it happens is a caller that cannot verify"
        );
    }
    // --dry-run must exit before anything is written.
    let dry = src.find("Dry run: would install").expect("dry run branch");
    let download = src.find("Downloading ${TAG}").expect("download step");
    assert!(
        dry < download,
        "the dry run must exit before the download, not after it"
    );
}

// #2203: the installer used to finish by printing an `export PATH` line and
// calling that installed. The user closes the terminal and the command is
// gone, which is the path hunting a one-line installer exists to spare them.
// A target directory that is off PATH now gets an entry written once.

#[test]
fn the_installer_creates_a_path_entry_when_the_target_is_off_path() {
    let src = script();
    assert!(
        src.contains(r#"export PATH=\"${INSTALL_DIR}:\$PATH\""#),
        "install.sh must build the PATH line it writes, or an install into a \
         directory off PATH leaves no callable command"
    );
    // The entry is useless in a file the user's shell never reads, so each
    // shell has to map to the startup file it actually sources.
    for rc in [".zshrc", ".bashrc", ".bash_profile", ".profile"] {
        assert!(
            src.contains(rc),
            "install.sh must know about {rc}, otherwise it writes the PATH entry \
             into a file the user's shell never reads"
        );
    }
    assert!(
        src.contains(">>\"$RC\""),
        "install.sh must append the PATH line to the shell startup file"
    );
}

#[test]
fn the_installer_does_not_duplicate_the_path_entry() {
    let src = script();
    assert!(
        src.contains(r#"grep -Fq "$PATH_LINE" "$RC""#),
        "the PATH entry must be guarded by a check, or every reinstall appends \
         another copy of the same line"
    );
    assert!(
        src.contains("already puts ${INSTALL_DIR} on PATH"),
        "a second run must report the entry as already present instead of \
         writing it again"
    );
}

#[test]
fn the_installer_can_skip_the_path_entry() {
    let src = script();
    assert!(
        src.contains("--no-path"),
        "install.sh must accept --no-path for callers that manage PATH themselves"
    );
    assert!(
        src.contains("WITH_PATH_ENTRY=0"),
        "--no-path must actually switch the PATH write off"
    );
    assert!(
        src.contains("--no-path was given"),
        "the skipped case must say so, or a caller cannot tell why the command \
         is still missing"
    );
}

#[test]
fn the_installer_verifies_the_command_resolves_before_reporting_success() {
    let src = script();
    let verify = src
        .find("command -v opencrabs")
        .expect("install.sh must check that the command a user types resolves");
    let done = src
        .find("Run 'opencrabs' to get started!")
        .expect("install.sh must print the closing line");
    assert!(
        verify < done,
        "the resolution check must run before the success line, otherwise a \
         broken PATH still reports a finished install"
    );
    assert!(
        src.contains(r#"if [ "$CLIENT" != "desktop" ] && [ "$WITH_PATH_ENTRY" -eq 1 ]; then"#),
        "desktop-only installs have no CLI to resolve; the command gate must \
         apply only when the terminal client was requested (#3291/#3292)"
    );
}

// #2203: on a fresh Mac `/usr/local/bin` does not exist (it is listed in
// /etc/paths, so it is on the default PATH once created, but nothing creates
// it). `ln -sf` into a missing directory fails with "No such file or
// directory", so the documented macOS one-liner died on its last step after
// the user had already copied the app.

#[test]
fn the_readme_one_liners_create_the_link_directory_before_linking() {
    let readme = fs::read_to_string("README.md").expect("README.md readable");
    let mut checked = 0;

    for line in readme.lines() {
        // Only the download-and-install one-liners, which write into
        // /usr/local/bin as part of a single piped command.
        if !line.starts_with("curl -sL \"$(curl -s https://api.github.com") {
            continue;
        }
        checked += 1;

        let mkdir = line.find("mkdir -p /usr/local/bin");
        assert!(
            mkdir.is_some(),
            "a README one-liner writes into /usr/local/bin without creating it \
             first, which fails on a fresh Mac: {line}"
        );
        assert!(
            line.trim_end().ends_with("command -v opencrabs"),
            "a README one-liner must verify the command resolves, or a broken \
             install looks finished: {line}"
        );
    }

    assert_eq!(
        checked, 4,
        "expected the four platform one-liners in README.md, found {checked}: \
         the check above silently covers nothing if the block is renamed"
    );
}

// #2203 follow-up: the README shipped binaries for macOS and Linux with no
// Windows command at all, even though the release publishes a Windows zip.
// The Windows path is served by opencrabs.com, so the test pins the exact
// command a reader copies and the PATH outcome it promises, not the script.

#[test]
fn the_readme_documents_a_windows_one_liner_that_updates_path() {
    let readme = fs::read_to_string("README.md").expect("README.md readable");

    assert!(
        readme.contains("iwr -useb https://opencrabs.com/install.ps1 | iex"),
        "README.md has no Windows install command, so a Windows reader has \
         nothing to copy even though the release ships a Windows archive"
    );
    assert!(
        readme.contains("Get-Command opencrabs"),
        "the Windows section must tell the reader how to confirm the command \
         resolves, or a PATH-less install looks finished"
    );
    assert!(
        readme.contains("%LOCALAPPDATA%\\OpenCrabs\\bin"),
        "the Windows section must name the install directory, which is what \
         the reader has to add to PATH if they pass -NoPathUpdate"
    );
    assert!(
        readme.contains("-NoPathUpdate"),
        "the Windows section must document the escape hatch for readers who \
         manage PATH themselves"
    );
}

#[test]
fn the_readme_documents_the_no_path_flag() {
    let readme = fs::read_to_string("README.md").expect("README.md readable");

    assert!(
        readme.contains(
            "| `--no-path` | Install without touching your shell startup file, \
             for example when you manage PATH yourself |"
        ),
        "install.sh accepts --no-path but the README flag table does not list \
         it, so the only way to find it is to read the script"
    );
}

#[test]
fn the_readme_linux_one_liners_install_rtk() {
    let readme = fs::read_to_string("README.md").expect("README.md readable");
    let mut checked = 0;

    for line in readme.lines() {
        if !line.starts_with("curl -sL \"$(curl -s https://api.github.com") {
            continue;
        }
        if !line.contains("linux-") {
            continue;
        }
        checked += 1;

        assert!(
            line.contains("mv opencrabs opencrabs-gui rtk /usr/local/bin/"),
            "a Linux one-liner must move every binary the archive ships \
             (opencrabs, opencrabs-gui and rtk) into /usr/local/bin, or the \
             one it leaves out stays in the working directory and the \
             feature has to download itself again at runtime: {line}"
        );
    }

    assert_eq!(
        checked, 2,
        "expected two Linux one-liners in README.md, found {checked}: the \
         check above silently covers nothing if the block is renamed"
    );
}

// Witness for the client choice and the launch hand-off. Every archive from
// v0.6.0 carries both clients, so the installer has to be told which one the
// reader picked, and a one-liner should end in the agent rather than in an
// instruction to type a second command. Both flags are useless if the README
// does not list them, since that table is the only place a reader looks.

#[test]
fn the_installer_takes_a_client_choice() {
    let src = script();
    assert!(
        src.contains("--client <which>"),
        "install.sh must accept --client, or the download page cannot pass the \
         choice it just asked for"
    );
    assert!(
        src.contains("CLIENT=\"${OPENCRABS_CLIENT:-both}\""),
        "the default must stay `both`, which is what the script did before the \
         desktop client existed, so a bare pipe installs the same as before"
    );
    assert!(
        src.contains(r#"error "--client takes desktop, terminal or both"#),
        "an unknown client must fail with a message naming the three values, \
         not install something the reader did not ask for"
    );
}

#[test]
fn the_installer_can_skip_the_launch() {
    let src = script();
    assert!(
        src.contains("--no-launch"),
        "install.sh must accept --no-launch for scripted installs"
    );
    assert!(
        src.contains("WITH_LAUN=0"),
        "--no-launch must actually switch the launch off, and the variable it \
         sets must be the one the hand-off reads"
    );
    assert!(
        src.contains(r#""$WITH_LAUN" -eq 0"#),
        "the hand-off must read the same variable --no-launch writes, or the \
         flag is accepted and silently ignored"
    );
}

#[test]
fn linux_desktop_cache_refreshes_are_guarded_and_best_effort() {
    let src = script();
    for (command, warning) in [
        (
            "gtk-update-icon-cache",
            "Could not refresh the hicolor icon cache",
        ),
        (
            "update-desktop-database",
            "Could not refresh the desktop database",
        ),
    ] {
        let guard = format!("if command -v {command} >/dev/null 2>&1; then");
        let start = src.find(&guard).expect("cache command must be optional");
        let end = src
            .get(start..)
            .and_then(|tail| tail.find("\n  fi\n"))
            .map(|end| start + end)
            .expect("cache command guard closes");
        let block = src.get(start..end).expect("cache command block");

        assert!(block.contains("||"), "{command} must be best-effort");
        assert!(block.contains(warning), "{command} failure must warn");
    }
    let linux_start = src
        .find("if [ \"$OS\" = \"linux\" ]; then")
        .expect("Linux install block");
    let linux_end = src
        .get(linux_start..)
        .and_then(|tail| tail.find("\nfi\n\n# Poppler"))
        .map(|end| linux_start + end)
        .expect("Linux install block closes");
    let icon_check = src.find("gtk-update-icon-cache").expect("icon refresh");
    let desktop_check = src
        .find("update-desktop-database")
        .expect("database refresh");
    assert!(linux_start < icon_check && desktop_check < linux_end);
}

#[test]
fn the_installer_does_not_launch_a_client_it_did_not_install() {
    let src = script();
    let (head, _) = src
        .split_once("Starting OpenCrabs...")
        .expect("install.sh must hand over to the agent when it can");
    assert!(
        head.contains(r#"[ "$CLIENT" = "desktop" ]"#),
        "--client desktop installs no CLI, so the hand-off must skip the \
         launch instead of pointing at a binary that is not there"
    );
}

#[test]
fn the_readme_documents_the_client_and_launch_flags() {
    let readme = fs::read_to_string("README.md").expect("README.md readable");
    assert!(
        readme.contains("| `--client <which>` |"),
        "install.sh accepts --client but the README flag table does not list \
         it, so the only way to find it is to read the script"
    );
    assert!(
        readme.contains("| `--no-launch` |"),
        "install.sh accepts --no-launch but the README flag table does not \
         list it, so the only way to find it is to read the script"
    );
}

// #3421: the shipped Linux binary links libasound.so.2 (and libgomp, libstdc++,
// OpenSSL 3) at load time, so a minimal VPS exits 127 before the agent can run.
// The installer used to install only poppler and then tell the user to "run it
// again". It must install the runtime set CI already checks with, before launch.
#[test]
fn the_installer_installs_the_linux_runtime_libraries_the_binary_needs() {
    let src = script();
    let start = src
        .find("install_runtime_libs() {")
        .expect("installer must define a runtime-library step (#3421)");
    let body = src
        .get(start..)
        .and_then(|tail| tail.find("\n}\n"))
        .and_then(|end| src.get(start..start + end))
        .expect("runtime-library step closes");
    // The exact set check-linux-asset-starts.sh installs on ubuntu:24.04.
    for pkg in ["libgomp1", "libstdc++6", "libssl3t64", "libasound2t64"] {
        assert!(
            body.contains(pkg),
            "the runtime step must install {pkg}: it is in the shipped binary's \
             NEEDED list, so without it every command exits 127 (#3421)"
        );
    }
    // The apt branch resolves the t64 names against the distro first, so the
    // failure hint prints the resolved packages, not a hardcoded t64 line that
    // would be wrong on Debian 12 / Ubuntu 22.04.
    assert!(
        body.contains("apt_resolve_pkg libssl3t64")
            && body.contains("apt_resolve_pkg libasound2t64"),
        "the apt branch must resolve the t64 package names against the distro \
         so a pre-t64 release gets libssl3 / libasound2 instead of aborting"
    );
    assert!(
        body.contains("sudo apt-get install libgomp1 libstdc++6 ${ssl_pkg} ${asound_pkg}"),
        "a failed install must print the distro-resolved apt command, not leave \
         the user with a binary that will not start (#3421)"
    );
    // It must run in the default deps path, before the binary is launched.
    let call = src
        .find("  install_runtime_libs\n  install_poppler")
        .expect("the deps path must call the runtime step");
    let launch = src.find("Starting OpenCrabs...").expect("launch step");
    assert!(
        call < launch,
        "the runtime libraries must be installed before the binary is launched, \
         or the first launch still exits 127 (#3421)"
    );
}

// #3421: a first-launch exit 127 is the loader refusing a missing NEEDED
// library. The generic "run it again" is useless; the installer must capture
// the loader message and name the package that provides the missing .so.
#[test]
fn a_loader_failure_names_the_missing_library_and_its_package() {
    let src = script();
    assert!(
        src.contains(r#"[ "$launch_status" -eq 127 ]"#),
        "the hand-off must special-case exit 127, the loader's missing-library \
         status (#3421)"
    );
    assert!(
        src.contains("error while loading shared libraries"),
        "the installer must parse the loader's missing-library message (#3421)"
    );
    assert!(
        src.contains("libasound.so.*) pkg_apt=\"$(apt_resolve_pkg libasound2t64)\""),
        "a missing libasound.so.2 must name the distro-resolved ALSA package \
         (libasound2t64 on Ubuntu 24.04, libasound2 on pre-t64) (#3421)"
    );
    assert!(
        src.contains("libssl.so.* | libcrypto.so.*) pkg_apt=\"$(apt_resolve_pkg libssl3t64)\""),
        "a missing libssl.so.3 must name the distro-resolved OpenSSL package \
         (libssl3t64 on Ubuntu 24.04, libssl3 on pre-t64)"
    );
}

// #3421: the README runtime section claimed libasound.so.2 was absent from the
// binary's NEEDED list. objdump -p on the published v0.6.2 asset proves it is
// present. The docs must agree with the artifact and with the installer.
#[test]
fn the_readme_runtime_section_matches_the_shipped_binarys_needed_list() {
    let readme = fs::read_to_string("README.md").expect("README.md readable");
    assert!(
        readme.contains("sudo apt-get install libgomp1 libstdc++6 libssl3t64 libasound2t64"),
        "the README runtime apt line must install the full NEEDED set, including \
         libasound2t64 (#3421)"
    );
    assert!(
        !readme.contains("ALSA is not: `libasound.so.2` does not appear"),
        "the README must not claim libasound.so.2 is absent: it is in the \
         shipped binary's NEEDED list (#3421)"
    );
}

// Pre-t64 distros (Debian 12 / Ubuntu 22.04) ship libssl3 / libasound2, not the
// t64 names. Naming libssl3t64 / libasound2t64 there makes apt-get abort on the
// unknown package and install nothing, so the binary still exits 127. The
// resolver must probe apt-cache and fall back to the unsuffixed name. This
// shells out to bash with a fake apt-cache to prove the resolution both ways:
// no network, no real apt, same spirit as the bash -n parse test above.
#[cfg(unix)]
#[test]
fn the_apt_runtime_packages_fall_back_to_pre_t64_names() {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;

    let src = script();
    let (_, tail) = src
        .split_once("apt_resolve_pkg() {")
        .expect("the installer must define a t64 package resolver");
    let (body, _) = tail.split_once("\n}\n").expect("resolver closes");
    let func = format!("apt_resolve_pkg() {{{body}\n}}\n");

    let dir = std::env::temp_dir().join(format!("oc-pret64-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("temp dir");
    let fake = dir.join("apt-cache");
    {
        let mut f = fs::File::create(&fake).expect("fake apt-cache");
        // apt-cache show <pkg>: $2 is the package. Exit 0 only for names listed
        // in APT_KNOWN, so the test controls which packages the distro "has".
        writeln!(
            f,
            "#!/bin/sh\nfor known in $APT_KNOWN; do\n  if [ \"$2\" = \"$known\" ]; then exit 0; fi\ndone\nexit 1"
        )
        .expect("write fake apt-cache");
        f.set_permissions(fs::Permissions::from_mode(0o755))
            .expect("chmod fake apt-cache");
    }

    let path = format!(
        "{}:{}",
        dir.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let resolve = |known: &str, pkg: &str| -> String {
        let out = std::process::Command::new("bash")
            .arg("-c")
            .arg(format!("{func}\napt_resolve_pkg {pkg}"))
            .env("PATH", &path)
            .env("APT_KNOWN", known)
            .output()
            .expect("bash available");
        assert!(
            out.status.success(),
            "resolver run failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };

    // Pre-t64: only the unsuffixed names exist -> fall back.
    assert_eq!(
        resolve("libssl3 libasound2", "libssl3t64"),
        "libssl3",
        "Debian 12 / Ubuntu 22.04 must resolve libssl3t64 to libssl3"
    );
    assert_eq!(
        resolve("libssl3 libasound2", "libasound2t64"),
        "libasound2",
        "pre-t64 must resolve libasound2t64 to libasound2"
    );
    // t64: the t64 names exist (Ubuntu 24.04 / Debian 13) -> keep them.
    assert_eq!(
        resolve("libssl3t64 libasound2t64", "libssl3t64"),
        "libssl3t64",
        "t64 distros must keep libssl3t64"
    );
    assert_eq!(
        resolve("libssl3t64 libasound2t64", "libasound2t64"),
        "libasound2t64",
        "t64 distros must keep libasound2t64"
    );
    // No t64 rename: pass through unchanged.
    assert_eq!(
        resolve("", "libgomp1"),
        "libgomp1",
        "libgomp1 has no t64 rename and must pass through"
    );

    let _ = fs::remove_dir_all(&dir);
}
