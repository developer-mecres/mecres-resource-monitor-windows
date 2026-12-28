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
| 31 | Functionality (found by the owner on their PC, 20 Dec) | Nothing asked how to show the numbers, and the choice was hidden in a "Display" submenu of the tray menu, whose icon Windows 11 hides by default. | **Fixed**: a first-run question with the three choices; the choices now sit at the top of the right-click menu, plus "Help me choose..."; a first-run notification says where the icon is. Existing installs get the question once on their next start. |
| 32 | Functionality (found by the owner on their PC, 20 Dec) | The mockup's screens weren't in the app: only the tray menu and an Activity window, with no main window showing RAM, CPU, network and disks, and no way to reach one. | **Fixed**: a main window with all ten screens (Overview, Activity, Memory, CPU, Network, Disks, Display, Settings, Help and support, About). It opens on start, from a click on the tray icon, and from the menu. Settings and Display have every option from the mockup, including the alert limits and spike size. |
| 33 | Functionality (found by the owner on their PC, 20 Dec) | The 180 px strip cut off the upload speed and drives' free space, and a long Google Drive name cut off the free space on the Overview disk card. | **Fixed**: in the widget and strip every number has its own row with the value drawn first, right-aligned, so only a long name is ever shortened. On the Overview and Disks screens the free space is measured and drawn first, then the name fills what is left. |
| 34 | Design (owner, 20 Dec) | The main window didn't look like the mockup: plain controls, no left list styling, no cards. | **Fixed**: 240 px list with the mockup's icons and blue marker, light panel with a rounded corner, white cards with 8 px corners, the mockup's colours and Segoe UI Variable, the four coloured Overview cards with graphs, and a title bar in the same grey on Windows 11. Settings pages scroll when the window is short. |
| 35 | Known limit | The hover card can't read protected processes (System, csrss, Registry, some antivirus) without admin rights, and the app never asks for admin rights. A click-through widget gets no pointer, so it shows no card. | Open, by design: the card counts the processes it couldn't read. |
| 28 | Known limit | The taskbar readout is a separate window placed over the taskbar (Windows 11 has no supported way to add to the taskbar). Clicking the taskbar can cover it until the next refresh, it only appears on the main monitor's taskbar, and it can overlap pinned icons when the taskbar is full. | Open, by design. Needs a check on a real Windows 11 machine. |
| 29 | Known limit | A spike can only name the folder, not the app that wrote it. Naming the app needs admin rights (ETW or the USN journal). | Open: admin mode is not built yet. |
| 30 | Known limit | Drives mounted in a folder (no drive letter) and network drives are not shown. | Open, on purpose: network drives can freeze the readout when the server is away. |
| 36 | Functionality (owner, 21 Dec) | Changing "Taskbar readout shows" (and "Widget and strip show") seemed to do nothing: the BN_CLICKED did reach the settings (the panel window forwards WM_COMMAND), the new lines were built and the window re-placed, but nothing asked it to repaint, so it changed only at the next refresh, up to 10 s later. | **Fixed**: every settings change repaints the readout at once. |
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
| 53 | Offline (network errors) | Every WinHTTP failure said "Couldn't reach GitHub", so a proxy, a TLS filter and plain "no internet" looked the same. Checked: all network calls (updates, crash reports and usage data, the feedback form) run on worker threads; first run, consent, welcome, tray and the main window make none. | **Fixed**: the WinHTTP error code picks the words (offline/DNS, timeout, connection lost, TLS or filter, proxy), plus HTTP 407 for a proxy sign-in. Each is just a failed check. Tested (`error_codes_have_words`). |
| 54 | Offline (captive portal) | WinHTTP follows redirects to any HTTPS host, and a Wi-Fi sign-in page or a filter's page answered as "Couldn't read the list of releases". | **Fixed**: the answer is used only if it ends on api.github.com (release list) or github.com / a githubusercontent.com host (downloads); otherwise "the network sent the app to another site". An HTML body says it's a web page and to sign in to the Wi-Fi. Tested (`final_hosts`, `captive_portal_pages`). |
| 55 | Offline (slow network) | Only per-step timeouts: a connection that trickles a byte a minute could keep the update worker, and "Checking..." in Settings, busy for hours. | **Fixed**: a total deadline of 90 s for the release list and 15 min for the exe, on top of the 15/15/30/60 s step timeouts. |
| 56 | Offline (cut-off download) | A cut-off download was already refused by its size and SHA-256, but the rule was spread over the worker and the announced Content-Length wasn't checked. | **Fixed**: one decision in core, `install_check`, in a fixed order (empty, over 32 MB, wrong size, checksums missing or disagreeing, hash, "MZ"), run before anything is written; every request also checks Content-Length (`body_complete`) and refuses an announced size over the cap before reading. Tested: truncated, too long, 0 bytes, over the cap, size 0, hash mismatch, GitHub digest vs SHA256SUMS disagreeing both ways, an HTML page of the right size. |
| 57 | Offline (update race) | Leftover `.new` and `.old` files were deleted before the single-instance check, so a second copy started by a double-click deleted the download the running copy had just checked, and its swap failed. | **Fixed**: leftovers are removed only after this copy holds the single-instance lock. |
| 58 | Offline (update swap) | If the new exe couldn't take the app's name and renaming the old one back also failed, only `MecresResourceMonitor.exe.old` was left, which the Run entry and shortcuts don't find. Also a failed read-back left `.new` behind. | **Fixed**: the old exe is put back by rename, or by copy if that fails (tested on Windows CI, `restore_puts_the_old_exe_back`); `.new` is removed on every failure. **Open**: power loss exactly between the two renames leaves only `.exe.old`; the app can't start to repair that, so README says to rename it back. |
| 59 | Offline (backoff) | "Check now" pressed while offline counted as an automatic failure: five presses pushed the next automatic check to a day. | **Fixed**: a failed manual check doesn't grow the backoff; it only keeps the automatic check at least 10 min away so the two don't run back to back. Backoff stays 1, 2, 4, 8, 16 h, then daily. Tested (`manual_check_offline_does_not_grow_backoff`, `backoff_schedule_is_1_2_4_8_16_then_a_day`). |
| 60 | Security (checksums) | A checksum was read with `from_str_radix`, which also accepts a "+" sign. Not exploitable (both sides are the release's own data), but loose. | **Fixed**: exactly 64 hex digits. Tested (`hex_refuses_signs`). |
| 61 | Offline (telemetry queue) | With 50 or more events waiting, every new event (and every 15 s) started another send while offline, each up to a minute of timeouts; below 50 it retried every minute forever. | **Fixed**: failed sends back off 1 min, 2, 4 ... up to an hour; the batch is kept (queue capped at 200, oldest dropped). An unwritable data folder now waits the same way instead of trying to write the id file on every message. Tested (`offline_queue_backs_off_instead_of_hammering`, `offline_for_days_stays_bounded`). |
| 62 | Offline (crash reports) | Crash files that couldn't be sent waited for the next launch, and a large file in the crash folder would have been read into memory. | **Fixed**: they are retried after 5 min, 10, 20 ... up to 6 h, and within 30 s of the network coming back; a file over 16 KB or not a file is deleted unread; unreadable files are deleted (as before), so nothing is retried forever. At most 5 files, none over 30 days. Tested (`backoff_numbers`). |
| 63 | Offline (quit) | Quitting while offline waited up to 2.5 s on a last send that would fail. | **Fixed**: the last send at quit runs only if sends were working. Quit never waits more than 2.5 s; no network thread is ever joined. |
| 64 | Privacy (offline) | Nothing must be sent, or queued, with sharing off or without keys. | **Checked**: no keys: no thread and no crash hooks; sharing off: events aren't queued, crash hooks write nothing, turning it off deletes the queue, crash files and id. |
| 65 | Offline (network numbers) | Network rates were worked out in the sampler with no tests. Two readings very close together could exaggerate a rate; the first reading after sleep spread whatever the counters did over one interval; a virtual machine with no adapter flagged as hardware always showed 0; with the cable out and Wi-Fi off the screens just showed 0 Mbps. | **Fixed**: `monitor_core::net` (tested with fake counters: adapter disappears, comes back with reset counters, wraps, two adapters swap order, readings 1 ms apart, an hour's gap, time going back, absurd values): matched by LUID, new adapters start fresh, removed ones drop out, resets and wraps count 0, under 0.2 s keeps the last rate, over 2 min starts fresh, over 100 GB/s counts 0. Loopback and filter/VPN layers are excluded; if no adapter is flagged as hardware, every non-loopback adapter that is up counts. With none up, the widget and strip say "No network", and the tray tip, Overview and Network screens say "No network connection". |
| 66 | Crash safety (offline) | With `panic = abort`, a panic on any thread ends the app. The feedback form used `std::thread::spawn`, which panics if Windows can't start a thread, and the form would also have stayed in "Sending..." for good. | **Fixed**: started with `Builder::spawn`; if it fails the send just fails. **Checked**: no `unwrap`/`expect` outside tests in the app; release-list and checksum parsing are panic-free (serde, checked slicing, `get`); buffer sizes are capped before they grow. |
| 67 | Offline (resume) | After sleep, an overdue update check ran at the first tick, usually before Wi-Fi had reconnected, so it failed and waited an hour or more; network rates and telemetry didn't notice the wake either. | **Fixed**: a gap of over 2 min between ticks counts as a wake: network rates restart, an overdue check waits one minute (one check, no burst), waiting events and crash reports retry within 30 s. When an adapter comes back after failed checks, the next check runs within a minute, once per run of failures, so a flapping network can't make the app ask GitHub every few minutes. This uses the adapter list already read each tick, so no new listener (NotifyIpInterfaceChange) was needed. Tested (`resume_from_sleep_checks_once_a_minute_later`, `network_back_shortens_backoff_once`). |
| 68 | Known limit (feedback form) | On a network that drops packets silently, Send in the feedback form can take up to about 35 s (8 s timeouts per step), and the form can't be closed meanwhile (closing would hide the answer). | Open, by design; the window stays responsive. |
| 69 | Accuracy (spike cause) | On 24 Dec, 33 of 55 spike alerts in the log had no app and 35 came within 10 minutes of the last. The page file was never looked at; the cause was decided at the moment of the drop, before the last write was counted, and the evidence was then thrown away; every further limit lost made a new alert; details repeated the title. | **Fixed**: the page file's size is watched, and the app whose memory grew most is named as likely; a spike stays open for 10 s and is then explained again; spikes in a row go into one alert (`episode.rs`), with a new notification only when twice as much is gone. Tested with the 24 Dec cases. Files written through memory mapping aren't in Windows' write totals, so such an app can still go unnamed. |
| 70 | Activity graphs | The alerts said what grew but not who used what over time, and memory and CPU alerts named no app. | **Added**: a 7-day history of what each app used (`usage.rs`) and the graphs made from it (`chart.rs`). Checked: layers less what was freed always equal the change in the title; no app gets more space than it wrote; sleep, a clock set back, reused pids, a damaged file and a wrong name number; a week's file stays under 400 KB; everything runs on the UI thread, so nothing can race; names are never logged or sent. Drawing the real window showed names cut off, the CPU limit's label over a layer and titles cut in the list: fixed. |
| 71 | Accuracy (cloud drives) | On 20 Dec, Google Drive's letters H: and I: raised 12 "grew by" alerts, each within 2 minutes of one for C:. They say they are fixed drives, but show the free space of C:. Row 36 only limited repeats on the same letter. | **Fixed**: Windows is asked which disk a letter is on (`sampler::has_disk`); with none, it is left out of spikes, folder watching and the graphs. A drive that doesn't answer counts as real, so no alert is lost. The second look after 10 s, merging of spikes in a row and the repeat limit are unchanged. |
| 72 | Stuck threads | A disk or network drive that stopped answering held a thread forever: no more spike causes, folder sizes or signatures until the app was started again. A window that hung stayed hung. | **Fixed**: every thread has a pulse and is interrupted, then replaced; the window is watched by a thread of its own (docs/WATCHDOG.md). Tests hang real threads, a real pipe and a real window. |
| 73 | Reports | Every copy counted as a real user, also our own PCs and builds. Files that couldn't be saved and requests that failed were ignored without a word. | **Fixed**: `environment` and `$internal_or_test_user` on everything sent; `report::failed` for what was ignored, once per kind and run. The sender is tested whole, and against the real servers with events marked `test`. |
| 74 | Two controls with one number | "Pause alerts" and the note under "Show temperature" were both 445, so the text for one could land on the other; the network list and "Show all processes" were both 215. | **Fixed**, with a test that every number is used once. Found while `mod.rs` (2,739 lines) and `mainwin.rs` (3,431) were split into 12 smaller modules. |
| 75 | Small or zoomed screens | The feedback, support and ticket forms had a fixed size. At 150% on a 768-pixel screen (or 200% on 1080) Send and Open were below the edge, and the main window's smallest size was bigger than such a screen. | **Fixed**: the forms are drawn smaller when they wouldn't fit, tested for common screens and scales; the smallest size is never more than the screen. |
| 76 | Self-review of all the code against the guidelines (24 Dec) | A thread that had ended normally (sensors turned off) could be called stuck; one lock was held while another could be taken; support and reports accepted TLS older than 1.2; "Start with Windows" failing wasn't reported. | **Fixed**, the first with a test. `win/mod.rs` and `win/mainwin.rs` are still about 1,500 lines each. |
| 77 | Crash while drawing a list | An empty cell without room crashed the app inside Windows (`DrawTextW` read the address of a text that has none). Five crash dumps since 20 Dec, all at the same place. The big texts had a guard, the list rows did not. | **Fixed**: the app's own texts are all drawn by `style::put_text`, which never passes on an empty one, with a test that crashed before. |
| 78 | Local builds reported nothing | A copy built on our own PC had no keys, so its crashes never reached Sentry (row 77 was found in Windows' own records). | **Fixed**: a local build takes the keys from a file in the home folder, and everything it sends is marked `internal`. A release never reads that file. Tested in `app/tests/build_keys.rs`. |
| 79 | Network graph: honest numbers | What Windows counts per app is read at another moment than the adapters' total, can't be read without administrator rights, and misses UDP. | **Handled**: apps are never shown with more than the total, what isn't known is "Everything else" or "All apps together", and history from before is left out, not shown as zero. The reading has its own counters, so it doesn't disturb the Network screen's speeds. Tested in `usage.rs`, `chart.rs` and `netinfo.rs`. |
| 80 | Who started a program | Windows keeps only the starter's process id, which another program can get later. | **Fixed**: `starters.rs` notes every process on each reading (no process opened) and keeps a closed one only while something it started runs, so it stays small. A starter counts only when its start and end times fit. One that opens and closes between two readings can't be named: the row then says so. Command lines can hold secrets, so only the name of the program a java, node or python runs is kept; nothing is logged or sent. This app is never listed under another. Tested in `starters.rs`, `tasks.rs` and `iowrites.rs`. |
| 81 | Efficiency (folder watcher) | It asked Windows for a file's size on every write: about 1 s of CPU in 30 s while other programs were building, 85% of all the app used. | **Fixed**: changes are read in batches, at most 4 a second when it is calm, and a file is measured once per batch (`filechanges.rs`, tested with 30,000 writes: 3 questions). |
| 82 | Memory (folder watcher) | The path of up to 200,000 changed files was kept. | **Fixed**: 16 bytes a file instead of its path; growth is added up per folder, and room a burst needed is given back. |
| 83 | Efficiency (drives) | Free space, name and kind of every letter were asked every 3 s on the window's thread, also for a cloud drive and drives turned off: 25 of the 33 ms of a reading. | **Fixed**: a real, watched disk every time; the others every 30 s; names every minute or when the drive changes (`drives.rs`, tested). |
| 84 | Efficiency (other) | Noting processes copied every name on each reading; the readout and tray icon were updated when nothing had changed; freed memory stayed with the app. | **Fixed**: one look-up per known process; nothing is redrawn without a change; after a folder round, closing the window or turning sensors off, memory goes back to Windows. |
| 85 | Offline (quit) | Unsent usage events and log lines were only in memory, so quitting offline lost them. | **Fixed**: `unsent.json`, capped and filtered again when read, deleted when sharing is turned off. Tested. |
| 86 | Offline (log lines) | Log lines were retried every 15 s while offline. | **Fixed**: 1 min, 2, 4 ... up to an hour. Tested. |
| 87 | Offline (feedback) | Feedback sent offline only showed an error, and a rating was lost. | **Fixed**: kept encrypted, sent by itself later, at most 5 for 7 days, with an id against duplicates. Tested; not yet tried by hand. |
| 88 | Offline (support) | Closing the support form after a failed send lost the text, and a new try got a new request id. | **Fixed**: text and request id come back until the app quits. A message that got no answer is kept encrypted and sent by itself for 20 hours; the relay recognises a repeat for 24, so there is never a second ticket. After that the text is back in the form. Tested (`supportlater.rs`); not yet tried by hand. |
| 89 | Recovery (settings) | A damaged `settings.json` reset everything, including the sharing switch, and was overwritten. | **Fixed**: put aside as `settings.bad.json`, last good copy used, sharing off if there is none. Tested. |
| 90 | Recovery (disk) | Can a full disk or read-only folder crash the app or make it spin? | **Checked** with a folder that can't be written: each kind of failure is reported once per run and not tried over and over. Tested. |
| 91 | Recovery (clock) | A clock set back could hold up retries until the old time came round again. | **Fixed**: a wait longer than the longest one is ignored. Tested. |
| 92 | Recovery (closed from outside) | Closed by another program (`taskkill`, an installer), the app quit without saving the Activity history or unsent reports, and a power cut lost up to an hour of history. | **Fixed**: every way of closing saves first, once; the history is saved every 15 minutes. Tried on a real PC. |
| 93 | Wrong row (starters) | A script run by Git Bash starts through a helper that lives about 30 ms, and the app reads processes every 3 s, so the way from java back to Claude was broken though the app ran all along. | **Fixed**: A program keeps a copy of the settings (environment variables) of what started it. One that is lost joins the running app whose other programs have the same ones; with no clear match it stays unknown. Only keyed fingerprints are kept, in memory; no administrator rights. `inherited.rs`, `settingsof.rs`. Tried on a real PC: Gradle, adb and the emulator go to Claude; Teams, Edge and others stay as they were. At most 4 ms per reading. |
| 94 | Unclear row (WebView2) | WebView2 started by the taskbar search had a row of its own, `msedgewebview2`, with no word about why: other programs never go under Windows. | **Fixed**: it goes under what started it, Windows included, only when Microsoft signed it and it is in its own folder. Like all of Windows' programs, it can't be ended there. A program that only has the name keeps its row. |
| 95 | Store install (wrong answer) | A downloaded copy that another Store app started gets that app's package, so it would have taken itself for a Store install: no updates and no startup entry. | **Fixed**: it counts only when the exe is inside the package's own folder. |
| 96 | Offline (update download) | GitHub's downloads come from four addresses. When the first one couldn't be reached, the app gave up after 15 s, before Windows had moved on to the next, so every update failed on such a network. Found on the first real release. | **Fixed**: connecting may take 90 s, enough for all four; it now takes about 22 s when one is unreachable. A test by hand (`newest_release`) installs the real newest release up to the swap. |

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
13. Offline (once the repo is public): start with Wi-Fi off; pull the cable
    or turn Wi-Fi off during an update download (nothing installed, `.new`
    gone, retried later); a hotel or airport Wi-Fi sign-in page; a proxy that
    asks for a sign-in; sleep for a night and wake (one check a minute later,
    no network spike); VPN connecting and disconnecting and a USB phone
    tether removed (numbers stay sane, "No network" when nothing is left).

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
