# Stuck work, and how it comes back

Everything slow runs away from the window's thread. A disk or a network
drive that stops answering can hold such a thread forever, so each one is
watched and brought back.

## How it is noticed

`crates/core/src/watchdog.rs` holds the rules, with no Windows calls in it.
A thread says when it starts and stops working and beats after each small
step (one file, one folder, one record). Resting is never stuck. Work without
a beat for longer than the module's limit is. The app checks on every reading.
Sleep doesn't count: one check never adds more than 30 seconds.

## What happens then

1. **After the limit:** Windows is asked to cancel the call the thread waits
   for. It fails, the module skips that file and goes on.
2. **After twice the limit:** the thread is told it was replaced, and a new
   one starts. The old one may come back later; it checks first and then
   changes nothing.
3. A module that hangs again is replaced after 5 minutes at the earliest,
   then 10, 20 ... up to once a day, so old threads can't pile up.

Each step is a Sentry log line with the module's name and nothing else.

| Module | Limit | When it is replaced |
|---|---|---|
| Folder watcher (one per drive) | 60 s | The drive is watched again from now on |
| Folder sizes | 60 s | The scan ends with what it had counted |
| Folder cache | 60 s | The new thread gets the same drives and folder; the old one can't write the file any more |
| Signatures | 120 s | The file it hung on counts as "unknown" and isn't tried again |
| GPU and temperature | 90 s | Read again at the next reading |
| Address names | 120 s | Names still waited for are asked again |
| Support tickets | 90 s | Asked again at the next check |
| Updates | all its time limits together | "The update didn't finish", tried again later |
| Sender for Sentry and PostHog | 300 s | Queued events are lost, except those in `unsent.json`; crash files are kept |
| Feedback sent later | 120 s | Nothing is lost; tried again after the usual wait |
| Support message sent later | 90 s | The same |

Pressing Send for feedback or support, a rating, and opening a ticket, are
single requests that WinHTTP ends by itself.

## Damaged files

Files are written to a temporary file first and then renamed, so a power cut
or a full disk leaves the old one. A file that can't be written is reported
once per run, and the app goes on with what it has in memory.

| File | When it is damaged |
|---|---|
| `settings.json` | Put aside as `settings.bad.json` (one copy). The last good copy, `settings.json.bak`, is used; it is written after each successful save, and nothing is written when nothing changed. Without a good copy the defaults are used with sharing off, as the user's choice isn't known |
| `settings.json`, edited while the app runs | The app keeps the settings it has; the damaged file is put aside at the next save |
| `activity.jsonl` | Only the damaged lines are lost |
| `usage.json` | Starts again |
| `unsent.json`, `feedback.bin` | Deleted |

No `settings.json` at all means a fresh start: the good copy isn't used.
A clock that was set back doesn't hold up what waits to be sent.

## The window

One small thread asks the window for a sign of life every 15 seconds
(`guard.rs`). Silent for a minute: what it waits for is cancelled. Silent for
two: a "hang" report is written for the next start to send, and the app starts
again without opening its window. Within 10 minutes of its start the app only
writes the report, so it can't restart in circles. Waiting for Windows' own
question ("Do you want to allow this app...") doesn't count.

## No deadlocks

No thread holds two locks at once, and no lock is held while a file, the
network or another program is used. The watching itself uses only atomics.
