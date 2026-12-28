# Releasing: production and beta

## How auto update works today

- The app checks this repo's GitHub Releases 2 minutes after it starts, then
  once a day (after a failed check: 1 hour, 2, 4 ... up to a day). "Check now"
  in Settings and "Check for updates" in the tray menu check at once.
- It looks only at published releases. Drafts are never seen.
- **Install updates automatically** (on by default): a newer version is
  downloaded, checked (HTTPS from this repo's release downloads only, size,
  that it is a Windows program, SHA-256 against `SHA256SUMS.txt` and
  GitHub's own digest), swapped in next to the running exe, and the app
  restarts. Off: the app says a new version is ready and installs it when
  the user picks Install.
- **Get beta versions** (off by default): pre-releases count too. Off: only
  full releases count. Turning beta off never installs an older version; the
  user stays on the beta until a newer full release comes out.
- While the repo is private, GitHub answers 404 to the app, so no copy can
  update until the repo is public.

## What you do to release

1. Make sure `main` is green. On an up-to-date Windows 11 PC, run
   `scripts/update-windows-process-list.ps1` (it adds new Windows program
   names to the offline list), and commit the change if there is one.
2. Tag the commit and push the tag:
   `git tag v2026.12.21` then `git push origin v2026.12.21`
   (a second build the same day: `v2026.12.21.2`). The version comes from
   the tag, so it must have that form.
3. The Release workflow runs Semgrep (it stops on any high-risk finding),
   the tests, builds the exe with the scan date stamped into About, and
   creates a **draft** release with `mecres.resource.monitor.exe` and
   `SHA256SUMS.txt`. Nobody gets a draft.
4. On GitHub, open Releases, edit the draft, and:
   - **Production:** leave "Set as a pre-release" unticked, Publish. Every
     copy picks it up within a day.
   - **Beta:** tick "Set as a pre-release", Publish. Only copies with "Get
     beta versions" on pick it up.
5. To promote a beta to everyone, tag the same commit with a newer version
   and publish that one as a full release (a pre-release's version can't be
   re-shipped to stable users as the same number).

Optional secrets for crash reports and usage data (Settings > Secrets and
variables > Actions): `SENTRY_DSN`, `POSTHOG_KEY`, `POSTHOG_HOST`. Without
them a release sends nothing.

## Microsoft Store

Set the three `MECRES_*` variables, then run `packaging\build-msix.ps1` with the Partner Center identity and the version. The listing text is in `docs/STORE-LISTING.md`. A Store install turns the app's own updater off.
