# The Activity graphs

One tab each for Disk, Memory and CPU. The graph on top stacks one layer per
app; the alerts of that tab are marked on it and listed under it.

| Tab | Starts at | A layer is |
| --- | --- | --- |
| Disk | zero | the space an app took from the drive since the graph began |
| Memory | zero | the memory an app added since the graph began |
| CPU | zero | the share of the whole processor an app uses |

The four biggest apps get a layer of their own, the others are "Everything
else". The layers, less what "Space freed" or "Other apps freed" says, always
add up to the change in the title. An app keeps its colour on every tab.

## Where the numbers come from

- `crates/core/src/usage.rs`: every 10 seconds a reading of each
  process (CPU time, memory, bytes written). Kept as one bucket a minute for
  the last hour and one per 15 minutes for 7 days, with the biggest few apps.
- Space: the growth of the page file is exact. The rest is shared among the
  apps that wrote in that minute, never more than each wrote.
- A gap of over 2 minutes (sleep, the app closed) blames nobody for what
  happened in it, and the graph is broken there.
- `crates/core/src/chart.rs` makes the layers, axis marks and texts;
  `app/src/win/activitypage.rs` draws them.
- Memory and CPU alerts take the app behind them from the same history.

## The file

`usage.json` in the data folder, written every hour and at quit. A damaged
file is dropped and the history starts again. App names in it are never
logged or sent.

## Limits

- The history starts on the day this version is installed.
- Processes Windows won't open for the app are in "Everything else".
- Files written through mapped memory may not be counted as written.

## Pictures of the screen

Draws the real window, with made-up apps, at the smallest and the usual size
into a folder. It doesn't touch your data or a running copy:

```powershell
$env:MRM_SHOT_DIR = "$env:TEMP\mrm-shots"; mkdir -Force $env:MRM_SHOT_DIR; cargo test -p mecres-resource-monitor activity_pictures -- --ignored
```
