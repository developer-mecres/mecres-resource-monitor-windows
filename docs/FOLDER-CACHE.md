# Folder-size cache

The Disks screen shows folder sizes at once, from a cache that a background
thread keeps up to date, also while the app is only a tray icon or a widget.
The same cache tells a storage alert which folders grew.

| Part | File |
|---|---|
| Records, totals, file format, when to re-read (pure, tested) | `crates/core/src/foldercache.rs` |
| Which folders explain an alert (pure, tested) | `crates/core/src/growth.rs` |
| The thread, pacing, load and save | `app/src/win/foldercache.rs` |
| Reading the change journal | `app/src/win/usn.rs` |

## What is stored

One 40-byte record per folder plus its name: total size and file count with
everything below included, when it was read, and a few flags. No file names.

- Every folder in the first **5 levels** has a record.
- A deeper folder is split into its own folders (down to level 24) while more
  than 8,000 entries are below it. So the depth goes where the data is, and
  re-reading any one record stays cheap.
- A small deep folder without a record is counted directly when opened.

Each drive has one file, `%LOCALAPPDATA%\Mecres\ResourceMonitor\folders-C.bin`:
version, drive serial number, journal position, records, checksum. It is
written to a temporary file and renamed. A file that is damaged, from another
version or from another drive is dropped and the drive is counted again.
Folder names are never logged or sent anywhere.

## How changes are found

**The NTFS change journal**, read with `FSCTL_READ_UNPRIVILEGED_USN_JOURNAL`,
which needs no administrator rights. Compared with `ReadDirectoryChangesW`:

| | Change journal | ReadDirectoryChangesW |
|---|---|---|
| Changes while the app was closed | Yes | No, everything must be re-read |
| Many changes at once | Kept by Windows (32 MB is usual) | Buffer overflows and events are lost |
| Cost while nothing is asked | None | A thread that wakes for every write |

The file stores how far the journal was read. If Windows has already dropped
that part (the journal "wrapped"), or it was recreated, every record is marked
as changed; the old sizes stay on screen, with their age, until re-read.

## When the cache is used and when folders are read again

| Moment | What happens |
|---|---|
| A folder is opened on the Disks screen | Cached rows at once, with their age. Then the journal is checked and every changed folder below it is re-read at full speed |
| It stays on screen | Journal checked every 5 s; a changed folder is re-read at most every 15 s |
| Tray, widget or another screen | A round every 15 minutes (30 on battery): load, check the journal, re-read what changed, save, free the memory |
| A folder that keeps changing (temp, browser caches) | Re-read after 10, then 20, then at most every 40 minutes of rounds |
| A new or renamed folder | Only that folder is counted |
| The app starts as administrator | Folders that couldn't be read are tried again |
| A drive with no journal (FAT, exFAT, ReFS) | Counted again once a day, or when opened after 15 minutes |

Re-reading a folder lists only that folder. The difference is added to the
folders above it.

## Limits on CPU, disk and memory

- Background work runs in Windows' background mode (lowest CPU, disk and
  memory priority), uses at most **25% of one core**, and waits while the PC's
  CPU is at **65%** or more or **battery saver** is on. While it waits, only
  the journal is noted each round.
- Full speed is used only for a folder the user opened and is waiting for.
- One drive is loaded at a time. Limits: 150,000 records and 8 MB of names,
  **about 17 MB** at the very most. Between rounds nothing is held.
- Links and junctions are never followed. Files only in the cloud count as
  zero and are never downloaded; folders whose list is only in the cloud are
  skipped. Network, removable, USB and memory-card drives are not read in the
  background.

Measured on the owner's laptop (Ryzen 7 7730U, C: with 428,000 folders and 1.24
million files, release build):

| | Time | CPU |
|---|---|---|
| First count of the whole drive, in the background | 4 min 52 s | 24.5% of one core |
| A later round with little changed: load, journal, save | 0.17 s | 0.03 s |
| Opening C: with a saved cache, until the rows show | 0.01 s | 0.02 s |
| Then re-reading what changed | 0.43 s | 0.41 s |
| Naming the folder that grew | 1.0 s | 0.17 s |

72,000 records; 5.9 MB while loaded, 0 between rounds; the file is 3.7 MB.
Repeat it with the `measure_real_cache` test.

## Which folder grew

Ten seconds after a "C: grew by 1.1 GB" alert fires, when late writes are in,
the thread takes the cached sizes as
"before", re-reads only the folders the journal lists since the alert's window
began (and those with a file still being written), and compares. It names up to
three folders, each the deepest one that explains its growth, never both a
folder and its parent. Below the cache's own depth, the files created in the
window show which folder it was. The result is saved with the alert.

- This runs even while the PC is busy, because later the answer would be wrong,
  but still within 25% of one core and for at most 10 seconds. The
  notification waits for it (12 seconds at most). Spikes that follow each other
  share one alert, and their folders are added up (`crates/core/src/episode.rs`).
- The page file has its own line, "Cause", so it is taken out of the folders at
  the top of the drive and of what is not explained.
- What no folder explains is shown as "Not explained", never guessed.
- "Before" can be from the last round, up to 40 minutes earlier for a folder
  that keeps changing. The alert then says so.

## Known limits

- Sizes are file sizes, not space on disk; files with several names (hard
  links, much of `C:\Windows\WinSxS`) count once per name, as before.
- A folder this account can't open shows as such; its size is missing.
- On a drive that isn't NTFS an alert can't name folders this way.
