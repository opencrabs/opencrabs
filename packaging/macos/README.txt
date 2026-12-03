OPENCRABS FOR MACOS
===================

This download contains:

  OpenCrabs.app          Terminal client application
  OpenCrabs Desktop.app  Desktop application
  opencrabs              Terminal command
  opencrabs-gui          Desktop command

The apps in this archive are unsigned. Follow these steps once after
extracting the download. Use a terminal for the commands below.

1. INSTALL THE APPLICATIONS

   Drag "OpenCrabs.app" and "OpenCrabs Desktop.app" into /Applications.

   Keep both app bundles intact. Do not move a binary out of its app bundle.

2. REMOVE THE DOWNLOAD QUARANTINE

   macOS quarantines apps downloaded through a browser. Remove that
   attribute from the two apps you copied:

   xattr -dr com.apple.quarantine "/Applications/OpenCrabs.app"
   xattr -dr com.apple.quarantine "/Applications/OpenCrabs Desktop.app"

   Run this only on the apps you downloaded from the OpenCrabs release.
   If macOS still refuses to open an app, check that the whole app bundle
   was copied and that you downloaded the correct Intel or Apple Silicon
   archive. An unsigned app is not the same as a notarized app.

3. ALLOW FULL DISK ACCESS

   Open System Settings > Privacy & Security > Full Disk Access.

   Add and enable the client you use:

     Desktop: /Applications/OpenCrabs Desktop.app
     Terminal: /Applications/OpenCrabs.app, or the terminal application
               that launches opencrabs (Terminal, iTerm, etc.)

   Full Disk Access is separate from opening the app. Without it, macOS
   may block access to files needed by your sessions and tools. Turn it
   on only for the clients you intend to grant that access to.

4. START OPENCRABS

   Desktop: open "OpenCrabs Desktop" from /Applications.

   Terminal: open "OpenCrabs" from /Applications, or run:

   "/Applications/OpenCrabs.app/Contents/MacOS/opencrabs"

   On first launch, follow the onboarding steps to choose a provider.

OPTIONAL TERMINAL COMMANDS
--------------------------

To make the commands available in new terminal windows:

  mkdir -p "$HOME/.local/bin"
  ln -sf "/Applications/OpenCrabs.app/Contents/MacOS/opencrabs" "$HOME/.local/bin/opencrabs"
  ln -sf "/Applications/OpenCrabs Desktop.app/Contents/MacOS/opencrabs-gui" "$HOME/.local/bin/opencrabs-gui"

Add $HOME/.local/bin to PATH if your shell does not already include it.
Then open a new terminal and run:

  opencrabs --version

Need help? https://docs.opencrabs.com
Source and issues: https://github.com/opencrabs/opencrabs
