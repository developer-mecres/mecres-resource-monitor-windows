# Code review: Mecres Resource Monitor for Windows

Review date: 19 Dec 2026. Reviewed: the whole repository at the commit
before "Add REVIEW.md". Order of review, as asked: functionality and edge
cases first, then workflow, thread safety and race conditions, security,
and efficiency. Every finding marked **Fixed** is fixed in this repository.

## How it was checked

| Check | Where | Result |
|---|---|---|
| Unit tests, core logic (`cargo test --workspace`) | GitHub Actions, Windows | 21 Dec: 192 core tests + 9 app tests pass (19 Dec: 77 + 1) |
| Lint with warnings as errors (`cargo clippy -D warnings`) | GitHub Actions, Windows | Clean |
| Release build and link | GitHub Actions, Windows | Builds; 21 Dec: exe about 0.96 MB, importing only Windows' own DLLs (19 Dec: about 375 KB) |
| Smoke test: start the exe, keep it running 10 s | GitHub Actions, Windows | Stays up; 21 Dec: 16.9 MB working set, 2.3 MB private memory, under 0.1 s CPU in 10 s |
| Semgrep (Rust, secrets, GitHub Actions rules), blocks on high risk | GitHub Actions | No findings |
| cargo-audit (known vulnerable dependencies) | GitHub Actions | No findings |

**Not checked yet:** nobody has clicked through the app on a real Windows
desktop. The smoke test proves it starts and stays up, not that every window
looks right. See "Edge cases not verified" at the end.

## Thread safety and race conditions

- All app state lives in one struct owned by the UI thread (a thread-local).
  It is never shared, so there is nothing to lock and nothing to race.
- Folder watcher threads (one per fixed drive) share only two things with
  the UI thread: an `mpsc` channel (they send, the UI thread receives), and
  a `Mutex<Option<handle>>` per drive. The watcher closes its handle while
  holding that lock, and the UI thread only cancels I/O while holding it,
  so the UI thread can never touch a handle that was closed and reused.
- Windows can call a window procedure again from inside some API calls
  (tray icon and AppBar calls wait on Explorer). Every window procedure
  reaches the state with `try_borrow_mut`, so a call that arrives while the
  state is busy is skipped (timer ticks) or re-posted (clicks), never a panic.
- Menus and message boxes run with no borrow held. Since 21 Dec this also
  covers the End task warning, the right-click menu on the process lists,
  the "can't end" messages and Windows' "run as administrator" question:
  each is a `Deferred` step run after the borrow is released.
- Three more background threads (21 Dec), each talking to the UI thread
  only through a channel: the folder-size scan (plus a `PostMessage` to the
  app's hidden window, tagged with the scan's number so a cancelled scan's
  late results are ignored), the GPU and temperature reader (the UI thread
  takes its newest reading on its own timer), and none for processes, which
  are read on the UI thread only while the Memory or CPU screen shows.
- `panic = "abort"` in release: a bug ends the app rather than leaving
  half-updated state behind.

## Findings

| # | Area | Finding | Status |
|---|---|---|---|
| 1 | Thread safety | A drive-removal request ("Safely remove") arriving while the state was busy was ignored, so Windows could report the drive as in use. | **Fixed**: the watcher list lives apart from the main state and is read without waiting. |
| 2 | Thread safety | An Explorer restart message arriving while the state was busy was dropped, so the tray icon could vanish. | **Fixed**: the message id is stored apart from the state; a busy moment re-posts it. |
| 3 | Edge case | A drive that stays above 90% full alerted at every sign-in, because cool-downs reset on restart. | **Fixed**: a storage-full alert for the same drive inside 24 hours of the last one is skipped (tested). |
| 4 | Edge case | Activity entries dated in the future (after a wrong clock was corrected) would sit at the top forever. | **Fixed**: entries more than a day ahead are dropped on load (tested). |
| 5 | Edge case | A corrupt Activity line with a huge time value could overflow the time conversion. | **Fixed**: checked arithmetic; the label is left blank. |
| 6 | Edge case | One bad value in a hand-edited `settings.json` reset every setting. | **Fixed**: fields are read one at a time; only the bad one resets (tested). |
| 7 | Edge case | A SUBST drive (a folder shown as a drive letter) was counted as a second disk, doubling disk numbers and spike alerts. | **Fixed**: SUBST drives are skipped. |
| 8 | Edge case | Empty card readers could pop "There is no disk in the drive". | **Fixed** (in the first version): errors are silenced while drives are read. |
| 9 | Edge case | Network adapters that appear or vanish between ticks (VPN, USB Wi-Fi) could show as a huge spike. | **Fixed** (first version): only adapters present in both readings count; counters that go backwards count as zero. |
| 10 | Edge case | Sleep, hibernate or a clock change could look like a spike or a sustained load. | **Fixed** (first version): a gap over 2 minutes resets history (tested). |
| 11 | Edge case | A widget saved on a monitor that was later unplugged would be off screen. | **Fixed** (first version): it moves to the default corner when less than 40 px would be visible. |
| 12 | Edge case | The sidebar could reappear over a full-screen game after a display or setting change. | **Fixed**: the full-screen state is remembered across re-placement. |
| 13 | Edge case | A sidebar monitor number that no longer exists. | **Fixed** (first version): falls back to the primary monitor. |
| 14 | Edge case | Very small screens: the sidebar could take most of the width. | **Fixed** (first version): never more than a third of the monitor. |
| 15 | Screen sizes | The Activity window didn't rescale when moved to a monitor with another scale (for example a 4K screen at 150% next to a 1080p screen at 100%). | **Fixed**: it takes Windows' suggested size and a new font on DPI change. |
| 16 | Screen sizes | Widget, sidebar and taskbar readout sizes. | **Checked**: all sizes are scaled from 96 DPI per monitor (per-monitor DPI v2 in the manifest); the Activity window is clamped to the work area, so it fits 1366x768 and 1280x720. |
| 17 | Functionality | The EU/UK consent question used Yes/No buttons, not "Share data" and "Don't share" as in the mockup. | **Fixed**: a task dialog with "Share data" as the default button (Enter), nothing pre-ticked; closing it counts as "Don't share". |
| 18 | Functionality | The first CPU and network numbers were 0 for one refresh. | **Fixed**: a first reading is taken at start and the first tick follows half a second later. |
| 19 | Functionality | Ctrl+Shift+M toggled click-through even when the widget wasn't shown. | **Fixed**: it only acts in widget mode. |
| 20 | Workflow | Explorer restarts drop tray icons and AppBars. | **Fixed** (first version): both are re-added on TaskbarCreated. |
| 21 | Efficiency | Folder watcher threads kept running with storage spike alerts turned off. | **Fixed**: watchers stop when the alert is off and restart when it's on. |
| 22 | Efficiency | The data folder path was worked out, and the folder created, on every tick. | **Fixed**: worked out once. |
| 23 | Efficiency | The Activity file grew without limit between restarts (memory was capped, the file wasn't). | **Fixed**: the file is rewritten from memory when it has grown well past 2,000 entries. |
| 24 | Security | The app could be made to open a program through a crafted link in `settings.json`. | **Not possible**: only fixed `https://` links built into the app are opened; nothing from the settings file is opened. |
| 25 | Security | Data leaving the machine. | **Checked**: the app makes no network calls at all yet. The telemetry filter (allow-listed events and keys, no paths, names, free text or long digit runs) is in place and tested for when sending is added. |
| 26 | Security | Privileges. | **Checked**: runs as the signed-in user (`asInvoker`), never asks for admin, writes only to `%LOCALAPPDATA%` and its own Run entry. |
| 27 | Security | The release pipeline. | **Checked**: workflows use read-only tokens except the release job; tag names reach shell commands only through environment variables (no script injection). |
| 31 | Functionality (found by Arif on his PC, 20 Dec) | Nothing asked how to show the numbers, and the choice was hidden in a "Display" submenu of the tray menu, whose icon Windows 11 hides by default. | **Fixed**: a first-run question with the three choices; the choices now sit at the top of the right-click menu, plus "Help me choose..."; a first-run notification says where the icon is. Existing installs get the question once on their next start. |
| 32 | Functionality (found by Arif on his PC, 20 Dec) | The mockup's screens weren't in the app: only the tray menu and an Activity window, with no main window showing RAM, CPU, network and disks, and no way to reach one. | **Fixed**: a main window with all ten screens (Overview, Activity, Memory, CPU, Network, Disks, Display, Settings, Help and support, About). It opens on start, from a click on the tray icon, and from the menu. Settings and Display have every option from the mockup, including the alert limits and spike size. |
| 33 | Functionality (found by Arif on his PC, 20 Dec) | The 180 px strip cut off the upload speed and drives' free space, and a long Google Drive name cut off the free space on the Overview disk card. | **Fixed**: in the widget and strip every number has its own row with the value drawn first, right-aligned, so only a long name is ever shortened. On the Overview and Disks screens the free space is measured and drawn first, then the name fills what is left. |
| 34 | Design (Arif, 20 Dec) | The main window didn't look like the mockup: plain controls, no left list styling, no cards. | **Fixed**: 240 px list with the mockup's icons and blue marker, light panel with a rounded corner, white cards with 8 px corners, the mockup's colours and Segoe UI Variable, the four coloured Overview cards with graphs, and a title bar in the same grey on Windows 11. Settings pages scroll when the window is short. |
| 35 | Known limit | The hover card can't read protected processes (System, csrss, Registry, some antivirus) without admin rights, and the app never asks for admin rights. A click-through widget gets no pointer, so it shows no card. | Open, by design: the card counts the processes it couldn't read. |
| 28 | Known limit | The taskbar readout is a separate window placed over the taskbar (Windows 11 has no supported way to add to the taskbar). Clicking the taskbar can cover it until the next refresh, it only appears on the main monitor's taskbar, and it can overlap pinned icons when the taskbar is full. | Open, by design. Needs a check on a real Windows 11 machine. |
| 29 | Known limit | A spike can only name the folder, not the app that wrote it. Naming the app needs admin rights (ETW or the USN journal). | Open: admin mode is not built yet. |
| 30 | Known limit | Drives mounted in a folder (no drive letter) and network drives are not shown. | Open, on purpose: network drives can freeze the readout when the server is away. |
| 36 | Functionality (Arif, 21 Dec) | Changing "Taskbar readout shows" (and "Widget and strip show") seemed to do nothing: the BN_CLICKED did reach the settings (the panel window forwards WM_COMMAND), the new lines were built and the window re-placed, but nothing asked it to repaint, so it changed only at the next refresh, up to 10 s later. | **Fixed**: every settings change repaints the readout at once. |
| 37 | Security | dwmapi.dll was loaded with LoadLibraryW, whose search starts in the exe's folder: a DLL of that name dropped next to the exe (in Downloads, say) would have been loaded. | **Fixed**: dwmapi and the new pdh.dll load from System32 only (`LoadLibraryExW` with `LOAD_LIBRARY_SEARCH_SYSTEM32`). comctl32 is the side-by-side version 6 named in the manifest. pdh.dll is loaded at run time, only while GPU or temperature shows, so the exe imports no new DLL and the CI allow-list is unchanged. |
| 38 | Security (End task) | Ending the wrong process. | **Checked**: never pid 0 or 4, this app, smss, csrss, wininit, winlogon, services, lsass, LsaIso, Registry, Memory Compression, Secure System, or anything in the "Windows operating system" row; a tree that reaches one of them is refused as a whole, with a message. Right before each TerminateProcess the process's start time is compared with the one read when the list was made, so a pid that another program got meanwhile is skipped. Kill process tree ends children before parents and uses the parent links only when the parent started before the child (pid reuse). Access denied is reported once, never retried, with Restart as administrator. The warning's default button is Cancel; "Don't show this again" is saved only when the user goes ahead. |
| 39 | Thread safety | A task dialog that failed, or was closed because its owner window went away (Exit from the tray menu while the End task warning showed), fell back to a message box asking again. | **Fixed**: the message box is used only when task dialogs don't exist at all; any other failure counts as Cancel. |
| 40 | Functionality (hang) | Reading another app's window title with GetWindowTextLength can send that app a message, which waits forever on a hung app (exactly the app someone wants to end). | **Fixed**: titles are read with GetWindowTextW into a fixed buffer, which never sends a message to another process. |
| 41 | Efficiency / edge cases (folder sizes) | A big drive can hold millions of files and very deep folders. | **Checked**: the scan runs on its own thread at background priority (low CPU and disk priority), keeps one total per folder (never a file list), walks with its own stack (a 5000-deep test), doesn't follow junctions or symbolic links, counts cloud-only OneDrive files as 0 bytes, uses long paths, turns off Windows' "insert a disk" box, is cancelled when the user leaves the screen or picks another drive, and sends at most about three updates a second. Folders it can't read are marked; a drive that went away says so. |
| 42 | Efficiency | Process lists and sensors could cost CPU and memory all the time. | **Checked**: processes are read only while the Memory or CPU screen shows (at the refresh rate, plus one quick second reading so CPU % shows within a second); exe paths are kept per process start and dropped when the screens close. The GPU and temperature thread runs only while they show, and frees pdh.dll when they don't. The hover card is unchanged. |
| 43 | Security (Restart as administrator) | Running as administrator. | **Checked**: only on the user's click, through Windows' own prompt; saying no there (error 1223) leaves the app as it is. The new copy waits for the old one to quit. While elevated, Windows blocks messages from normal programs; only three are let through (Explorer's restart notice, the tray icon's clicks, a second copy's "show yourself"), none carrying pointers. **Open**: the exe isn't code-signed, so Windows' prompt says "Unknown publisher"; and a copy run from a folder the user can write to (Downloads) could be swapped by other software running as that user before it's elevated. Code signing and keeping the exe in Program Files close both. |
| 44 | Privacy | Process names, exe paths and window titles are new data on screen. | **Checked**: they are shown only. They are never logged, written to the Activity file or sent (telemetry still sends only screen ids, which now include "gpu"). Activity entries gained only the drive letter ("C:"). |
| 45 | Edge cases (process groups) | Grouping by parent pid alone breaks when a parent ends and its pid is reused, or when parents form a loop. | **Checked** (tests): a parent counts only if it started before its child; loops end at the first repeat; a process with no readable path joins its parent's app, or the Windows row with no app parent; an app's service (SYSTEM) and user part share a row by install folder; vendor folders (Microsoft, Google, Adobe, WindowsApps...) use the next folder, so Edge and Chrome aren't lumped together. Design call: Explorer and every process in the Windows folder are "Windows operating system" unless an app started them (conhost, cmd under an app join that app); Windows Defender's folders count as Windows. |
| 46 | Edge cases (Activity) | Activity lines written before 21 Dec have no drive. | **Checked** (tests): the drive is read from their "Drive" detail ("Local Disk (C:)", "Google Drive (G:), 12 GB free"); a line of a kind this version never wrote (network) is skipped, as before. |
| 47 | Known limit | GPU and temperature were never seen on real hardware here (CI has no GPU counters or thermal zones). Many PCs report no thermal zone without a vendor driver, and some report a fixed fake value. | Open: needs a check on a real PC with a GPU. The reading code is fail-soft (a missing counter hides the number and says so). |
| 48 | Known limit | Rounded corners: on Windows 10 (and for the see-through widget on Windows 11) they come from a window region, whose edge isn't smoothed. | Open, by design; check on a real screen. |
| 49 | Known limit | With GPU and temperature both on, the Overview has six cards; at the window's smallest height the bottom of the Drives and Alerts cards is cut (that screen doesn't scroll). | Open: needs a check on a real screen. |
| 50 | Known limit | Folder sizes count a hard-linked file once per link, as Explorer does. | Open, by design. |
| 51 | Known limit | Restart as administrator with another account's password (a standard user) runs the app as that account, with its own settings. | Open, by design. |
| 52 | Design | The Help and support icon is a drawn circled question mark; the other Mecres apps' icon can't be seen from here. | Open: compare with Battery Doctor's. |

## Edge cases covered by tests

Settings: corrupt file, empty file, non-object JSON, unknown fields, one bad
field, out-of-range numbers, duplicate metrics, more than two taskbar
metrics, round trip. Alerts: exactly at the limit (no alert), fire once and
re-arm, 15-minute cool-down, CPU must stay high a full minute, sleep gap,
clock going backwards, spikes off by default. Storage spikes: below the limit,
drop outside the window, folder naming at 70%, too little evidence to name a
folder, ignored folders (case-insensitive), the same drop not firing twice,
removable drives appearing. Consent: EU, UK (including "UK" and Windows
time-zone names), India, missing region or time zone. Versions: tags with
`v`, build numbers, beta suffixes, drafts, pre-releases only for beta users,
invalid dates. Activity log: broken lines skipped, newlines inside values,
retention by count and age, future dates, ids. Telemetry: unknown events,
unknown keys, paths, card-like numbers, NaN.

Since 21 Dec: process grouping (a browser with 40 children, a service and
its user app, unreadable processes, pid reuse, parent loops, odd install
places), the CPU list (not grouped, the 1% line, pid reuse, time going
back, NaN and zero intervals), End task plans (children first, refusals,
groups, End task closing windows first), the warning text (duplicates,
long and multi-line titles, more than 12 windows), folder sizes (sorting,
unreadable folders, links, cancel, partial results, overflow, 5000 deep),
the Activity drive filter and suggestions, taskbar text on a vertical
taskbar, GPU sums per engine, temperature conversion and limits, and
settings migration of every new field and of GPU and temperature in old
or hand-edited files.

## Edge cases not verified (need a real Windows PC)

1. How the main window's ten screens and the welcome window look next to
   the mockup, scrolling on short windows, and Tab moving between controls. How the widget, taskbar readout and sidebar look at 100%, 125%, 150% and
   200% scaling, and on 1366x768, 1920x1080, 2560x1440 and 4K screens.
2. The taskbar readout with the taskbar on the left, top or right, set to
   auto-hide, or with many pinned apps; and on Windows 10 versus 11.
3. The sidebar next to another AppBar, and moving between monitors.
4. Notifications with Focus assist or Do not disturb on, and clicking a
   notification after it moved to the notification center.
5. "Safely remove" on an external drive that Windows reports as fixed.
6. A real spike, for example copying a 2 GB file into Downloads, to see the
   folder named in the alert.
7. Explorer restarting (Task Manager > Restart Windows Explorer).
8. The EU/UK consent dialog (set Region to Germany in Settings to see it).
9. The 21 Dec screens: Disks (drive check boxes, folder sizes on a full C:
   drive, drilling in and out, a removable drive pulled out mid-scan),
   Memory groups (Chrome, Edge, Teams, TeamViewer), CPU with and without
   "Show all processes", End task / Kill process / Kill process tree on
   Notepad with unsaved text (the warning should list it), Del and
   Shift+Del, the right-click menu, Restart as administrator (and saying
   No), the X on the memory graph, coloured Activity rows and the drive
   drop-down, the cogwheel and help icons.
10. Rounded corners on the widget and hover card on Windows 10 and 11.
11. A taskbar docked to the left or right (numbers only).
12. GPU on a PC with a graphics card and on one without; temperature on a
    laptop (many report no thermal zone).

## Not built yet

- In-app updater (download, signature check, swap on restart). The two
  update switches on the About screen are stored but don't do anything yet;
  "Check for updates" opens the Releases page.
- Sentry crash reports and PostHog usage events (the filter exists, the
  sending doesn't). The app sends nothing today.
- Admin mode to name the app behind a spike.
- The TrustRadius and Capterra review links on the "Liking Mecres Resource
  Monitor so far?" prompt (the thank-you text is there; the links aren't yet).
  Contact support and Submit feedback open the repository's issue page until
  a support address is chosen.
- The mockup's per-folder ignore list editor; for now ignored folders go in
  `settings.json`.
- A real app icon (the tray icon is drawn at run time).
- Code signing (Windows SmartScreen will warn on first run).
