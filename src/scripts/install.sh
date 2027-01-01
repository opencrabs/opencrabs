#!/usr/bin/env bash
set -euo pipefail

# OpenCrabs one-line installer
#
#   curl -fsSL https://raw.githubusercontent.com/opencrabs/opencrabs/main/src/scripts/install.sh | bash
#
# Built to be safe to run unattended. It never prompts, never waits on a
# password, verifies the download against the release's SHA256SUMS, and exits
# non-zero with a message naming the fix when something is missing.
#
# Options:
#   --dir <path>      Install the CLI into <path> (default: $INSTALL_DIR, else /usr/local/bin)
#   --version <tag>   Install a specific release (default: the latest)
#   --client <which>  desktop, terminal or both (default: both)
#   --dry-run         Resolve and print the plan, install nothing
#   --no-deps         Leave the system package manager alone
#   --no-path         Do not add the install dir to your shell startup file
#   --no-launch       Do not start OpenCrabs after installing
#   -h, --help        Show this help
#
# Two archive layouts exist and both are handled: releases up to v0.5.11 ship a
# loose `opencrabs` plus `rtk`, and later releases ship `OpenCrabs.app` on
# macOS so the icon has a bundle to live in.
#
# From v0.6.0 every archive carries both clients, the terminal one and the
# desktop window. --client picks which of the two lands on PATH and in the
# launcher; the download is the same file either way.
#
# Exit codes: 0 installed or dry run, 1 any failure.

RED='\033[0;31m'
GREEN='\033[0;32m'
YELLOW='\033[1;33m'
NC='\033[0m'

info() { echo -e "${GREEN}🦀${NC} $*"; }
warn() { echo -e "${YELLOW}⚠️${NC}  $*" >&2; }
error() {
  echo -e "${RED}❌${NC} $*" >&2
  exit 1
}

usage() {
  cat <<'EOF'
OpenCrabs one-line installer

  curl -fsSL https://raw.githubusercontent.com/opencrabs/opencrabs/main/src/scripts/install.sh | bash

Safe to run unattended: it never prompts, never waits on a password, and
verifies the download against the release's SHA256SUMS before unpacking.

Options:
  --dir <path>      Install the CLI into <path> (default: $INSTALL_DIR, else /usr/local/bin)
  --version <tag>   Install a specific release (default: the latest)
  --client <which>  desktop, terminal or both (default: both)
  --dry-run         Resolve and print the plan, install nothing
  --no-deps         Leave the system package manager alone
  --no-path         Do not add the install dir to your shell startup file
  --no-launch       Do not start OpenCrabs after installing
  -h, --help        Show this help

Two archive layouts exist and both are handled: releases up to v0.5.11 ship a
loose opencrabs plus rtk, and later releases ship OpenCrabs.app on macOS so
the icon has a bundle to live in.

Exit codes: 0 installed or dry run, 1 any failure.
EOF
}

# Retries: a transient 502 should not fail an unattended install.
fetch() { curl -fsSL --retry 3 --retry-delay 2 "$@"; }

INSTALL_DIR="${INSTALL_DIR:-/usr/local/bin}"
APP_DIR="${OPENCRABS_APP_DIR:-$HOME/Applications}"
REQUESTED_VERSION="${OPENCRABS_VERSION:-}"
# Every archive from v0.6.0 carries both clients, so the choice is which one to
# put on PATH and in the launcher, not which file to download. `both` keeps the
# pre-0.6.0 behaviour for anyone piping this script without flags.
CLIENT="${OPENCRABS_CLIENT:-both}"
DRY_RUN=0
WITH_DEPS=1
WITH_PATH_ENTRY=1
# A one-liner that installs and then asks for a second command is not a
# one-liner, so the install hands over to the agent itself. --no-launch keeps
# the old behaviour for anyone driving this from a script.
WITH_LAUN=1

while [ $# -gt 0 ]; do
  case "$1" in
    --dir)
      [ -n "${2:-}" ] || error "--dir needs a path"
      INSTALL_DIR="$2"
      shift 2
      ;;
    --dir=*)
      INSTALL_DIR="${1#*=}"
      shift
      ;;
    --version)
      [ -n "${2:-}" ] || error "--version needs a tag, for example v0.5.11"
      REQUESTED_VERSION="$2"
      shift 2
      ;;
    --version=*)
      REQUESTED_VERSION="${1#*=}"
      shift
      ;;
    --client)
      [ -n "${2:-}" ] || error "--client needs desktop, terminal or both"
      CLIENT="$2"
      shift 2
      ;;
    --client=*)
      CLIENT="${1#*=}"
      shift
      ;;
    --dry-run)
      DRY_RUN=1
      shift
      ;;
    --no-deps)
      WITH_DEPS=0
      shift
      ;;
    --no-path)
      WITH_PATH_ENTRY=0
      shift
      ;;
    --no-launch)
      WITH_LAUN=0
      shift
      ;;
    -h | --help)
      usage
      exit 0
      ;;
    *)
      error "Unknown option: $1
   Run with --help to see what this installer accepts."
      ;;
  esac
done

case "$CLIENT" in
  desktop | terminal | both) ;;
  *)
    error "--client takes desktop, terminal or both, not '${CLIENT}'.
   desktop installs the window, terminal installs the CLI, both installs both."
    ;;
esac

OS=$(uname -s | tr '[:upper:]' '[:lower:]')
ARCH=$(uname -m)

case "$ARCH" in
  x86_64 | amd64) ARCH="amd64" ;;
  aarch64 | arm64) ARCH="arm64" ;;
  *) error "Unsupported architecture: $ARCH (amd64 and arm64 only)" ;;
esac

case "$OS" in
  linux) ;;
  darwin) OS="macos" ;;
  *) error "Unsupported OS: $OS (linux and macos only)" ;;
esac

# Resolve the tag. A pinned version is taken as given; otherwise ask the API,
# which can rate limit, so the failure message names the way around it.
if [ -n "$REQUESTED_VERSION" ]; then
  case "$REQUESTED_VERSION" in
    v*) TAG="$REQUESTED_VERSION" ;;
    *) TAG="v$REQUESTED_VERSION" ;;
  esac
else
  info "Resolving the latest release..."
  TAG=$(fetch https://api.github.com/repos/opencrabs/opencrabs/releases/latest |
    sed -n 's/.*"tag_name": *"\([^"]*\)".*/\1/p' | head -n 1) || TAG=""
  [ -n "$TAG" ] || error "Could not resolve the latest release tag.
   GitHub may be rate limiting this IP. Pass --version <tag> to pin one."
fi

FILENAME="opencrabs-${TAG}-${OS}-${ARCH}.tar.gz"
DOWNLOAD_URL="https://github.com/opencrabs/opencrabs/releases/download/${TAG}/${FILENAME}"

# Work out how the CLI path gets written. A missing directory is judged by its
# parent: --dir "$HOME/.local/bin" needs no root.
if [ -d "$INSTALL_DIR" ]; then
  PROBE="$INSTALL_DIR"
else
  PROBE=$(dirname "$INSTALL_DIR")
fi

# Whether we may prompt for a password. A human at a terminal gets the usual
# sudo prompt (it reads /dev/tty, so it still works when stdin is the curl
# pipe). An agent or CI job has no terminal, and waiting on a password there
# is a hang with no timeout, so it fails fast with the fix instead.
INTERACTIVE=0
if [ -t 2 ] && [ -r /dev/tty ]; then
  INTERACTIVE=1
fi

NEEDS_SUDO=0
if [ ! -w "$PROBE" ]; then
  NEEDS_SUDO=1
  if [ "$INTERACTIVE" -eq 1 ]; then
    info "Installing to ${INSTALL_DIR} needs sudo."
  elif ! sudo -n true 2>/dev/null; then
    error "Cannot write to ${INSTALL_DIR}, and passwordless sudo is not available.
   Pick a writable target instead:
     --dir \"\$HOME/.local/bin\"
   Nothing is prompting for a password here on purpose: an unattended run
   would hang forever waiting for one."
  fi
fi

as_root() {
  if [ "$NEEDS_SUDO" -eq 1 ]; then
    if [ "$INTERACTIVE" -eq 1 ]; then
      sudo "$@"
    else
      sudo -n "$@"
    fi
  else
    "$@"
  fi
}

if [ "$DRY_RUN" -eq 1 ]; then
  info "Dry run: would install ${TAG} for ${OS}-${ARCH}, client: ${CLIENT}"
  [ "$CLIENT" != "desktop" ] &&
    info "Dry run: CLI goes to ${INSTALL_DIR}$([ "$NEEDS_SUDO" -eq 1 ] && echo " (via sudo -n)")"
  [ "$OS" = "macos" ] && [ "$CLIENT" != "desktop" ] &&
    info "Dry run: would land OpenCrabs.app in ${APP_DIR} and link the CLI"
  [ "$OS" = "macos" ] && [ "$CLIENT" != "terminal" ] &&
    info "Dry run: would land OpenCrabs Desktop.app in ${APP_DIR}"
  [ "$OS" = "linux" ] && [ "$CLIENT" != "terminal" ] &&
    info "Dry run: would install opencrabs-gui and its launcher entry"
  [ "$WITH_DEPS" -eq 1 ] && [ "$OS" = "linux" ] &&
    info "Dry run: would also install the Linux runtime libraries (libgomp, libstdc++, OpenSSL 3, ALSA)"
  [ "$WITH_DEPS" -eq 1 ] && info "Dry run: would also make sure poppler (pdftoppm) is present"
  [ "$WITH_PATH_ENTRY" -eq 1 ] &&
    info "Dry run: would add ${INSTALL_DIR} to your shell startup file if it is not already on PATH"
  [ "$WITH_LAUN" -eq 1 ] &&
    info "Dry run: would start OpenCrabs when the install finishes"
  if [ "$OS" = "macos" ]; then
    info "macOS: remove quarantine from the installed app with: xattr -dr com.apple.quarantine \"${APP_DIR}/OpenCrabs Desktop.app\""
    info "macOS: enable System Settings > Privacy & Security > Full Disk Access for the app or terminal you use."
  fi
  exit 0
fi

TMPDIR=$(mktemp -d)
trap 'rm -rf "$TMPDIR"' EXIT

info "Downloading ${TAG} for ${OS}-${ARCH}..."
fetch "$DOWNLOAD_URL" -o "${TMPDIR}/${FILENAME}" ||
  error "Failed to download ${FILENAME}
   URL: ${DOWNLOAD_URL}
   Check https://github.com/opencrabs/opencrabs/releases for available releases."

# Verify before anything is unpacked. Every release publishes SHA256SUMS, so a
# missing or mismatched checksum is a hard failure, not a warning.
info "Verifying checksum..."
fetch "https://github.com/opencrabs/opencrabs/releases/download/${TAG}/SHA256SUMS" \
  -o "${TMPDIR}/SHA256SUMS" ||
  error "Could not download SHA256SUMS for ${TAG}, so the download cannot be verified."

EXPECTED=$(awk -v f="$FILENAME" '$2 == f { print $1 }' "${TMPDIR}/SHA256SUMS")
[ -n "$EXPECTED" ] ||
  error "SHA256SUMS for ${TAG} does not list ${FILENAME}, so the download cannot be verified."

if command -v sha256sum >/dev/null 2>&1; then
  ACTUAL=$(sha256sum "${TMPDIR}/${FILENAME}" | awk '{print $1}')
else
  ACTUAL=$(shasum -a 256 "${TMPDIR}/${FILENAME}" | awk '{print $1}')
fi

[ "$ACTUAL" = "$EXPECTED" ] ||
  error "Checksum mismatch for ${FILENAME}
   expected: ${EXPECTED}
   actual:   ${ACTUAL}
   The download was corrupted or tampered with. Nothing was installed."

info "Extracting..."
tar xzf "${TMPDIR}/${FILENAME}" -C "$TMPDIR"

[ -f "${TMPDIR}/README.txt" ] ||
  error "${FILENAME} has no README.txt with its install and permission steps.
   Refusing a partial archive. For the first desktop release, pass --version v0.6.0."
if [ "$CLIENT" != "desktop" ] && [ ! -d "${TMPDIR}/OpenCrabs.app" ] && [ ! -f "${TMPDIR}/opencrabs" ]; then
  error "${FILENAME} has no terminal client.
   Nothing was installed. Choose an archive with opencrabs or OpenCrabs.app."
fi
if [ "$CLIENT" != "terminal" ]; then
  if [ "$OS" = "macos" ] && [ ! -d "${TMPDIR}/OpenCrabs Desktop.app" ]; then
    error "${FILENAME} has no OpenCrabs Desktop.app.
   Nothing was installed. The first desktop release is v0.6.0; pass --version v0.6.0."
  elif [ "$OS" = "linux" ] && [ ! -f "${TMPDIR}/opencrabs-gui" ]; then
    error "${FILENAME} has no opencrabs-gui desktop client.
   Nothing was installed. The first desktop release is v0.6.0; pass --version v0.6.0."
  fi
fi

as_root mkdir -p "$INSTALL_DIR"

if [ -d "${TMPDIR}/OpenCrabs.app" ]; then
  # Bundled layout: macOS reads an app icon only from a bundle, so the archive
  # carries one and the CLI on PATH is a symlink into it.
  if [ "$CLIENT" != "desktop" ]; then
    [ -x "${TMPDIR}/OpenCrabs.app/Contents/MacOS/opencrabs" ] ||
      error "OpenCrabs.app is in the archive but has no opencrabs executable inside."
    as_root mkdir -p "$APP_DIR"
    as_root rm -rf "${APP_DIR}/OpenCrabs.app"
    as_root cp -R "${TMPDIR}/OpenCrabs.app" "${APP_DIR}/OpenCrabs.app"
    as_root ln -sf "${APP_DIR}/OpenCrabs.app/Contents/MacOS/opencrabs" "${INSTALL_DIR}/opencrabs"
    info "Installed OpenCrabs.app in ${APP_DIR}, CLI linked into ${INSTALL_DIR}"
  fi

  # The preflight proves this bundle exists before any binary is installed.
  # cp -R follows the archive's hard link and writes a real file, so the
  # installed copy does not depend on the other bundle staying put.
  if [ "$CLIENT" != "terminal" ]; then
    as_root mkdir -p "$APP_DIR"
    as_root rm -rf "${APP_DIR}/OpenCrabs Desktop.app"
    as_root cp -R "${TMPDIR}/OpenCrabs Desktop.app" "${APP_DIR}/OpenCrabs Desktop.app"
    info "Installed OpenCrabs Desktop.app in ${APP_DIR}"
  fi
else
  # Loose-binary layout, which is Linux and macOS before v0.5.12. Both clients
  # are separate executables here, so the choice is a real one.
  if [ "$CLIENT" != "desktop" ]; then
    [ -f "${TMPDIR}/opencrabs" ] ||
      error "The archive contained neither OpenCrabs.app nor an opencrabs binary, so the release layout changed."
    as_root install -m 755 "${TMPDIR}/opencrabs" "${INSTALL_DIR}/opencrabs"
    info "OpenCrabs ${TAG} installed to ${INSTALL_DIR}/opencrabs"
  fi
  if [ "$CLIENT" != "terminal" ]; then
    as_root install -m 755 "${TMPDIR}/opencrabs-gui" "${INSTALL_DIR}/opencrabs-gui"
    info "OpenCrabs Desktop ${TAG} installed to ${INSTALL_DIR}/opencrabs-gui"
  fi
fi

# The archive ships rtk beside the agent. Installing only one leaves a feature
# promising a helper that is not there.
if [ -f "${TMPDIR}/rtk" ]; then
  as_root install -m 755 "${TMPDIR}/rtk" "${INSTALL_DIR}/rtk"
  info "rtk installed to ${INSTALL_DIR}/rtk"
fi

# A Linux desktop needs the menu entry and icon or a file manager shows the
# generic exec glyph. Best effort: a headless host has no use for them. Each
# client has its own entry, and only the chosen one is placed.
if [ "$OS" = "linux" ]; then
  APPS_DIR="$HOME/.local/share/applications"
  ICONS_DIR="$HOME/.local/share/icons/hicolor/256x256/apps"
  if [ "$CLIENT" != "desktop" ] && [ -f "${TMPDIR}/opencrabs.desktop" ]; then
    mkdir -p "$APPS_DIR"
    install -m 644 "${TMPDIR}/opencrabs.desktop" "${APPS_DIR}/opencrabs.desktop"
    info "Terminal launcher entry installed"
  fi
  if [ "$CLIENT" != "terminal" ] && [ -f "${TMPDIR}/opencrabs-gui.desktop" ]; then
    mkdir -p "$APPS_DIR"
    install -m 644 "${TMPDIR}/opencrabs-gui.desktop" "${APPS_DIR}/opencrabs-gui.desktop"
    info "Desktop launcher entry installed"
  fi
  if [ -f "${TMPDIR}/opencrabs.png" ]; then
    mkdir -p "$ICONS_DIR"
    install -m 644 "${TMPDIR}/opencrabs.png" "${ICONS_DIR}/opencrabs.png"
  fi

  if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -f -t "$HOME/.local/share/icons/hicolor" >/dev/null 2>&1 ||
      warn "Could not refresh the hicolor icon cache; the desktop environment may update it later"
  fi
  if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$APPS_DIR" >/dev/null 2>&1 ||
      warn "Could not refresh the desktop database; the desktop environment may update it later"
  fi
fi

# Poppler (pdftoppm) renders PDF pages to images so the agent can see scanned
# PDFs. Best effort and opt-out: it mutates the system, which is not something
# an unattended caller should be surprised by.
install_poppler() {
  if command -v pdftoppm >/dev/null 2>&1; then
    info "poppler (pdftoppm) already installed, PDF rendering ready"
    return
  fi
  info "Installing poppler (pdftoppm) for PDF page rendering..."
  if command -v brew >/dev/null 2>&1; then
    brew install poppler || warn "brew install poppler failed, install it by hand for PDF rendering"
  elif command -v apt-get >/dev/null 2>&1; then
    if ! {
      as_root env DEBIAN_FRONTEND=noninteractive apt-get update -qq &&
        as_root env DEBIAN_FRONTEND=noninteractive apt-get install -y poppler-utils
    }; then
      warn "apt-get install poppler-utils failed, install it by hand for PDF rendering"
    fi
  elif command -v dnf >/dev/null 2>&1; then
    as_root dnf install -y poppler-utils || warn "dnf install poppler-utils failed"
  elif command -v pacman >/dev/null 2>&1; then
    as_root pacman -S --noconfirm poppler || warn "pacman -S poppler failed"
  elif command -v apk >/dev/null 2>&1; then
    as_root apk add poppler-utils || warn "apk add poppler-utils failed"
  else
    warn "No package manager detected. Install poppler by hand for PDF rendering:"
    warn "  macOS: brew install poppler   Debian/Ubuntu: apt install poppler-utils"
  fi
}

# Resolve a t64 runtime package name to the one this distro actually ships.
# libssl3t64 / libasound2t64 only exist on Ubuntu 24.04+ / Debian 13+ (the
# 64-bit time_t transition); Debian 12 / Ubuntu 22.04 ship the unsuffixed
# libssl3 / libasound2. Naming a t64 package on those releases makes apt-get
# abort on the unknown package and install nothing, so the binary still exits
# 127. Probe with apt-cache show and fall back to the unsuffixed name. Names
# with no t64 rename pass through unchanged.
apt_resolve_pkg() {
  case "$1" in
    libssl3t64) fallback="libssl3" ;;
    libasound2t64) fallback="libasound2" ;;
    *) printf '%s\n' "$1"; return 0 ;;
  esac
  if command -v apt-cache >/dev/null 2>&1 && apt-cache show "$1" >/dev/null 2>&1; then
    printf '%s\n' "$1"
  else
    printf '%s\n' "$fallback"
  fi
}

# The shipped Linux binary links these at load time (objdump -p NEEDED on the
# release asset): libgomp.so.1, libstdc++.so.6, libssl.so.3/libcrypto.so.3 and
# libasound.so.2. A minimal/VPS image has none of them, so the loader refuses to
# start the binary and every command exits 127. Install the same set CI checks
# with (scripts/check-linux-asset-starts.sh). Best effort and opt-out like
# poppler: on failure print the exact command instead of leaving the user with a
# binary that will not run. macOS and Windows need nothing here.
install_runtime_libs() {
  [ "$OS" = "linux" ] || return 0
  info "Installing Linux runtime libraries the binary links at load time..."
  if command -v apt-get >/dev/null 2>&1; then
    # Update first so the package lists are populated, then resolve the t64
    # names against this distro before installing, so a pre-t64 release gets
    # libssl3 / libasound2 instead of aborting on an unknown t64 package.
    if as_root env DEBIAN_FRONTEND=noninteractive apt-get update -qq; then
      ssl_pkg="$(apt_resolve_pkg libssl3t64)"
      asound_pkg="$(apt_resolve_pkg libasound2t64)"
      if ! as_root env DEBIAN_FRONTEND=noninteractive apt-get install -y libgomp1 libstdc++6 "$ssl_pkg" "$asound_pkg"; then
        warn "Could not install the runtime libraries. Run this yourself, then start opencrabs:"
        warn "  sudo apt-get install libgomp1 libstdc++6 ${ssl_pkg} ${asound_pkg}"
      fi
    else
      warn "Could not update the package lists. Run this yourself, then start opencrabs:"
      warn "  sudo apt-get update && sudo apt-get install libgomp1 libstdc++6 libssl3t64 libasound2t64"
    fi
  elif command -v dnf >/dev/null 2>&1; then
    as_root dnf install -y libgomp openssl-libs alsa-lib libstdc++ ||
      warn "Could not install the runtime libraries. Run: sudo dnf install libgomp openssl-libs alsa-lib libstdc++"
  elif command -v pacman >/dev/null 2>&1; then
    as_root pacman -S --noconfirm --needed gcc-libs openssl alsa-lib ||
      warn "Could not install the runtime libraries. Run: sudo pacman -S gcc-libs openssl alsa-lib"
  else
    warn "No supported package manager detected (apt/dnf/pacman). The binary needs libgomp, libstdc++, OpenSSL 3 and ALSA (libasound.so.2):"
    warn "  Debian/Ubuntu: sudo apt-get install libgomp1 libstdc++6 libssl3t64 libasound2t64"
    warn "  Fedora/RHEL:   sudo dnf install libgomp openssl-libs alsa-lib libstdc++"
    warn "  Arch:          sudo pacman -S gcc-libs openssl alsa-lib"
  fi
}

if [ "$WITH_DEPS" -eq 1 ]; then
  install_runtime_libs
  install_poppler
else
  info "Skipped runtime libraries and poppler (--no-deps). On Linux the binary needs libgomp, libstdc++, OpenSSL 3 and ALSA installed by hand, and PDF rendering needs poppler"
fi

case ":${PATH}:" in
  *":${INSTALL_DIR}:"*) ;;
  *)
    # An install that leaves no callable command is not finished. The whole
    # point of a one-line installer is that the user never has to hunt for the
    # path, so write the entry into the shell's startup file, once, guarded by
    # a check so a second run cannot append it twice.
    if [ "$WITH_PATH_ENTRY" -eq 0 ]; then
      warn "${INSTALL_DIR} is not on PATH and --no-path was given. Add it yourself, or call the binary by full path."
    else
      case "$(basename "${SHELL:-sh}")" in
        zsh) RC="$HOME/.zshrc" ;;
        bash)
          if [ -f "$HOME/.bashrc" ]; then RC="$HOME/.bashrc"; else RC="$HOME/.bash_profile"; fi
          ;;
        *) RC="$HOME/.profile" ;;
      esac
      PATH_LINE="export PATH=\"${INSTALL_DIR}:\$PATH\""
      if [ -f "$RC" ] && grep -Fq "$PATH_LINE" "$RC"; then
        info "${RC} already puts ${INSTALL_DIR} on PATH"
      else
        printf '\n# Added by the OpenCrabs installer\n%s\n' "$PATH_LINE" >>"$RC" ||
          error "Could not write to ${RC}. Add this line to it yourself:
   ${PATH_LINE}"
        info "Added ${INSTALL_DIR} to PATH in ${RC} (open a new terminal to pick it up)"
      fi
      PATH="${INSTALL_DIR}:${PATH}"
      export PATH
    fi
    ;;
esac

# Report success only when a terminal client was installed and its command
# resolves. A desktop-only install deliberately has no CLI. A caller that
# asked for --no-path manages PATH itself, so a missing entry is not a failure.
if [ "$CLIENT" != "desktop" ] && [ "$WITH_PATH_ENTRY" -eq 1 ]; then
  command -v opencrabs >/dev/null 2>&1 ||
    error "opencrabs was installed but is not callable.
   Add this line to your shell startup file and open a new terminal:
     export PATH=\"${INSTALL_DIR}:\$PATH\""
fi

# The apps are unsigned, so a browser-downloaded copy needs its quarantine
# removed after it is installed. Explain the permission before handing over.
# Only a real terminal may open System Settings; unattended runs stay quiet.
if [ "$OS" = "macos" ]; then
  info "macOS: remove quarantine from each app you installed, for example:"
  info "  xattr -dr com.apple.quarantine \"${APP_DIR}/OpenCrabs Desktop.app\""
  info "Then enable System Settings > Privacy & Security > Full Disk Access for the app, or for the terminal that runs opencrabs."
  if [ "$INTERACTIVE" -eq 1 ] && [ "$WITH_LAUN" -eq 1 ] && command -v open >/dev/null 2>&1; then
    open "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles" ||
      warn "Could not open Full Disk Access settings. Open them from System Settings manually."
  fi
fi

# Hand the terminal to the crab. A one-liner that installs and then asks for a
# second command is not a one-liner: for a first-time user the first thing they
# should see is the agent itself. A desktop-only install has no CLI to start,
# so the launch is skipped rather than pointing at a binary that is not there.
if [ "$WITH_LAUN" -eq 0 ]; then
  info "Run 'opencrabs' to get started!"
elif [ "$CLIENT" = "desktop" ]; then
  info "OpenCrabs Desktop is installed. Run 'opencrabs' if you also want the terminal client."
elif [ -n "${CI:-}" ]; then
  info "Run 'opencrabs' to get started! (launch skipped: CI is set)"
elif [ ! -t 1 ] || [ ! -t 2 ] || [ ! -r /dev/tty ]; then
  info "Run 'opencrabs' to get started! (launch skipped: no terminal attached)"
else
  info "Starting OpenCrabs..."
  # stdin is the curl pipe here, not a terminal: without the /dev/tty redirect
  # the TUI inherits an exhausted pipe and dies in enable_raw_mode. Running it
  # in the foreground, rather than exec or `open`, keeps the terminal attached
  # and gives the user their prompt back when they quit.
  launch_status=0
  "${INSTALL_DIR}/opencrabs" </dev/tty || launch_status=$?
  if [ "$launch_status" -ne 0 ]; then
    if [ "$launch_status" -eq 127 ] && [ "$OS" = "linux" ]; then
      # 127 here is the loader refusing a missing NEEDED library, not a crash.
      # Probe with --version (no TUI, fails fast) to capture the loader message
      # and name the package, instead of the useless "run it again". The probe
      # itself exits 127, so guard it: set -e would otherwise kill the script.
      loader_err="$("${INSTALL_DIR}/opencrabs" --version 2>&1 >/dev/null || true)"
      missing_so="$(printf '%s\n' "$loader_err" | sed -n 's/.*error while loading shared libraries: \([^:]*\):.*/\1/p' | head -n1 || true)"
      if [ -n "$missing_so" ]; then
        warn "OpenCrabs cannot start: the loader is missing ${missing_so}."
        case "$missing_so" in
          libasound.so.*) pkg_apt="$(apt_resolve_pkg libasound2t64)"; pkg_dnf="alsa-lib"; pkg_pacman="alsa-lib" ;;
          libgomp.so.*) pkg_apt="libgomp1"; pkg_dnf="libgomp"; pkg_pacman="gcc-libs" ;;
          libstdc++.so.*) pkg_apt="libstdc++6"; pkg_dnf="libstdc++"; pkg_pacman="gcc-libs" ;;
          libssl.so.* | libcrypto.so.*) pkg_apt="$(apt_resolve_pkg libssl3t64)"; pkg_dnf="openssl-libs"; pkg_pacman="openssl" ;;
          *) pkg_apt=""; pkg_dnf=""; pkg_pacman="" ;;
        esac
        if [ -n "$pkg_apt" ]; then
          warn "Install it, then run 'opencrabs':"
          command -v apt-get >/dev/null 2>&1 && warn "  sudo apt-get install ${pkg_apt}"
          command -v dnf >/dev/null 2>&1 && warn "  sudo dnf install ${pkg_dnf}"
          command -v pacman >/dev/null 2>&1 && warn "  sudo pacman -S ${pkg_pacman}"
        else
          warn "Install the package that provides ${missing_so}, then run 'opencrabs'."
        fi
      else
        warn "OpenCrabs exited with status ${launch_status}. Run 'opencrabs' to try again."
      fi
    else
      warn "OpenCrabs exited with status ${launch_status}. Run 'opencrabs' to try again."
    fi
  fi
fi
