# Crash reports and usage data

Mecres Resource Monitor sends two kinds of data, and only while the user allows it:

- **Crash reports** to Sentry, so crashes can be found and fixed.
- **Usage events** to PostHog, so we know which screens and settings people use.

Both use small hand-written senders over the operating system's own HTTPS
(WinHTTP on Windows, URLSession on Mac). No Sentry or PostHog SDK is linked,
which keeps the download tiny and memory low.

## When anything is sent

| Situation | Sent? |
|---|---|
| Outside the EU/UK, "Share usage and diagnostic data" on (the default) | Yes |
| EU/UK (OS region or time zone), user picked "Share data" on the first-launch question | Yes |
| EU/UK, user picked "Don't share", or hasn't answered | No |
| User turned the switch off in Settings or the menu | No, from that moment |
| No key built in (see "What the owner supplies") | No, and the app runs normally |

Turning the switch off at once drops every queued event, deletes
`unsent.json` and waiting crash reports, and deletes the random install id. Turning it back on makes a
new id, so the two periods can't be linked.

EU/UK detection reads only the OS region and time zone. No network call.

## Real users only

Everything sent says where it comes from, in Sentry's `environment` and in
PostHog's `environment` and `$internal_or_test_user`:

| Name | What |
|---|---|
| `production` | A released copy on someone's computer |
| `internal` | One of our own devices, marked as below, and every copy that isn't a release (or the Store build) |
| `test` | Sent by a test |

Mark a Windows PC: set the user environment variable `MECRES_INTERNAL` to `1`
and start the app again. Mark a Mac: `defaults write -g MecresInternal -bool true`.
Dashboards should show only `environment = production`.

## What failed

Failures the app can go on without (a file that can't be saved, a request
that's refused) are Sentry log lines, each kind once per run, with fixed words
and Windows' or the server's error number. At most 100 wait; a failed send
waits 1 minute, then 2, 4 ... up to an hour, like the usage events.

## What is never sent

File, folder, drive and app names; window titles; anything typed; user name,
computer name, email, phone, IP-derived location (`$geoip_disable`), and any
personal or financial information. Every usage event passes an allow-list of
event names and property keys, and every text value must be a short
identifier (letters, digits, `.-_,`, at most 40 characters, no run of 6+
digits). Crash messages are scrubbed: paths, emails, URLs and long numbers
are replaced with `<removed>`, and the text is cut to 300 characters.

## Install id

A random 128-bit id (UUID v4 form) kept in `telemetry_id` in the app's data
folder. It is the PostHog `distinct_id`. It is not derived from the machine
or the user. PostHog person profiles are off (`$process_person_profile: false`).

## Usage events

Allowed names (anything else is dropped):
`app_opened, session_ended, screen_viewed, display_mode_chosen,
readout_metrics_picked, refresh_rate_set, alert_switch_changed, alert_shown,
alert_clicked, activity_opened, update_installed, update_failed,
rating_answered, review_link_clicked, feedback_sent, self_usage`

Allowed property keys: `screen, mode, metrics, refresh_secs, alert, enabled,
kind, channel, from_version, to_version, answer, site, self_mem_mb,
self_cpu_pct`

The Activity tabs are the screens `activity_disk`, `activity_memory`,
`activity_cpu` and `activity_network`.

Every event also carries `$lib` (`mecres-rm-windows` / `mecres-rm-mac`),
`$lib_version` (app version), `$os` (`Windows` / `Mac OS X`),
`$os_version`, `$process_person_profile: false`, `$geoip_disable: true`.

Queue: at most 200 events (oldest dropped). Sent in batches
of at most 50, every 60 seconds, and once more when the app quits (waits at
most 2 seconds; skipped while sends are failing, so quitting offline is
instant). A failed send (no answer, 408, 429, 5xx) keeps the batch and waits
1 minute, then 2, 4 ... up to an hour; other 4xx answers drop it. When the
network comes back or the PC wakes, a waiting retry runs within 30 seconds.

### What waits over a restart: `unsent.json`

Events and log lines that couldn't be sent are saved in the app's data folder
when the app quits, and while offline at most every 10 minutes if something
changed. The next start reads the file, deletes it and sends what was in it.
At most 200 events, 100 log lines, 7 days and 256 KB. Everything read back
passes the same allow-list and scrubbing as something new. A file that is
damaged, too big or of another format is deleted; one that can't be deleted
isn't used, so nothing is sent at every start.

```json
{"format":1,"events":[{"name":"app_opened","at":1797757200,"props":{"mode":"widget"}}],"logs":[{"level":"warn","message":"The settings couldn't be saved (code 112)","at":1797757200}]}
```

Wire format: `POST {host}/batch/`, `Content-Type: application/json`:

```json
{"api_key":"phc_...","batch":[{"event":"app_opened","timestamp":"2026-12-20T09:00:00Z","properties":{"distinct_id":"...","mode":"widget","$lib":"mecres-rm-windows","$lib_version":"2026.12.19","$os":"Windows","$os_version":"10.0.22631","$process_person_profile":false,"$geoip_disable":true,"environment":"production","$internal_or_test_user":false}}]}
```

## Feedback and ratings

Feedback is sent because the person pressed Send, and a rating because they
tapped Happy or Angry, so neither depends on the sharing switch. When there is
no answer, or the server says to try later (408, 429, 5xx), it is kept in
`feedback.bin` in the app's data folder and the form says so. It is sent by
itself at the next start, within 30 seconds of the network coming back or the
PC waking, and otherwise after 1 minute, 2, 4 ... up to an hour.

- At most 5, for at most 7 days. When full, a rating without text makes room;
  otherwise the form says it couldn't be sent and keeps the text.
- Deleted once the server accepted it or refused it for good.
- Encrypted for the signed-in Windows user (DPAPI), as it may hold an email
  address. The text is never logged.
- Each carries a `uuid` and the time it was written, so PostHog counts one
  that arrived twice once.

Inside the encryption:

```json
{"format":1,"items":[{"at":1797757200,"app":"2026.12.25","os":"Windows 11 26300","category":"Feature request","message":"...","email":"","feedback_id":"fb-<uuid>","rating":"Happy","rating_id":"rt-<uuid>"}]}
```

`feedback_id` is null once the feedback itself has gone and only its rating is
left.

### Support messages

One support message that got no answer waits in `support-waiting.bin`, encrypted
the same way, and is sent again by itself with the same request id. The relay
recognises a repeated request for 24 hours, so that is only done for 20 hours:
a later one could make a second ticket. After that, or when it is refused, a
notification says so and the text is back in Contact support (kept up to 30
days). A form closed before Send has its text again when it is opened (in
memory, until the app quits). "Clear my support data" deletes all of it.

## Crash reports

A window that stops answering is reported the same way, as kind `hang`
(docs/WATCHDOG.md). On a crash the app writes a small JSON file to `crashes/` in its data
folder (at most 5 kept, older than 30 days deleted) and sends it on the next
launch, then deletes it. Nothing is sent at the moment of the crash. If the
next launch is offline, the files stay and are retried after 5 minutes, then
10, 20 ... up to 6 hours, and within 30 seconds of the network coming back.
A file that can't be read, or is over 16 KB, is deleted, never retried.

- Windows: Rust panics (message + source file and line) and Windows
  exceptions (exception code + address as an offset inside the exe, plus up
  to 32 return addresses as offsets).
- Mac: uncaught Objective-C exceptions (name + reason, scrubbed) and fatal
  signals (signal number + up to 32 return addresses as offsets inside the
  app binary). Swift runtime traps arrive as SIGTRAP/SIGILL.

Crash file:

```json
{"kind":"panic","message":"index out of bounds","location":"app/src/win/panel.rs:120","code":null,"offset":null,"frames":["0x1a2b"],"release":"2026.12.19","os_version":"10.0.22631","at":1797757200}
```

Wire format: `POST https://{dsn_host}/api/{project_id}/envelope/`,
`Content-Type: application/x-sentry-envelope`,
`X-Sentry-Auth: Sentry sentry_version=7, sentry_key={public_key}, sentry_client=mecres-rm/{version}`.
Body (three lines):

```
{"event_id":"<32 hex>","sent_at":"2026-12-20T09:00:00Z"}
{"type":"event"}
{"event_id":"<32 hex>","timestamp":1797757200,"platform":"native","level":"fatal","release":"mecres-resource-monitor-windows@2026.12.19","environment":"production","contexts":{"os":{"name":"Windows","version":"10.0.22631"}},"exception":{"values":[{"type":"panic","value":"index out of bounds","mechanism":{"type":"panic","handled":false}}]},"tags":{"location":"app/src/win/panel.rs:120"},"extra":{"frames":["0x1a2b"]}}
```

`server_name`, `user` and IP are never set. Return addresses are not
symbolicated yet (release builds keep no debug symbols).

## Tests

The sender is tested whole with a server of its own, so nothing leaves the
computer. One more test sends an event, a log line and a crash report to the
real servers, marked `test`. It runs only when asked for, with the keys in the
environment:
`cargo test -p mecres-resource-monitor live_ -- --ignored`.

## What the owner supplies

The keys are not in the code. Builds read them at build time; a build
without them sends nothing.

| GitHub Actions secret (each repo) | What |
|---|---|
| `SENTRY_DSN` | Client key (DSN) of a Sentry project, e.g. `mecres-llc/resource-monitor-windows` |
| `POSTHOG_KEY` | PostHog project API key (starts `phc_`) |
| `POSTHOG_HOST` | Optional, default `https://us.i.posthog.com` (use `https://eu.i.posthog.com` for an EU project) |

### Local builds

A build on your own PC reports too, always as `internal`. It takes the keys
from `%USERPROFILE%\.mecres\resource-monitor-windows.env`, outside the
repository so they can't be committed:

```
SENTRY_DSN=https://...
POSTHOG_KEY=phc_...
POSTHOG_HOST=https://eu.i.posthog.com
```

A release never reads this file, and keys in the environment go before it.
Without either, the build warns and reports nothing. After making the file for
the first time, run `cargo clean -p mecres-resource-monitor` once.

In PostHog, also turn on "Discard client IP data" in the project settings.
