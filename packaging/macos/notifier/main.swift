// OpenCrabs Notifier, the macOS desktop banner helper (#2751, #3427).
//
// A bare Mach-O binary cannot post a UNUserNotification (the process has no
// bundle, and macOS kills it with SIGABRT on the call), and a bundle placed
// outside a real install location is refused outright. So the helper ships
// as a small app bundle under ~/Applications and is the app macOS attributes
// the banner to. The probe receipt for both facts lives in
// src/utils/desktop_notify.rs.
//
// This file is its source since #3427. Before that, the binary in
// ~/Applications had no source in the repo, no click delegate, and no way to
// tell macOS where a clicked banner should go.
//
// Usage: opencrabs-notifier <title> <body> [activation-uri]
//
// The third argument is optional and must be one of our own activation URIs:
// opencrabs://session/<uuid>. On a click the helper hands it to
// LaunchServices, which routes it to the app that claims the opencrabs
// scheme (the desktop bundle, via CFBundleURLTypes) as an openURLs Apple
// event, starting the app if it is not running. A helper that opened any
// string handed to it would be an open-redirect primitive, so the scheme is
// pinned here and checked before anything is opened.

import AppKit
import UserNotifications

// How long the helper stays alive to hear a click. This matches
// CLICK_WINDOW_MS on the Linux arm in src/utils/desktop_notify.rs: a banner
// nobody touches must not keep a process around forever.
let clickWindowSeconds: TimeInterval = 60

// The only URI prefix a click is ever allowed to open (#3427).
let allowedPrefix = "opencrabs://session/"

final class ClickDelegate: NSObject, UNUserNotificationCenterDelegate {
    let activationURI: String?

    init(activationURI: String?) {
        self.activationURI = activationURI
    }

    // The helper is a background agent (LSUIElement), so the request must say
    // it may present even when this instance is frontmost from macOS's point
    // of view. Without this, a banner can arrive while the previous helper
    // instance is still inside its click window and be dropped silently.
    func userNotificationCenter(
        _ center: UNUserNotificationCenter,
        willPresent notification: UNNotification
    ) async -> UNNotificationPresentationOptions {
        return [.banner]
    }

    // A click is the default action: hand the activation URI to
    // LaunchServices and leave. Dismissals and banners that time out are
    // handled by the exit timer below.
    func userNotificationCenter(
        _ center: UNUserNotificationCenter,
        didReceive response: UNNotificationResponse
    ) async {
        if response.actionIdentifier == UNNotificationDefaultActionIdentifier,
            let uri = activationURI,
            let url = URL(string: uri) {
            NSWorkspace.shared.open(url)
        }
        exit(0)
    }
}

let args = Array(CommandLine.arguments.dropFirst())
let title = args.first ?? "OpenCrabs"
let body = args.dropFirst().first ?? ""
let requested = args.dropFirst().dropFirst().first

// Only our own activation URI is ever opened, whatever argv carries.
let activationURI: String? = requested.flatMap { uri in
    uri.hasPrefix(allowedPrefix) ? uri : nil
}

let app = NSApplication.shared
// A notifier owns no window and no Dock tile; .prohibited keeps it out of
// every activation surface while the run loop still delivers click events.
app.setActivationPolicy(.prohibited)

let delegate = ClickDelegate(activationURI: activationURI)
let center = UNUserNotificationCenter.current()
center.delegate = delegate

let content = UNMutableNotificationContent()
content.title = title
content.body = body

let request = UNNotificationRequest(
    identifier: UUID().uuidString, content: content, trigger: nil)

// Authorization for this bundle id is remembered once granted; the request
// is what a fresh install needs to show the one-time prompt.
center.requestAuthorization(options: [.alert]) { granted, error in
    if let error {
        FileHandle.standardError.write(
            Data("opencrabs-notifier: authorization failed: \(error)\n".utf8))
        exit(1)
    }
    guard granted else {
        FileHandle.standardError.write(
            Data("opencrabs-notifier: notifications not authorized\n".utf8))
        exit(1)
    }
    center.add(request) { error in
        if let error {
            FileHandle.standardError.write(
                Data("opencrabs-notifier: delivery failed: \(error)\n".utf8))
            exit(1)
        }
    }
}

// Stay alive for the click window. The delegate exits earlier on a click;
// this timer is the floor under banners nobody touches.
DispatchQueue.main.asyncAfter(deadline: .now() + clickWindowSeconds) {
    exit(0)
}
app.run()
