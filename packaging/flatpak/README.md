# Flatpak status

No Flatpak manifest is included yet. There is currently no Linux GUI application
in this repository: the tray and Wry/WebKitGTK presentation are macOS-only, and
the Linux frontdoor serves the dashboard as a web surface. Packaging a browser
launcher as a desktop app would be a false GUI claim.

A Flatpak slice is appropriate only after a real Linux GUI client exists, and it
must remain GUI-only: the Mycelium host daemon, root tunnel and DNS wiring are
separate host services and are not bundled into the sandbox. No public Flatpak
publication or new signing authority is claimed here.
