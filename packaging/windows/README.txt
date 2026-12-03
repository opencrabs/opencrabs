OPENCRABS FOR WINDOWS
=====================

This download contains:

  opencrabs.exe       Terminal client
  opencrabs-gui.exe   Desktop client
  rtk.exe             Search helper
  Microsoft runtime DLLs required by these programs

1. INSTALL

   Extract the entire ZIP into a folder you control, for example:

     %LOCALAPPDATA%\Programs\OpenCrabs

   Keep opencrabs.exe, opencrabs-gui.exe, rtk.exe, and all DLL files in
   the same folder. Moving an executable away from the DLLs can stop it
   from starting.

2. UNBLOCK THE DOWNLOAD

   Windows can mark files from the internet as blocked. In PowerShell,
   from the extracted folder, run:

     Unblock-File .\opencrabs.exe, .\opencrabs-gui.exe, .\rtk.exe, .\*.dll

   You can also right-click a blocked file, open Properties, and select
   Unblock when Windows offers it.

3. SMARTSCREEN

   If SmartScreen shows a warning, check that the file came from the
   official OpenCrabs GitHub release. Choose "More info", then "Run
   anyway" only for that verified download.

4. START OPENCRABS

   Desktop: double-click opencrabs-gui.exe.

   Terminal: open PowerShell in the extracted folder and run:

     .\opencrabs.exe

   On first launch, follow the onboarding steps to choose a provider.

OPTIONAL PATH SETUP
-------------------

To use opencrabs from any PowerShell window, add the extracted folder to
your user Path in Environment Variables. Open a new PowerShell window,
then run:

  opencrabs --version

Need help? https://docs.opencrabs.com
Source and issues: https://github.com/opencrabs/opencrabs
