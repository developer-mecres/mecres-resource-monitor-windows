# Mecres Resource Monitor for Windows

A small, fast Windows app that shows free memory, CPU, network and disk use,
and warns you when a folder suddenly grows (for example 1 GB in 30 seconds).

- Single native exe (Rust + Win32). No .NET, no browser engine, no installer needed.
- Three ways to show the numbers: a desktop widget, a taskbar readout, or a
  screen-edge sidebar that maximized windows can't cover.
- Alerts for memory above 80%, CPU above 90% and storage above 90% (all on by
  default and adjustable), plus storage spike alerts (on), memory and CPU
  spike alerts (off by default). There are no network alerts.
- An Activity screen shows, for disk, memory, CPU and network, which app took how
  much over the last hour, day or week, with every alert under the graph and
  a suggestion for each; clicking a notification opens it.
- Memory and CPU screens list every process (Memory groups them into apps),
  with End task, Kill process (Del) and Kill process tree (Shift+Del).
- The Disks screen shows each drive's folders, largest first.
- GPU use and temperature, both off until you turn them on in Settings.

License: GNU Affero General Public License v3.0 (AGPL-3.0). See LICENSE.

## Build and run

You need Windows 10 (version 1709 or later) or Windows 11.

1. Install the Rust toolchain from <https://rustup.rs> (pick the default,
   which installs the MSVC toolchain).
2. Install **Visual Studio Build Tools 2022** with the
   "Desktop development with C++" workload (rustup offers this; it provides
   the linker and the Windows SDK).
3. Open **Developer PowerShell** or a normal PowerShell and run:

   ```powershell
   git clone https://github.com/developer-mecres/mecres-resource-monitor-windows.git
   cd mecres-resource-monitor-windows
   cargo test --workspace
   powershell -ExecutionPolicy Bypass -File scripts\build-release.ps1
   .\target\release\mecres.resource.monitor.exe
   ```

On first run a welcome window asks how you want to see your numbers:
**Desktop widget**, **Taskbar readout**, or **Screen-edge strip** (reserves
its space so maximized windows don't cover it). Picking one shows a preview
of it and what it means; **Next** confirms. The Display modes screen shows
the same previews beside the choices (on hover and on pick). Then the main window opens, laid out like the mockup: the screens on
the left (Overview, Activity, Memory, CPU, GPU when it's turned on, Network,
Disks, Display modes, and Help and support, About and Settings at the
bottom), and white cards on a light panel on the right.

- The widget and strip show a heading with the Mecres icon and a line
  between CPU, memory, network and disk. The taskbar readout shows only the
  numbers (for example "CPU 23%"); on a taskbar docked to the left or right
  of the screen, just the numbers ("23%"), one above the other. Changing
  what it shows (Display > Taskbar readout shows) takes effect at once.
- The widget and the hover card have rounded corners like the main window
  (Windows 11 rounds the hover card itself; the widget, a see-through
  window, gets a rounded window region on Windows 10 and 11). The taskbar
  readout and the screen-edge strip stay square, flush with the taskbar
  and the screen edge.
- Network is off by default in the widget and strip; turn it on under
  Display > Widget and strip show.
- The Disks screen lists every drive, each with its own check box (Settings
  points there). All are on, and new ones start on. A drive turned off
  leaves the screens, the readouts, the alerts and the growth tracking.
- Click a drive on Disks to see its folders, largest first, in rows of
  alternating colours. Sizes are counted on a background thread at low
  priority (the list fills in as it counts, and leaving the screen or
  clicking another drive stops it). Double-click a folder (or press Enter)
  to open it; Up one folder (or Backspace) goes back. Links (junctions,
  symbolic links) aren't followed, OneDrive files that are only in the
  cloud count as 0 bytes, and folders that can't be read without
  administrator rights are marked. Only one total per folder is kept.
- Activity: a tab each for Disk, Memory, CPU and Network, with a graph of growing
  layers, one colour per app (see `docs/ACTIVITY-GRAPH.md`), over the last
  hour, 24 hours or 7 days. On Disk with two or more drives, a drop-down
  picks the drive. Picking a row shows its details and what you can do,
  with buttons: open the Memory, CPU or Disks screen, and, for storage
  alerts that couldn't name the folder or app while the app isn't running
  as administrator, a note and "Restart as administrator" (Windows asks
  first; saying no there leaves the app as it is). Network has no alerts;
  its graph shows the data moved, per app when run as administrator.
- Memory: every app by memory, biggest first, in a list under the number. A browser's many processes are one row; an app's
  service and its user part (TeamViewer, LogMeIn, GoToMyPC) are one row,
  grouped by install folder. A background program (a build tool, a script)
  goes under the app that started it, even after a command in between has
  closed or was too quick to be seen; one with its own window keeps its row and
  says who started it.
  Everything Windows runs for itself (Explorer
  and Windows Defender included) is one "Windows operating system" row. A
  program counts as Windows only if it's in one of Windows' folders and
  carries Microsoft's signature, so drivers' services (AMD, Realtek) get
  their maker's row. Signatures are checked in the background, on this PC
  only. Click a row's arrow (or press Enter,
  Right, Left) to see its processes. The graphs of memory, CPU and network
  are on the Activity screen.
- CPU: every process on its own, busiest first, in whole percent of the
  whole PC. "Show all processes" (off by default) also lists those at 1%
  or less.
- Memory and CPU: End task asks the app's windows to close (as Task
  Manager does), Kill process (Del) ends it at once, Kill process tree
  (Shift+Del) ends it and every process it started. The keys work only
  while that screen shows and a row is picked; the right-click menu has
  the same three. A warning first lists each window that may lose unsaved
  work ("Window title - process name"), with "Don't show this again".
  Windows' own processes and this app are never ended. Processes are read
  only while one of these screens shows.
- Settings > GPU and temperature: both off by default. Show GPU use adds a
  GPU screen, a GPU graph on the Overview and GPU as a choice for the
  widget, strip and taskbar readout. Show temperature adds a temperature
  graph on the Overview and a choice for the widget, strip, taskbar and
  tray icon. They are read from Windows' performance counters only while
  shown; a PC that doesn't report one says so and hides it.
- Rest the pointer on the widget, the strip, the taskbar readout or the
  tray icon to see the top 3 processes by CPU and the top 5 by memory.
  Processes are read only while that card shows. A few protected system
  processes can't be read without admin rights; the card says how many.
  Process names are never logged or sent.
- The tray icon is the Mecres icon. Settings > Tray icon shows can put a
  live number there instead.

After that the app lives in the notification area next to the clock.
Click its icon to open the main window; right-click it (or the widget) for
a short menu (Open, Help and support, About, Exit). The display choices are
on the Display modes screen. Clicking an alert
notification opens Activity on that alert. Windows 11 hides new icons, so if
you don't see it, click the **^** arrow next to the clock (you can drag the
icon onto the taskbar to keep it in view).

To run it again later, use `target\release\mecres.resource.monitor.exe`, or
leave **Start with Windows** on (it is on by default).

### One file, no installer

The release build is a single `mecres.resource.monitor.exe` (about 500 KB).
It needs no DLLs, no Visual C++ Redistributable and no other files: the C
runtime is linked in, and the Mecres icon, the manifest and all text are
inside the exe as resources.
Every build's CI run checks this, listing the DLLs the exe uses and failing
if any isn't part of Windows itself. So there is no Inno Setup, NSIS or WiX
installer: people download the exe from GitHub Releases and run it. A good
place to keep it is `%LOCALAPPDATA%\Programs\Mecres\`; **Start with
Windows** points at wherever the exe is.

### Updates

The app updates itself from this repo's GitHub Releases, and from nowhere else.

- It checks 2 minutes after it starts and then once a day (after a failed
  check: 1 hour, 2, 4 ... up to a day). **Check now** on the About screen
  checks at once; if that fails
  (offline, say) it says why and doesn't lengthen the automatic wait.
- Offline: every request runs on a worker thread with timeouts (name lookup,
  connect, send, each read) and a total deadline, so the app never waits on
  the network. No network, a Wi-Fi sign-in page, a filter's block page or
  redirect, a TLS or proxy error are all just a failed check. After waking
  from sleep an overdue check waits a minute for Wi-Fi; when the network
  comes back after failed checks, the next one runs within a minute (once
  per run of failures).
- **Install updates automatically** (on by default): a new version is
  downloaded, checked and installed, and the app restarts by itself. Off: the
  app says a new version is ready, and installs it when you pick **Install**.
- **Get beta versions** (off by default): also installs pre-releases. Turning
  it off never goes back to an older version; you stay on the beta until a
  newer full release comes out.
- The exe is installed only if it comes from
  `github.com/developer-mecres/mecres-resource-monitor-windows/releases/download/`
  over HTTPS (TLS 1.2+), is under 32 MB, has the size GitHub lists, starts
  like a Windows program, and its SHA-256 matches the release's
  `SHA256SUMS.txt` and GitHub's own digest (they must agree when both exist).
- How it swaps: the new exe is saved as `mecres.resource.monitor.exe.new`
  next to the running one, the running exe is renamed to `.old` (Windows
  allows renaming a running exe), the new one takes its name, it starts with
  `--after-update <old pid>` and waits for the old copy to quit. Both
  leftovers are deleted at the next start. If any step fails, the old exe is
  put back. A download that was cut off or doesn't match is never written to
  disk. The two renames take a moment; if power fails exactly between them,
  `mecres.resource.monitor.exe` is missing and `mecres.resource.monitor.exe.old`
  is the app: rename it back.
- If the exe's folder can't be written (for example `C:\Program Files`), the
  app can't update itself and says so; keep it in a folder of your own, such
  as `%LOCALAPPDATA%\Programs\Mecres\`.

While this repo is **private**, GitHub answers 404 to the app, so updates
can't work until the repo is public. Releases aren't code-signed yet, so
Windows SmartScreen warns on first run (updates aren't affected by that).

### Where it keeps data

`%LOCALAPPDATA%\Mecres\ResourceMonitor\`

- `settings.json`: every setting (the same ones as the Settings and
  Display screens). **Open the settings file** opens it in Notepad; the app picks up your changes within one refresh. A value
  it can't read is reset to its default; the rest are kept. The last good copy
  is `settings.json.bak`; a damaged file is put aside as `settings.bad.json`.
- `activity.jsonl`: the alert history (newest 2,000 alerts, at most 90 days).
- `usage.json`: what each app used over the last 7 days, for the Activity
  graphs. App names in it never leave the PC.

To reset the app, quit it and delete that folder.

### Uninstall

Quit the app from its menu, turn off **Start with Windows** first if you
want the startup entry removed (or delete the `MecresResourceMonitor` value
under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`), then delete the
exe and the data folder.

## Project layout

- `crates/core`: all the logic (alerts, spike detection, settings, consent,
  version choice, Activity log, telemetry filter). Pure Rust with no Windows
  calls, so it is unit tested on any OS: `cargo test -p monitor-core`.
- `app/src/win`: the Windows layer (sampler, folder watcher, tray icon,
  widget/taskbar/sidebar windows, main window, process lists and ending
  (`tasks.rs`), folder sizes (`folderscan.rs`), GPU and temperature
  (`sensors.rs`)). The logic behind them is in `crates/core`: `tasks.rs`
  (grouping, CPU list, what to end and in which order), `starters.rs` (who
  started what), `folders.rs`,
  `sensors.rs`, `activity.rs` (drive filter, suggestions), `usage.rs` and
  `chart.rs` (the Activity graphs), `picks.rs`
  (taskbar text).
- `.github/workflows`: CI build and tests, the Semgrep and cargo-audit
  security scan, and the release build.

## Releases and the security scan

Push a tag like `v2026.12.19`. The release workflow runs Semgrep first and
stops if it finds any high-risk issue, then builds the exe with the scan
date stamped into the About box, and creates a draft GitHub release with the
exe and `SHA256SUMS.txt`. The tag's version is built into the exe (the app
compares it with the newest release), so tags must look like `v2026.12.21`,
or `v2026.12.21.2` for a second build that day. Nobody gets it until you
publish the draft; tick "Set as a pre-release" first to send it to beta users
only.

## Crash reports and usage data

Crash reports go to Sentry and usage events to PostHog, only while
"Share usage and diagnostic data" is on (EU/UK: only after the user picks
"Share data" on first launch). No SDK is linked; the app posts small JSON
bodies with Windows' own WinHTTP. What is and isn't sent:
`docs/TELEMETRY.md`.

The keys are not in the code. Add these secrets to the repo (Settings >
Secrets and variables > Actions) and the release build picks them up:
`SENTRY_DSN`, `POSTHOG_KEY`, and `POSTHOG_HOST` only for an EU PostHog
project (`https://eu.i.posthog.com`). A build without them sends nothing.
A local build takes them from a file in the home folder and is marked
`internal` (docs/TELEMETRY.md, Local builds).

## Not built yet

See `REVIEW.md` for the full list. In short: real delivery to Sentry and PostHog (needs the keys), naming the app behind a storage spike (admin
mode), the review links on the rating prompt, an app icon and code signing.
