# Translating Mecres Resource Monitor

The app: a small, free, open-source system monitor for Windows and Mac. It shows free memory (RAM), CPU, network
speed and disk space, warns when a folder suddenly grows by gigabytes (a "storage spike"), lists the processes
using the most memory/CPU, and has Help and support (support ticket, feedback), About (version, updates, beta),
a first-run welcome, a data-sharing consent window, and display modes (desktop widget, taskbar/menu-bar readout,
screen-edge sidebar). Audience: ordinary home and office users, not engineers.

## The owner's rule (most important)
NO literal translation. Write what a native speaker in that region would naturally say and expect to read in
their own Windows or Mac apps today. Short, clear, friendly, everyday words. If people in that region normally
say the English loanword (e.g. "CPU", "RAM", "Wi-Fi", "app", or in Hindi "मेमोरी", "ऐप"), use it; do not
invent purist or bookish words nobody uses. Follow the conventions of the region (e.g. Brazilian vs European
Portuguese, Latin American vs Spain Spanish, Canadian vs France French, British English spelling for en-GB:
"colour", "licence", "programme" only where British usage really differs; most strings will stay the same).

## Platform terms
Use the names Microsoft (Windows strings) and Apple (Mac strings) use in that language for OS features:
Task Manager, taskbar, notification area, File Explorer, Settings, Start; Finder, menu bar, Activity Monitor,
System Settings, Dock, Login Items. The source references show which file a string comes from.

## Format rules (`python3 scripts/i18n.py check` and Weblate's checks enforce them)
- Each language is one PO file (see WEBLATE.md); every msgid in messages.pot
  needs a translation. UTF-8.
- Placeholders `{0}`, `{1}` ... must all stay (you may reorder them). `{{` and `}}` are literal braces: keep them.
- Plurals (msgid + msgid_plural): give every form your language has, in the order of the file's Plural-Forms
  header (Weblate shows each form with its numbers), e.g. Russian one/few/many, Arabic zero/one/two/few/many/
  other, Japanese one form. Each form keeps `{0}` (Arabic "zero" and "two" may spell the number out).
- A msgctxt is a hint about meaning (e.g. "memory" for "Free" = free memory, not free of charge). Don't
  translate the hint.
- Keep line breaks (\n) where the English has them; keep a trailing \n if the English has one.
- Keep brand names as is: Mecres, Mecres Resource Monitor, Windows, macOS, Mac, GitHub, Semgrep, Sentry,
  PostHog, TrustRadius, Capterra. Keep units' usual local form (French "Go/Mo/Ko/To", Russian "ГБ/МБ/КБ",
  most languages keep "GB/MB/KB", "Mbps"). Keep keyboard shortcuts / symbols like "·", "↑", "↓", "%".
- UI space is tight: buttons, tabs and menu items should be about as short as the English where your language
  allows. Do not add explanations.
- Legal/consent/privacy text: translate faithfully and completely, plain language; do not soften or drop
  anything (a lawyer will review it later).
- Use one consistent term for each concept across all strings (memory, storage spike, process, drive, alert).
