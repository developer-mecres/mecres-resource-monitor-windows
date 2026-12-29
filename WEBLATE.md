# Translating Windows app with Weblate

The app's text is in 120 languages. English is the source. Every other
language is a gettext PO file, `crates/core/i18n/*.po`, made from the template
`crates/core/i18n/messages.pot`. Weblate reads and writes these files directly.

All 119 translations so far are **machine translations**. Each one is marked
`#, fuzzy`, which Weblate shows as **Needs editing**. None of them counts as
final until a reviewer approves it in Weblate.

## Steps for the owner (Claude can't do these)

1. **Sign up** at https://hosted.weblate.org with the developer-mecres GitHub account.
2. **Apply for free hosting** for open source ("Libre" plan) on Hosted Weblate. The repo is public and licensed
   AGPL-3.0-only, which their terms ask for. Applying means accepting Weblate's terms.
3. **Create a project** "Mecres Resource Monitor" once hosting is approved. The Windows and Mac apps are two
   components of that one project, so translation memory and glossary are shared between them.
4. **Let Weblate open pull requests** on this repo: follow Weblate's GitHub instructions (Weblate's GitHub app or
   its SSH key, and a GitHub token for pull requests).
5. Apply the component and review settings below.
6. **Invite the trusted reviewers** and give them review rights, one team per language if needed.

## Component settings

| Setting | Value |
|---|---|
| Component name | Windows app |
| Version control system | GitHub pull request |
| Source code repository | `https://github.com/developer-mecres/mecres-resource-monitor-windows.git` |
| Repository branch | `main` |
| Push branch | `weblate` (Weblate pushes there and opens a pull request to `main`; nothing is merged without you) |
| File format | gettext PO file |
| File mask | `crates/core/i18n/*.po` |
| Monolingual base language file | leave empty (PO files are bilingual) |
| Template for new translations | `crates/core/i18n/messages.pot` |
| Source language | English |
| Language code style | BCP style using hyphen as a separator (keeps `pt-BR`, `zh-Hans`, `sr-Latn`, `es-419`) |
| Translation flags | `python-brace-format` (so Weblate checks that every `{0}`, `{1}` is kept) |
| Translation license | AGPL-3.0-only |

Recommended add-ons:
- **Update PO files to match POT (msgmerge)**: keeps every language file in step with the template.
- **Squash Git commits**: one tidy commit per pull request.

Keep the 120-language list as it is. The apps only know the languages in `scripts/i18n-languages.json`. Adding a
language means a code change there, plus its plural rule.

## Review mode: nothing is final until a reviewer approves it

These settings are in the project's **Settings > Workflow**. The names are from Weblate's documentation of
December 2026; check them on screen.

1. Turn on **Enable reviews**. Translations then go Needs editing > Translated ("Waiting for review") > **Approved**.
   Only users with review rights see the Approve buttons. Ordinary translators can't change approved strings, and
   can only add suggestions to them.
2. For volunteers you don't know yet, turn on **Restrict direct editing** (under the language's custom workflow),
   or set **Automatically accept suggestions** above 0. They can then only add suggestions, and a reviewer or the
   votes decide.
3. **Translation quality filter**, which decides what reaches this repo:
   - **Leave it at the default for now.** The app keeps showing the machine translations until someone improves
     them. They stay marked fuzzy in the files and Needs editing in Weblate.
   - **Only include approved translations** writes only approved strings to the repo. Unapproved strings then show
     in English until approved, which may include today's machine translations. Choose this once enough is
     reviewed.

What the files can and can't show: a PO file records "fuzzy" (not reviewed), but not "approved". Approval lives in
Weblate, and the quality filter is what turns it into what ships. For a build without any unreviewed
(fuzzy) string, build with `MRM_I18N_REVIEWED_ONLY=1`.

## For developers

- After adding or changing text in the code: `python3 scripts/i18n.py extract` updates `messages.pot` and every
  `.po` file (new strings start empty and show in English until translated).
- `python3 scripts/i18n.py check` runs in CI. It fails on a broken translation (lost placeholder, wrong plural
  forms, extra string) and lists untranslated strings. `check --strict` also fails on untranslated strings.
  Run it before a release.
- `python3 scripts/i18n.py overflow` lists short labels whose translation is much wider than the English, to
  check on screen.
- Rules for translators are in `docs/TRANSLATING.md`: natural wording as people in each region speak it, never
  literal, plus placeholders, plurals and platform terms.

