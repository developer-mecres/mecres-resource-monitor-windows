# Every change Arif asked for

Checked against the code before every push. Each report goes item by item
through this list and names anything that isn't done. Status is for this
repo; the Mac repo has its own copy.

Summary: 49 done, 6 partly, 6 not started, 1 not applicable.

| # | Request | Asked | Status | Notes |
|---|---|---|---|---|
| 1 | Clickable mockup of every screen, then build to match it | 19 Dec | Done | 10 screens |
| 2 | Same app for Windows and Mac; smallest memory, fastest, tiny download (Rust + Win32 / Swift + AppKit) | 19 Dec | Done | about 16 MB in use, about 0.55 MB exe |
| 3 | Display mode 1: desktop widget, always on top, see-through, click-through | 19 Dec | Done |  |
| 4 | Display mode 2: taskbar readout (Mac: menu bar), at most two numbers | 19 Dec | Done |  |
| 5 | Display mode 3: reserved screen-edge strip (Mac: floating sidebar; macOS can't reserve space) | 19 Dec | Done |  |
| 6 | Storage spike alert ON: folder grows 1-2 GB in 30 s-1 min, clickable notification with folder, growth and window; size and window settable | 19 Dec | Done |  |
| 7 | Spike alert also names the app that wrote the files | 19 Dec, 20 Dec | Partly | Names the likely app (biggest writer in the window, from Windows write totals, no admin); folder only if no app wrote enough. Exact per-file app needs admin mode: not built |
| 8 | Memory and CPU spike alerts, OFF by default | 19 Dec | Done |  |
| 9 | Threshold alerts memory 80 / CPU 90 / storage 90, ON, each with a switch and an editable limit | 19 Dec | Done |  |
| 10 | No network alerts of any kind | 19 Dec | Done |  |
| 11 | Refresh rate settable, default 3 seconds | 19 Dec | Done |  |
| 12 | Activity screen listing every alert, each clickable for details | 19 Dec | Done |  |
| 13 | About screen: version, branding, open-source repo link, AGPL 3.0 | 19 Dec | Done |  |
| 14 | About screen: "Security scanned with Semgrep" with the scan date; Semgrep before every release | 19 Dec | Done | date filled in by the release build |
| 15 | Auto update from GitHub Releases; "Install updates automatically" ON, user can turn off | 19 Dec | Partly | built: daily check of GitHub Releases, SHA-256 check, swap the exe, restart; switch on = installs by itself, off = offers it (tray menu, Settings > Updates). Left: repo must be public (private repo answers 404), first real release, not yet tried on a real PC, exe not code-signed |
| 16 | Beta versions opt-in, OFF by default | 19 Dec | Partly | built: beta on also installs GitHub pre-releases; off never goes back to an older version. Left: same as row 15 |
| 17 | Help and support: open a support ticket and submit feedback | 19 Dec | Done | both open GitHub issues until a support address is chosen |
| 18 | "Liking it so far?" thumbs up / down; down offers feedback, up asks for a TrustRadius or Capterra review | 19 Dec | Partly | review links missing: needs Arif's TrustRadius and Capterra pages |
| 19 | Sentry crash reports and PostHog usage data | 19 Dec | Partly | built and tested offline (docs/TELEMETRY.md); sends nothing until the SENTRY_DSN and POSTHOG_KEY secrets are added; real delivery not yet checked |
| 20 | Usage data ON by default, except EU/UK: one-time consent from OS region and time zone, no network calls, "Share data" highlighted, nothing pre-ticked | 19 Dec | Done |  |
| 21 | Never-sent list includes file, folder and app names, anything typed, and any personal or financial information | 19 Dec | Done |  |
| 22 | Comprehensive test suites | 19 Dec | Done | 86 core tests in CI |
| 23 | Code review: edge cases, screen sizes, thread safety, security, efficiency | 19 Dec | Done | REVIEW.md; real-screen checks still open |
| 24 | Mecres logo as the app icon | 20 Dec | Done | PR #1 |
| 25 | One file, no installer | 20 Dec | Done | CI checks the exe needs only Windows' own DLLs |
| 26 | First-run choice of display, as a bigger window with a preview and explanation of each and a Next button | 20 Dec | Done | 767b70b; shown once more after updating, a521090 |
| 27 | Main window matches the mockup: left side and margins, spacing, fonts, colours, cards, graphs | 20 Dec | Done | 767b70b; not yet seen on a real screen |
| 28 | Network off by default in the widget and strip, can be turned back on | 20 Dec | Done | 767b70b |
| 29 | Pick which drives are monitored; all on, new ones on; off drives leave screens, readouts, alerts and spike tracking | 20 Dec | Done | 767b70b |
| 30 | Strip at 180 px and long Google Drive names cut off numbers | 20 Dec | Done | 767b70b |
| 31 | Heading with an icon and separator lines in the widget and strip; taskbar shows only numbers | 20 Dec | Done | 767b70b |
| 32 | Tray / menu bar icon is the Mecres icon | 20 Dec | Done | 767b70b |
| 33 | Hover on widget, strip or tray icon shows top 3 processes by CPU and top 5 by memory | 20 Dec | Done | 08add47; protected system processes can't be read without admin |
| 34 | Bug (laptop check): welcome screen's last line of explanation cut off just above Next | 20 Dec | Done | text measured first, preview shrinks to fit |
| 35 | Bug (laptop check): Overview alert titles cut off ("over your 80...") | 20 Dec | Done | short title, limit on its own line |
| 36 | Bug (laptop check): repeated "Google Drive grew by" storage alerts | 20 Dec | Done | a drive re-alerts within 10 min only after losing another full limit |
| 37 | Drive on/off switches moved to the Disks screen, where people look for them | 21 Dec | Done | Disks screen lists every drive with its own check box (click the box or press Space); Settings > Drives to monitor has an Open Disks button. Not yet seen on a real screen |
| 38 | Click a drive on Disks to see its folders sorted by size; rows in alternating colours so each row is easy to tell apart | 21 Dec | Done | Click a drive: its folders largest first, rows in alternating colours with a size bar; counted on a background thread (low priority, cancelled on leaving or another drive, fills in as it counts); double-click or Enter opens a folder, Up one folder or Backspace goes back; links not followed, unreadable folders marked. Not yet tried on a real PC |
| 39 | Activity, Storage filter: a second drop-down to pick the drive (when there is more than one) | 21 Dec | Done | Storage + two or more drives: a second drop-down, All drives + each; new alerts store the drive, older lines read it from their details |
| 40 | Rounded corners on the desktop widget and the hover card, like the main window | 21 Dec | Done | Widget: rounded window region on Windows 10 and 11 (it is see-through, which Windows 11 doesn't reliably round); hover card: Windows 11's own rounding, a region on Windows 10. Taskbar readout and strip stay square. Not yet seen on a real screen |
| 41 | Vertical taskbar: show only the numbers, no CPU or RAM labels | 21 Dec | Done | Taskbar docked left or right: numbers only ("23%"), centred, one above the other. Not yet tried on a vertical taskbar |
| 42 | Changing "Taskbar readout shows" takes effect at once, no Apply needed | 21 Dec | Done | Cause: the readout was redrawn only at the next refresh. Every change in Display (and the tray menu) now redraws at once; no Apply button |
| 43 | Settings icon is a cogwheel; Help and support icon matches the other Mecres apps; no emoji or Unicode symbols as icons | 21 Dec | Partly | Settings icon is a drawn cogwheel; Help is a drawn circled question mark; the lock and thumbs emoji are gone (plain text). Left: check the Help icon against the other Mecres apps (they can't be seen from here) |
| 44 | Activity rows in colour by kind, not plain text | 21 Dec | Done | Owner-drawn rows in alternating colours with a coloured dot per kind (storage green, memory purple, CPU blue), a time column and the title; keyboard and details pane as before |
| 45 | Activity, storage row: suggest running as administrator to see the folder and the app; say the app never changes settings, the code is public (repo link) and scanned with Semgrep | 21 Dec | Done | Shown when not running as administrator and the alert lacks the folder or the app, with the repo link and Semgrep; Restart as administrator button (Windows asks; No leaves the app as it is). The repo link works only once the repo is public |
| 46 | Activity, memory, CPU or network row: a suggestion that fits that kind | 21 Dec | Done | Memory: biggest apps now, closing or restarting frees memory, Open the Memory screen; CPU: Open the CPU screen; anything else (network) says there are no network alerts |
| 47 | Memory screen: every process sorted by memory, in a list on the right, full height | 21 Dec | Done | Every process by memory, largest first, in a list on the right using the full height; read at the refresh rate only while the screen shows |
| 48 | Memory screen: group child processes under their app (browsers, big apps); OS services as one "Windows operating system" row; an app's service and user parts together | 21 Dec | Done | Grouped by install folder (Program Files, Program Files (x86), %LOCALAPPDATA%\Programs, %LOCALAPPDATA%), so a browser's children and an app's SYSTEM service + user app are one row; Windows folder, Explorer, Windows Defender and unreadable system processes are one "Windows operating system" row; rows open to their processes. Not yet tried on a real PC |
| 49 | CPU screen: every process sorted by CPU, not grouped; "Show all processes" off by default shows only those above 1%; whole-number % | 21 Dec | Done | Every process on its own, busiest first, whole-number %; Show all processes (off by default) also lists those at 1% or less |
| 50 | Memory screen: an X to close the memory graph, top right (top left in right-to-left languages) | 21 Dec | Done | X on the memory graph hides it (remembered); Show graph brings it back. Top left in right-to-left Windows languages (not tried) |
| 51 | Explain how auto update and beta work today, and the exact steps to release beta and production | 21 Dec | Done | RELEASING.md; also in the 21 Dec report |
| 52 | CPU and Memory screens: End task, Kill process (Del), Kill process tree (Shift+Del) on the selected row, with a warning listing the window titles and process names that may lose unsaved work, and "Don't show this again" | 21 Dec | Done | Buttons, right-click menu, Del and Shift+Del (only on that screen with a row picked); warning lists "Window title - process name" with Don't show this again; Windows' own processes, the Windows row and this app are refused; pid checked by start time right before ending; access denied offers Restart as administrator. Not yet tried on a real PC |
| 53 | GPU: a GPU screen, a GPU graph on Overview, and GPU in the widget and taskbar, only when the computer has a GPU; off by default | 21 Dec | Done | Off by default; Settings > Show GPU use adds a GPU screen, an Overview graph and GPU in the widget, strip and taskbar choices. Read with PDH (GPU Engine counters, busiest engine) only while shown; a PC without the counter says so and hides GPU. Not yet seen on real GPU hardware |
| 54 | Temperature: a setting, off by default, to show temperature as a graph on Overview and in the widget, taskbar and tray icon | 21 Dec | Done | Off by default; Settings > Show temperature adds an Overview graph and a choice for the widget, strip, taskbar and tray icon. PDH thermal zones (Kelvin to Celsius, hottest believable zone); a PC that reports none says "This PC doesn't report a temperature the app can read." Not yet seen on real hardware; many PCs report no zone |
| 55 | Tests for all of the above, a detailed security review and code review (edge cases, races, efficiency), fixes, then merge to main | 21 Dec | Done | tests and REVIEW.md findings in PR #6, merged to main 21 Dec; real-machine checks still open |
| 56 | Offline review: no or flaky network at start and while running | 21 Dec | Not started |  |
| 57 | Offline review: update check and download interrupted or timing out: no partial install, safe retry with backoff | 21 Dec | Not started |  |
| 58 | Offline review: Sparkle (Mac updater) offline | 21 Dec | Not applicable | Mac only |
| 59 | Offline review: Sentry and PostHog buffering while offline (code paths only; keys still not set) | 21 Dec | Not started |  |
| 60 | Offline review: network numbers when adapters are down or removed | 21 Dec | Not started |  |
| 61 | Offline review: no hangs or crashes in the UI while offline | 21 Dec | Not started |  |
| 62 | Offline review: everything resumes correctly when the network comes back | 21 Dec | Not started |  |
