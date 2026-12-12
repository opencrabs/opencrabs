#!/usr/bin/env bash
# Build OpenCrabs Notifier.app, the macOS desktop banner helper (#2751).
#
# macOS refuses UNUserNotificationCenter from a bare Mach-O binary and
# refuses a bundle that lives outside a real install location, so the helper
# ships as a small app bundle installed into ~/Applications. Its source
# lives here since #3427: before that the binary in ~/Applications had no
# source in the repo, no click delegate, and no way to name the session a
# banner was about.
#
# The bundle is deliberately unsigned except for the ad-hoc signature
# codesign applies below: this machine has no signing identities, and the
# notification permission is keyed on the bundle id, which never changes.
#
# Usage:
#   packaging/macos/notifier/build.sh [--install]
#
# Without --install the bundle lands in dist/OpenCrabs Notifier.app.
# With --install it replaces ~/Applications/OpenCrabs Notifier.app, keeping
# a backup of the replaced bundle in dist/ first. The notification
# permission is per bundle id, so replacing the bundle never re-prompts.
#
# argv contract (must stay in sync with the macOS arm of dispatch() in
# src/utils/desktop_notify.rs):
#   opencrabs-notifier <title> <body> [opencrabs://session/<uuid>]

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)"
HERE="$REPO_ROOT/packaging/macos/notifier"
VERSION="0.5.16"
OUT="${OUT:-$REPO_ROOT/dist}"
APP="$OUT/OpenCrabs Notifier.app"

if [ ! -f "$REPO_ROOT/src/assets/icon.icns" ]; then
    echo "build.sh: missing $REPO_ROOT/src/assets/icon.icns" >&2
    exit 1
fi

mkdir -p "$OUT"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleIdentifier</key>
    <string>com.opencrabs.notifier</string>
    <key>CFBundleName</key>
    <string>OpenCrabs Notifier</string>
    <key>CFBundleDisplayName</key>
    <string>OpenCrabs Notifier</string>
    <key>CFBundleExecutable</key>
    <string>opencrabs-notifier</string>
    <key>CFBundleShortVersionString</key>
    <string>$VERSION</string>
    <key>CFBundleVersion</key>
    <string>$VERSION</string>
    <key>CFBundleIconFile</key>
    <string>icon.icns</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>LSUIElement</key>
    <true/>
    <key>LSMinimumSystemVersion</key>
    <string>10.14</string>
    <key>NSHighResolutionCapable</key>
    <true/>
</dict>
</plist>
PLIST
plutil -lint "$APP/Contents/Info.plist" > /dev/null

# -swift-version 5: the delegate uses the async UNUserNotificationCenter
# methods, which under Swift 6 default strict concurrency turn benign
# re-entrancy notes into build errors.
swiftc -O -swift-version 5 \
    -o "$APP/Contents/MacOS/opencrabs-notifier" \
    "$HERE/main.swift"

cp "$REPO_ROOT/src/assets/icon.icns" "$APP/Contents/Resources/icon.icns"

# Keep the ad-hoc signature current: replacing the binary after linking
# invalidates it, and macOS refuses an app whose signature is stale.
codesign --force --sign - "$APP"

if [ "${1:-}" = "--install" ]; then
    DEST="$HOME/Applications/OpenCrabs Notifier.app"
    if [ -d "$DEST" ]; then
        BACKUP="$OUT/OpenCrabs Notifier $VERSION backup.app"
        rm -rf "$BACKUP"
        cp -R "$DEST" "$BACKUP"
        rm -rf "$DEST"
    fi
    mkdir -p "$HOME/Applications"
    cp -R "$APP" "$DEST"
    # Refresh LaunchServices so the bundle id and helper path are current;
    # without this a just-replaced helper can keep resolving to the old one.
    /System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister \
        -f "$DEST"
    echo "installed: $DEST"
else
    echo "built: $APP"
fi
