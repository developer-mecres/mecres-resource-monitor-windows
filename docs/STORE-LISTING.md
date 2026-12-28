# Microsoft Store submission

## Package

`packaging\build-msix.ps1` with the three values from Partner Center
(Product management > Product identity). Upload the `.msix` from
`target\store\`. The Store signs it.

## Listing

**Name:** Mecres Resource Monitor
**Category:** Utilities & tools. **Price:** free.

**Short description:** See memory, CPU, network and storage at a glance, and get warned before your drive fills up.

**Description:**

Mecres Resource Monitor is a small, fast Windows app that shows memory, CPU,
network and disk use as a desktop widget, a taskbar readout or a sidebar.

- Alerts when memory, CPU or storage pass your limits, or a folder suddenly grows.
- See which processes use memory, CPU and network.
- Find the folders that take up your drives, and what grew since last time.
- Light on your PC: one native app, no browser engine.
- Open source (GNU AGPL 3.0).

**Keywords:** resource monitor, system monitor, memory, CPU, disk space, network speed, widget

**Support contact:** support@mecres.com
**Privacy policy URL:** https://mecres.com/privacy-resource-monitor (one page for Windows and Mac; its source is in the website repo, `web/mecres-site-src/static/`)

**Screenshots (at least one, 1366x768 or larger):** widget on the desktop, Memory screen, Disks screen, Settings.

## Restricted capability justifications

- **runFullTrust:** a Win32 desktop app; it reads process, memory, disk and network figures with Win32 APIs.
- **allowElevation:** only when the user clicks "Run as admin", so processes of other users and per-program network speeds can be shown.

## Notes for certification

No account or sign-in is needed. The app lives in the notification area after
it is opened. "Run as admin" is optional.
