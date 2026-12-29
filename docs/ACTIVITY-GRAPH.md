# The Activity graphs

One tab each for Disk, Memory, CPU and Network. The graph on top stacks one
layer per app; the alerts of that tab are marked on it and listed under it.
There are no network alerts, so that tab has a short text there instead.
The Memory, CPU and Network screens have no graph of their own.

| Tab | Starts at | A layer is |
| --- | --- | --- |
| Disk | zero | the space an app took from the drive since the graph began |
| Memory | zero | the memory an app added since the graph began |
| CPU | zero | the share of the whole processor an app uses |
| Network | zero | the data an app downloaded and uploaded since the graph began |

The four biggest apps get a layer of their own, the others are "Everything
else". The layers, less what "Space freed" or "Other apps freed" says, always
add up to the change in the title. An app keeps its colour on every tab.

## Where the numbers come from

- `crates/core/src/usage.rs`: every 10 seconds a reading of each
  process (CPU time, memory, bytes written). Kept as one bucket a minute for
  the last hour and one per 15 minutes for 7 days, with the biggest few apps.
- Space: the growth of the page file is exact. The rest is shared among the
  apps that wrote in that minute, never more than each wrote.
- Network: the total is what the network adapters counted. Each app's part
  comes from Windows' counters per TCP connection, which only an administrator
  may read (`Moved` in `app/src/win/netinfo.rs`); without that the graph has one
  layer, "All apps together". Traffic to this PC itself is left out.
- A gap of over 2 minutes (sleep, the app closed) blames nobody for what
  happened in it, and the graph is broken there.
- `crates/core/src/chart.rs` makes the layers, axis marks and texts;
  `app/src/win/activitypage.rs` draws them.
- Memory and CPU alerts take the app behind them from the same history.

## The file

`usage.json` in the data folder, written every 15 minutes and at quit. A damaged
file is dropped and the history starts again. App names in it are never
logged or sent.

## Limits

- The history starts on the day this version is installed.
- Processes Windows won't open for the app are in "Everything else".
- UDP traffic (some video calls and games) and connections shorter than ten
  seconds are under "Everything else" on Network.
- Network use is recorded from the version of 24 December 2026 on; older
  history has none and is left out of that graph.
- Files written through mapped memory may not be counted as written.

## Pictures of the screen

Draws the real window, with made-up apps, at the smallest and the usual size
into a folder. It doesn't touch your data or a running copy:

```powershell
$env:MRM_SHOT_DIR = "$env:TEMP\mrm-shots"; mkdir -Force $env:MRM_SHOT_DIR; cargo test -p mecres-resource-monitor activity_pictures -- --ignored
```

The pictures on the product page come from `site_pictures` in the same place (Overview, Activity, Memory, Disks and the widget,
with made-up numbers and invented app names):

```powershell
$env:MRM_SHOT_DIR = "$env:TEMP\mrm-shots"; mkdir -Force $env:MRM_SHOT_DIR; cargo test -p mecres-resource-monitor site_pictures -- --ignored
```
