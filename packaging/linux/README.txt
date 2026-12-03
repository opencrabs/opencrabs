OPENCRABS FOR LINUX
===================

This download contains:

  opencrabs              Terminal client
  opencrabs-gui          Desktop client
  rtk                    Search helper
  opencrabs.desktop      Terminal menu entry
  opencrabs-gui.desktop  Desktop menu entry
  opencrabs.png          Application icon

1. INSTALL

   Extract the archive and copy the three programs to a directory on PATH:

     mkdir -p "$HOME/.local/bin"
     install -m 755 opencrabs opencrabs-gui rtk "$HOME/.local/bin/"

   Keep rtk alongside the OpenCrabs programs. Add $HOME/.local/bin to
   PATH if your shell does not already include it, then open a new
   terminal.

2. START OPENCRABS

   Terminal:

     opencrabs

   Desktop:

     opencrabs-gui

   On first launch, follow the onboarding steps to choose a provider.

3. OPTIONAL APPLICATION MENU ENTRIES

   Install the launchers and icon for your user:

     mkdir -p "$HOME/.local/share/applications"
     mkdir -p "$HOME/.local/share/icons/hicolor/256x256/apps"
     install -m 644 opencrabs.desktop opencrabs-gui.desktop "$HOME/.local/share/applications/"
     install -m 644 opencrabs.png "$HOME/.local/share/icons/hicolor/256x256/apps/"

   Your desktop may need a log out and log in before it shows the new
   entries. The launchers find opencrabs and opencrabs-gui through PATH.

VERIFY
------

  opencrabs --version

Need help? https://docs.opencrabs.com
Source and issues: https://github.com/opencrabs/opencrabs
