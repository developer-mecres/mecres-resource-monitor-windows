#!/usr/bin/env python3
"""Mecres Resource Monitor translation tool (same script in the Windows and
Mac repos).

  python3 scripts/i18n.py extract   # source code -> i18n/source.json
  python3 scripts/i18n.py check     # every language file against source.json
  python3 scripts/i18n.py overflow  # report translations much longer than English

Source strings are the English text (gettext style). The extractor finds
every call of the translation functions with string literals:

  Marker for strings kept in tables and translated later by value:
  Rust n_("..") (const fn, returns its argument), Swift N_("..").
  Rust:  tr("..")  trf("..", ..)  trn("one", "other", n)  trn_args("one", "other", n, ..)  tr_ctx("ctx\\u{4}..")
  Swift: L("..")   L("..", args)  LN("one", "other", n)  LN("one", "other", n, args...)  LC("ctx\\u{4}..")

Language files: i18n/<tag>.json, {"English": "translation", "{0} alerts":
{"one": "...", "other": "..."}}. Keys beginning with "_" are notes.
Exit status 1 when check finds a problem.
"""
import json
import os
import re
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
CFG = {
    # repo marker file -> (source dirs, file suffix, i18n dir)
    "Cargo.toml": (["app/src", "crates/core/src"], ".rs", "crates/core/i18n"),
    "Package.swift": (["Sources"], ".swift", "i18n"),
}

REQUIRED = {
    "other": {"ja", "ko", "zh-Hans", "zh-Hant", "th", "vi", "id", "ms"},
    "one few many": {"ru", "uk", "pl"},
    "one few other": {"cs", "sk", "hr", "sr-Latn", "ro"},
    "zero one two few many other": {"ar"},
    "one two other": {"he"},
}


def required(tag):
    for cats, tags in REQUIRED.items():
        if tag in tags:
            return set(cats.split())
    return {"one", "other"}


def cfg():
    for marker, c in CFG.items():
        if os.path.exists(os.path.join(ROOT, marker)):
            return c
    sys.exit("run from a Mecres Resource Monitor repo")


STR = r'"(?:[^"\\\n]|\\.)*"'
RUST_CALLS = [
    ("plain", re.compile(r'\b(?:i18n::)?(tr|tr_ctx|n_)\(\s*(' + STR + r')\s*\)')),
    ("fmt", re.compile(r'\b(?:i18n::)?(trf)\(\s*(' + STR + r')\s*,')),
    ("plural", re.compile(r'\b(?:i18n::)?(trn|trn_args)\(\s*(' + STR + r')\s*,\s*(' + STR + r')\s*,')),
]
SWIFT_CALLS = [
    ("plain", re.compile(r'(?<![\w.])(L|LC|N_)\(\s*(' + STR + r')\s*[,)]')),
    ("plural", re.compile(r'(?<![\w.])(LN)\(\s*(' + STR + r')\s*,\s*(' + STR + r')\s*,')),
]


def unescape(lit, swift):
    s = lit[1:-1]
    out = []
    i = 0
    while i < len(s):
        c = s[i]
        if c != "\\":
            out.append(c)
            i += 1
            continue
        n = s[i + 1]
        if n == "u":
            m = re.match(r"u\{([0-9a-fA-F]+)\}", s[i + 1:])
            out.append(chr(int(m.group(1), 16)))
            i += 1 + len(m.group(0))
            continue
        if n == "(" and swift:
            raise ValueError("interpolation in a translation key: " + lit)
        out.append({"n": "\n", "t": "\t", "r": "\r", "0": "\0", "\\": "\\", '"': '"', "'": "'"}[n])
        i += 2
    return "".join(out)


def extract():
    dirs, suffix, i18n = cfg()
    swift = suffix == ".swift"
    calls = SWIFT_CALLS if swift else RUST_CALLS
    found = {}
    for d in dirs:
        for base, _, files in os.walk(os.path.join(ROOT, d)):
            for f in sorted(files):
                if not f.endswith(suffix):
                    continue
                p = os.path.join(base, f)
                rel = os.path.relpath(p, ROOT)
                text = open(p, encoding="utf-8").read()
                lines = text.split("\n")
                for kind, rx in calls:
                    for m in rx.finditer(text):
                        if m.group(1) == "L" and text[m.end() - 1] not in ",)":
                            continue
                        line = text.count("\n", 0, m.start()) + 1
                        snippet = lines[line - 1].strip()[:160]
                        if kind == "plural":
                            one, key = unescape(m.group(2), swift), unescape(m.group(3), swift)
                            e = found.setdefault(key, {"plural": True, "one": one, "where": []})
                        else:
                            key = unescape(m.group(2), swift)
                            e = found.setdefault(key, {"where": []})
                        e["where"].append(f"{rel}:{line}  {snippet}")
    src = {}
    for k in sorted(found):
        e = found[k]
        e["where"] = e["where"][:4]
        src[k] = e
    os.makedirs(os.path.join(ROOT, i18n), exist_ok=True)
    out = os.path.join(ROOT, i18n, "source.json")
    with open(out, "w", encoding="utf-8") as fh:
        json.dump(src, fh, ensure_ascii=False, indent=1, sort_keys=True)
        fh.write("\n")
    print(f"{len(src)} strings ({sum(1 for e in src.values() if e.get('plural'))} plural) -> {os.path.relpath(out, ROOT)}")


PH = re.compile(r"(?<!\{)\{(\d+)\}(?!\})")


def placeholders(s):
    return sorted(set(int(x) for x in PH.findall(s.replace("{{", "").replace("}}", ""))))


def check_lang(tag, src, data):
    problems = []
    for k, e in src.items():
        if k not in data:
            problems.append(f"missing: {k!r}")
            continue
        v = data[k]
        want = placeholders(k)
        if e.get("plural"):
            if not isinstance(v, dict):
                problems.append(f"needs plural forms: {k!r}")
                continue
            need = required(tag)
            have = set(v)
            if need - have:
                problems.append(f"plural forms missing {sorted(need - have)}: {k!r}")
            if have - need - {"other", "many", "zero", "two", "few", "one"}:
                problems.append(f"unknown plural forms {sorted(have - need)}: {k!r}")
            for cat, form in v.items():
                if not isinstance(form, str) or not form.strip():
                    problems.append(f"empty {cat} form: {k!r}")
                    continue
                got = placeholders(form)
                extra = [p for p in got if p not in want]
                lost = [p for p in want if p not in got and not (p == 0 and cat in ("zero", "two"))]
                if extra or lost:
                    problems.append(f"{cat} placeholders {got} != {want}: {k!r}")
        else:
            if not isinstance(v, str) or not v.strip():
                problems.append(f"empty or wrong type: {k!r}")
                continue
            if placeholders(v) != want:
                problems.append(f"placeholders {placeholders(v)} != {want}: {k!r} -> {v!r}")
            if k.endswith("\n") != v.endswith("\n"):
                problems.append(f"trailing newline differs: {k!r}")
    for k in data:
        if not k.startswith("_") and k not in src:
            problems.append(f"extra key (not in source): {k!r}")
    return problems


def languages():
    p = os.path.join(os.path.dirname(os.path.abspath(__file__)), "i18n-languages.json")
    return [row[0] for row in json.load(open(p, encoding="utf-8"))]


def check():
    _, _, i18n = cfg()
    d = os.path.join(ROOT, i18n)
    src = json.load(open(os.path.join(d, "source.json"), encoding="utf-8"))
    bad = 0
    for tag in languages()[1:]:
        p = os.path.join(d, f"{tag}.json")
        if not os.path.exists(p):
            print(f"{tag}: file missing")
            bad += 1
            continue
        probs = check_lang(tag, src, json.load(open(p, encoding="utf-8")))
        for x in probs[:20]:
            print(f"{tag}: {x}")
        if len(probs) > 20:
            print(f"{tag}: ... {len(probs) - 20} more")
        bad += len(probs)
    print(f"{len(src)} strings x {len(languages()) - 1} languages: {bad} problems")
    sys.exit(1 if bad else 0)


WIDE = {"ja", "ko", "zh-Hans", "zh-Hant"}


def overflow():
    """Short labels (buttons, tabs, menu items) whose translation is much
    wider than the English. East Asian characters count double."""
    _, _, i18n = cfg()
    d = os.path.join(ROOT, i18n)
    src = json.load(open(os.path.join(d, "source.json"), encoding="utf-8"))
    rows = []
    for tag in languages()[1:]:
        p = os.path.join(d, f"{tag}.json")
        if not os.path.exists(p):
            continue
        data = json.load(open(p, encoding="utf-8"))
        for k, e in src.items():
            if e.get("plural") or len(k) > 24 or k not in data or not isinstance(data[k], str):
                continue
            w = len(data[k]) * (2 if tag in WIDE else 1)
            if w > max(len(k) * 2, len(k) + 10):
                rows.append((w / max(len(k), 1), tag, k, data[k]))
    rows.sort(reverse=True)
    for r, tag, k, v in rows[:300]:
        print(f"{r:4.1f}x  {tag:8} {k!r} -> {v!r}")
    print(f"{len(rows)} short labels more than twice as wide as English")


if __name__ == "__main__":
    {"extract": extract, "check": check, "overflow": overflow}.get(
        sys.argv[1] if len(sys.argv) > 1 else "", lambda: sys.exit(__doc__))()
