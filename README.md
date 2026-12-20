# Mecres Resource Monitor for Windows

A small, fast Windows app that shows free memory, CPU, network and disk use,
and warns you when a folder suddenly grows (for example 1 GB in 30 seconds).

- Single native exe (Rust + Win32). No .NET, no browser engine, no installer needed.
- Three ways to show the numbers: a desktop widget, a taskbar readout, or a
  screen-edge sidebar that maximized windows can't cover.
- Alerts for memory above 80%, CPU above 90% and storage above 90% (all on by
  default and adjustable), plus storage spike alerts (on), memory and CPU
  spike alerts (off by default). There are no network alerts.
- An Activity window lists every alert; clicking a notification opens it.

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
   cargo build --release
   .\target\release\MecresResourceMonitor.exe
   ```

On first run a welcome window asks how you want to see your numbers:
**Desktop widget**, **Taskbar readout**, or **Screen-edge strip** (reserves
its space so maximized windows don't cover it). Picking one shows a preview
of it and what it means; **Next** confirms. Display > See previews shows it
again. Then the main window opens, laid out like the mockup: the screens on
the left (Overview, Activity, Memory, CPU, Network, Disks, Display modes, and
Help and support, About and Settings at the bottom), and white cards on a
light panel on the right.

- The widget and strip show a heading with the Mecres icon and a line
  between CPU, memory, network and disk. The taskbar readout shows only the
  numbers (for example "CPU 23%").
- Network is off by default in the widget and strip; turn it on under
  Display > Widget and strip show.
- Settings > Drives to monitor lists every drive. All are on, and new ones
  start on. A drive turned off leaves the screens, the readouts, the alerts
  and the growth tracking.
- Rest the pointer on the widget, the strip, the taskbar readout or the
  tray icon to see the top 3 processes by CPU and the top 5 by memory.
  Processes are read only while that card shows. A few protected system
  processes can't be read without admin rights; the card says how many.
  Process names are never logged or sent.
- The tray icon is the Mecres icon. Settings > Tray icon shows can put a
  live number there instead.

After that the app lives in the notification area next to the clock.
Click its icon to open the main window; right-click it (or the widget) for
the menu, which has the three display choices at the top. Clicking an alert
notification opens Activity on that alert. Windows 11 hides new icons, so if
you don't see it, click the **^** arrow next to the clock (you can drag the
icon onto the taskbar to keep it in view).

To run it again later, use `target\release\MecresResourceMonitor.exe`, or
leave **Start with Windows** on (it is on by default).

### One file, no installer

The release build is a single `MecresResourceMonitor.exe` (about 500 KB).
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
  check: 1 hour, 2, 4 ... up to a day). **Check now** in Settings > Updates,
  or **Check for updates** in the tray menu, checks at once.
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
- How it swaps: the new exe is saved as `MecresResourceMonitor.exe.new`
  next to the running one, the running exe is renamed to `.old` (Windows
  allows renaming a running exe), the new one takes its name, it starts with
  `--after-update <old pid>` and waits for the old copy to quit. Both
  leftovers are deleted at the next start. If any step fails, the old exe is
  put back.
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
  it can't read is reset to its default; the rest are kept.
- `activity.jsonl`: the alert history (newest 2,000 alerts, at most 90 days).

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
  widget/taskbar/sidebar windows, Activity window).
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
To try it on your own PC, set `MECRES_SENTRY_DSN` and `MECRES_POSTHOG_KEY`
in the terminal before `cargo build --release`.

## Not built yet

See `REVIEW.md` for the full list. In short: real delivery to Sentry and PostHog (needs the keys), naming the app behind a storage spike (admin
mode), the review links on the rating prompt, an app icon and code signing.
