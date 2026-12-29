# Microsoft Store submission

Everything to paste into Partner Center, in the order its pages ask for it.
Text in a grey box goes in as it is. Limits checked on 29 Dec 2026 against
Microsoft's pages on MSIX submissions.

## 1. Before you start

1. In Partner Center, reserve the name **Mecres Resource Monitor**.
2. Open Product management > Product identity and copy three values: Package/Identity/Name,
   Package/Identity/Publisher and Package/Properties/PublisherDisplayName.
3. Build the package with them (the telemetry keys must be set, see `docs/TELEMETRY.md`):

   ```powershell
   packaging\build-msix.ps1 -IdentityName "<Name>" -Publisher "<Publisher>" -PublisherDisplayName "<PublisherDisplayName>" -Version 2026.12.29
   ```

4. Upload the new `.msix` from `target\store\` on the Packages page. The Store signs it.

## 2. Pricing and availability

All markets, public, **free**, no trial.

## 3. Properties

- **Category:** Utilities & tools.
- **Accesses, collects or transmits personal information:** Yes (the email address in a support request).
- **Privacy policy:** https://mecres.com/privacy-resource-monitor
- **Website:** https://mecres.com/resource-monitor-windows
- **Support contact:** support@mecres.com
- **Phone and address:** the company's own; only the owner can fill these in.
- **System requirements:** leave the boxes unticked. The package itself asks for
  Windows 10 version 2004 or later, 64-bit.

## 4. Age ratings

Answer the questionnaire yourself; the answers must be true. The facts: a utility with no
violence, sexual content, bad language, drugs or gambling; no purchases; no ads;
people can't talk to each other or share content in it; it doesn't share the location.
A person can send Mecres a support request with their email address.

## 5. Store listing (English, United States)

**Product name:** Mecres Resource Monitor

**Description** (up to 10,000 characters, no web addresses):

```text
Your drive filled up overnight and you don't know why? Mecres Resource Monitor shows which app took the space, and when.

It is a small, fast Windows app that keeps an eye on memory, CPU, network and disk, and warns you before a problem slows you down.

SEE WHAT HAPPENED
The Activity screen draws the last hour, day or week as a graph, with a coloured layer for each app. Every alert is listed under it, with what caused it when that could be found and what you can do next.

FIND WHAT FILLS A DRIVE
Click a drive to see its folders, largest first. Double-click a folder to go deeper.

KNOW WHAT IS RUNNING
The Memory screen puts an app's many processes in one row, and Windows itself in another, so you can see what really uses your memory. End a task, or a process and everything it started, from the same list.

KEEP THE NUMBERS IN VIEW
Choose a desktop widget, a taskbar readout or a strip at the edge of the screen. Rest the pointer on it to see the busiest apps.

GET WARNED IN TIME
Alerts tell you when memory, CPU or a drive passes the limit you set, or when a drive suddenly fills up.

GOOD TO KNOW
- Free, with no ads and no account.
- Works without administrator rights. Naming the app behind some storage alerts, and each app's network speed, need "Run as admin", which is always your choice.
- It records only while it is running, so it can't show what happened before you installed it.
- The names of your files, folders and apps stay on your PC.
- Usage and crash reports help us fix problems. You can turn them off in Settings. In the EU and UK they stay off unless you agree.
- Open source under the GNU AGPL 3.0.

Mecres Resource Monitor is made by Mecres LLC. It is not the Resource Monitor that comes with Windows, and it is not affiliated with Microsoft.
```

**What's new in this version:** leave empty for the first submission.

**Product features** (up to 20, 200 characters each, one per box, no bullets):

```text
See which app took your disk space, memory or CPU over the last hour, day or week
Alerts for memory, CPU and storage limits that you set
A warning when a drive suddenly loses free space
Every drive's folders, largest first
An app's processes in one row, and Windows in its own
End a task, a process or a whole process tree
Desktop widget, taskbar readout or screen-edge strip
Optional GPU use and temperature, on PCs that report them
Free and open source, with no ads and no account
```

**Short description** (best under 270 characters):

```text
See which app is using your disk, memory and CPU, and when it started. A small desktop widget, clear graphs and timely alerts help you act before your PC slows down or your drive fills up.
```

**Search terms** (up to 7, 40 characters each, 21 different words in all):

```text
disk space
storage full
memory usage
high cpu
system monitor
network speed
desktop widget
```

**Copyright:** © 2026 Mecres LLC

**Additional license terms** (names the open source licence, so the Store's standard terms don't stand alone):

```text
Mecres Resource Monitor is free software under the GNU Affero General Public License, version 3.0. The licence and the source code are at https://github.com/developer-mecres/mecres-resource-monitor-windows
```

### Pictures

In `packaging/store/`. Upload as **Desktop** screenshots in this order, each with its caption
(up to 200 characters). They are drawn by the app from made-up data (`site_pictures`, see
`docs/ACTIVITY-GRAPH.md`); the app names in them are invented.

| File | Caption |
|---|---|
| `1-activity.png` | See which app took the space, and when. Sample data with invented app names. |
| `2-overview.png` | CPU, memory, network and disk on one screen. Sample data. |
| `3-memory.png` | Windows and each app in its own group, largest first. Sample data with invented app names. |
| `4-disks.png` | Every drive's folders, largest first. Sample data with invented app names. |
| `5-widget.png` | Keep the numbers in view with a small desktop widget. Sample data. |

**Store logos > 1:1 App tile icon (300 x 300):** `tile-icon-300.png`

## 6. Submission options

**Publishing hold:** "Don't publish this submission until I select Publish now", so you can look at it first.

**Restricted capability: runFullTrust**

```text
Mecres Resource Monitor is a classic Win32 desktop application written in Rust. It uses Win32 APIs that aren't available to an app container to read the memory, CPU, disk and network use of running processes, to measure folder sizes on the user's drives, to end a process when the user asks for it, and to show a widget, a notification area icon and an optional strip docked to the edge of the screen.
```

**Restricted capability: allowElevation**

```text
The app runs as a standard user and never asks for administrator rights by itself. If the user clicks "Run as admin" or "Restart as administrator", Windows shows its usual consent prompt and the app restarts elevated. Only then can it read processes of other users and protected processes, measure each program's network speed, and name the program that wrote to a drive. Everything else works without it, and declining the prompt leaves the app running as before.
```

**Notes for certification**

```text
No account or sign-in is needed.

1. On first start in the EU and UK the app asks whether to share usage data; either answer works. Elsewhere sharing is on and can be turned off in Settings.
2. A welcome window asks how to show the numbers: desktop widget, taskbar readout or screen-edge strip. Pick one and choose Next. The main window opens.
3. Closing the main window leaves the app running in the notification area. Click its icon to open the window again; right-click it for the menu with Exit.
4. "Run as admin" is optional. Without it, some details show a note instead of a number.
5. The copy from the Store does not update itself; the Store updates it.
6. The app starts with Windows. This can be turned off in Settings or in Windows' own startup settings.
```

## 7. After it is live

Add the Store button to https://mecres.com/resource-monitor-windows.
