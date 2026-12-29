#!/usr/bin/env python3
"""Mecres Resource Monitor translation tool (the same script in the Windows
and Mac repos). Translations are gettext PO files, one per language, with
English as the source; Weblate reads and writes them (see WEBLATE.md).

  python3 scripts/i18n.py extract        # code -> messages.pot; every <tag>.po brought in line with it
  python3 scripts/i18n.py check          # every <tag>.po against messages.pot; exit 1 on a broken entry
  python3 scripts/i18n.py check --strict # the same, and untranslated strings count as problems too
  python3 scripts/i18n.py overflow       # short labels whose translation is much wider than the English
  python3 scripts/i18n.py json OUTDIR    # each <tag>.po -> OUTDIR/<tag>.json (the Mac app's runtime format);
                                         # MRM_I18N_REVIEWED_ONLY=1 leaves out fuzzy (unreviewed) ones
  python3 scripts/i18n.py import DIR     # DIR/<tag>.json (key -> translation) -> <tag>.po, marked fuzzy
  python3 scripts/i18n.py plural-table   # plural category of 0..200 per language, for the app tests

Source strings are the English text (gettext style). The extractor finds
every call of the translation functions with string literals:

  Rust:  tr("..")  trf("..", ..)  trn("one", "other", n)  trn_args("one", "other", n, ..)  tr_ctx("ctx\\u{4}..")  n_("..")
  Swift: L("..")   L("..", args)  LN("one", "other", n)  LN("one", "other", n, args...)  LC("ctx\\u{4}..")  N_("..")

n_ / N_ mark strings kept in tables; the app shows them with tr(value) / L(value).

In the PO files a context key "ctx\\u{4}text" is msgctxt "ctx" + msgid "text";
a plural is msgid (English one) + msgid_plural (English other, the app's key),
with msgstr[i] in the order of the language's categories (see PLURALS).
"#, fuzzy" marks a translation nobody has reviewed yet; the machine
translations start that way. The apps still show fuzzy strings (the
alternative is English); empty strings fall back to English.
"""
import json
import os
import re
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
CFG = {
    # repo marker file -> (source dirs, file suffix, i18n dir)
    "Cargo.toml": (["app/src", "crates/core/src"], ".rs", "crates/core/i18n"),
    "Package.swift": (["Sources"], ".swift", "i18n"),
}

# Plural rules for whole numbers (CLDR 46 cardinal), by the rule names in
# i18n-languages.json: (categories in msgstr[] order, gettext formula).
PLURALS = {
    "one1": ("one other", "(n != 1)"),
    "one01": ("one other", "(n > 1)"),
    "other": ("other", "0"),
    "ru": ("one few many", "(n%10==1 && n%100!=11 ? 0 : n%10>=2 && n%10<=4 && (n%100<12 || n%100>14) ? 1 : 2)"),
    "pl": ("one few many", "(n==1 ? 0 : n%10>=2 && n%10<=4 && (n%100<12 || n%100>14) ? 1 : 2)"),
    "cs": ("one few other", "(n==1 ? 0 : (n>=2 && n<=4) ? 1 : 2)"),
    "bcs": ("one few other", "(n%10==1 && n%100!=11 ? 0 : n%10>=2 && n%10<=4 && (n%100<12 || n%100>14) ? 1 : 2)"),
    "ro": ("one few other", "(n==1 ? 0 : (n==0 || (n%100>=1 && n%100<=19)) ? 1 : 2)"),
    "ar": ("zero one two few many other",
           "(n==0 ? 0 : n==1 ? 1 : n==2 ? 2 : n%100>=3 && n%100<=10 ? 3 : n%100>=11 ? 4 : 5)"),
    "he": ("one two other", "(n==1 ? 0 : n==2 ? 1 : 2)"),
    "fil": ("one other", "(n>3 && (n%10==4 || n%10==6 || n%10==9))"),
    "lv": ("zero one other", "(n%10==0 || (n%100>=11 && n%100<=19) ? 0 : n%10==1 && n%100!=11 ? 1 : 2)"),
    "lt": ("one few other",
           "(n%10==1 && (n%100<11 || n%100>19) ? 0 : n%10>=2 && (n%100<11 || n%100>19) ? 1 : 2)"),
    "sl": ("one two few other", "(n%100==1 ? 0 : n%100==2 ? 1 : n%100==3 || n%100==4 ? 2 : 3)"),
    "mk": ("one other", "(n%10==1 && n%100!=11 ? 0 : 1)"),
    "ga": ("one two few many other", "(n==1 ? 0 : n==2 ? 1 : n>=3 && n<=6 ? 2 : n>=7 && n<=10 ? 3 : 4)"),
    "cy": ("zero one two few many other", "(n==0 ? 0 : n==1 ? 1 : n==2 ? 2 : n==3 ? 3 : n==6 ? 4 : 5)"),
    "mt": ("one two few many other",
           "(n==1 ? 0 : n==2 ? 1 : n==0 || (n%100>=3 && n%100<=10) ? 2 : n%100>=11 && n%100<=19 ? 3 : 4)"),
    "gd": ("one two few other",
           "(n==1 || n==11 ? 0 : n==2 || n==12 ? 1 : (n>=3 && n<=10) || (n>=13 && n<=19) ? 2 : 3)"),
    "br": ("one two few many other",
           "(n%10==1 && n%100!=11 && n%100!=71 && n%100!=91 ? 0 : "
           "n%10==2 && n%100!=12 && n%100!=72 && n%100!=92 ? 1 : "
           "(n%10==3 || n%10==4 || n%10==9) && (n%100<10 || n%100>19) && (n%100<70 || n%100>79) && (n%100<90 || n%100>99) ? 2 : "
           "n!=0 && n%1000000==0 ? 3 : 4)"),
}


def cfg():
    for marker, c in CFG.items():
        if os.path.exists(os.path.join(ROOT, marker)):
            return c
    sys.exit("run from a Mecres Resource Monitor repo")


def languages():
    """[(tag, english, native, rtl, rule, decimal separator)], English first."""
    return [tuple(r) for r in json.load(open(os.path.join(HERE, "i18n-languages.json"), encoding="utf-8"))]


def rule_of(tag):
    return {l[0]: l[4] for l in languages()}[tag]


def categories(tag):
    return PLURALS[rule_of(tag)][0].split()


# A small evaluator for gettext plural formulas (C syntax), so the formula
# written into each PO header is the one the tests check against the apps.
_TOK = re.compile(r"\s*(\d+|n|&&|\|\||==|!=|<=|>=|[<>%?:()!])")


def c_eval(expr, n):
    toks = _TOK.findall(expr)
    if "".join(toks) != re.sub(r"\s+", "", expr):
        raise ValueError(f"cannot read formula {expr!r}")
    pos = 0

    def peek():
        return toks[pos] if pos < len(toks) else None

    def take(t=None):
        nonlocal pos
        tok = toks[pos]
        if t is not None and tok != t:
            raise ValueError(f"expected {t} in {expr!r}")
        pos += 1
        return tok

    def ternary():
        c = orr()
        if peek() == "?":
            take("?")
            a = ternary()
            take(":")
            b = ternary()
            return a if c else b
        return c

    def orr():
        v = andd()
        while peek() == "||":
            take()
            r = andd()
            v = int(bool(v) or bool(r))
        return v

    def andd():
        v = eq()
        while peek() == "&&":
            take()
            r = eq()
            v = int(bool(v) and bool(r))
        return v

    def eq():
        v = rel()
        while peek() in ("==", "!="):
            op = take()
            r = rel()
            v = int(v == r) if op == "==" else int(v != r)
        return v

    def rel():
        v = mod()
        while peek() in ("<", ">", "<=", ">="):
            op = take()
            r = mod()
            v = int({"<": v < r, ">": v > r, "<=": v <= r, ">=": v >= r}[op])
        return v

    def mod():
        v = unary()
        while peek() == "%":
            take()
            v = v % unary()
        return v

    def unary():
        if peek() == "!":
            take()
            return int(not unary())
        if peek() == "(":
            take("(")
            v = ternary()
            take(")")
            return v
        t = take()
        return n if t == "n" else int(t)

    v = ternary()
    if pos != len(toks):
        raise ValueError(f"left over in {expr!r}")
    return int(v)


def category_of(tag, n):
    cats, formula = PLURALS[rule_of(tag)]
    return cats.split()[c_eval(formula, n)]


# ---------------------------------------------------------------- extraction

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


def scan():
    """{key: {"one": English singular or None, "where": [file:line]}} from the code."""
    dirs, suffix, _ = cfg()
    swift = suffix == ".swift"
    calls = SWIFT_CALLS if swift else RUST_CALLS
    found = {}
    for d in dirs:
        for base, subdirs, files in os.walk(os.path.join(ROOT, d)):
            subdirs.sort()
            for f in sorted(files):
                if not f.endswith(suffix):
                    continue
                p = os.path.join(base, f)
                rel = os.path.relpath(p, ROOT).replace(os.sep, "/")
                text = open(p, encoding="utf-8").read()
                for kind, rx in calls:
                    for m in rx.finditer(text):
                        line = text.count("\n", 0, m.start()) + 1
                        if kind == "plural":
                            one, key = unescape(m.group(2), swift), unescape(m.group(3), swift)
                            e = found.setdefault(key, {"one": None, "where": []})
                            e["one"] = e["one"] or one
                        else:
                            key = unescape(m.group(2), swift)
                            e = found.setdefault(key, {"one": None, "where": []})
                        if len(e["where"]) < 4:
                            e["where"].append(f"{rel}:{line}")
    return found


# ---------------------------------------------------------------- PO files

def po_quote(s):
    s = s.replace("\\", "\\\\").replace('"', '\\"').replace("\t", "\\t").replace("\r", "\\r")
    if "\n" in s[:-1]:
        parts = s.split("\n")
        lines = [p + "\\n" for p in parts[:-1]] + ([parts[-1]] if parts[-1] else [])
        return '""\n' + "\n".join(f'"{l}"' for l in lines)
    return '"' + s.replace("\n", "\\n") + '"'


def po_unquote(chunks):
    s = "".join(chunks)
    out = []
    i = 0
    while i < len(s):
        c = s[i]
        if c == "\\" and i + 1 < len(s):
            out.append({"n": "\n", "t": "\t", "r": "\r", "\\": "\\", '"': '"'}.get(s[i + 1], s[i + 1]))
            i += 2
        else:
            out.append(c)
            i += 1
    return "".join(out)


def split_key(key):
    if "\u0004" in key:
        return tuple(key.split("\u0004", 1))
    return None, key


def read_po(path):
    """(header text, [{ctx, id, plural, str (text or [forms]), fuzzy, refs, comments}])."""
    entries = []
    header = None
    cur = None
    field = None

    def finish():
        nonlocal cur, header
        if cur is None or "msgid" not in cur:
            cur = None
            return
        e = {"ctx": po_unquote(cur["msgctxt"]) if "msgctxt" in cur else None,
             "id": po_unquote(cur["msgid"]),
             "plural": po_unquote(cur["msgid_plural"]) if "msgid_plural" in cur else None,
             "fuzzy": cur["fuzzy"], "refs": cur["refs"], "comments": cur["comments"]}
        if e["plural"] is not None:
            e["str"] = [po_unquote(cur[k]) for k in sorted(k for k in cur if isinstance(k, int))]
        else:
            e["str"] = po_unquote(cur.get("msgstr", []))
        if e["id"] == "" and e["ctx"] is None:
            header = e["str"]
        else:
            entries.append(e)
        cur = None

    for raw in open(path, encoding="utf-8").read().split("\n"):
        line = raw.strip()
        if not line:
            finish()
            continue
        if line.startswith("#~"):
            continue
        if cur is None:
            cur = {"fuzzy": False, "refs": [], "comments": []}
        if line.startswith("#,"):
            cur["fuzzy"] = "fuzzy" in [x.strip() for x in line[2:].split(",")]
        elif line.startswith("#:"):
            cur["refs"] += line[2:].split()
        elif line.startswith("#"):
            cur["comments"].append(line)
        elif line.startswith('"'):
            cur[field].append(line[1:-1])
        else:
            m = re.match(r'(msgctxt|msgid_plural|msgid|msgstr(?:\[(\d+)\])?)\s+"(.*)"$', line)
            if not m:
                raise ValueError(f"{path}: cannot read line {raw!r}")
            field = int(m.group(2)) if m.group(2) is not None else m.group(1)
            cur[field] = [m.group(3)]
    finish()
    return header, entries


def entry_key(e):
    k = e["plural"] if e["plural"] is not None else e["id"]
    return (e["ctx"] + "\u0004" + k) if e["ctx"] is not None else k


def po_header(tag, lang_name):
    if tag is None:
        lang, forms = "", "nplurals=2; plural=(n != 1);"
    else:
        cats, formula = PLURALS[rule_of(tag)]
        lang, forms = tag, f"nplurals={len(cats.split())}; plural={formula};"
    lines = [
        "Project-Id-Version: Mecres Resource Monitor",
        "MIME-Version: 1.0",
        "Content-Type: text/plain; charset=UTF-8",
        "Content-Transfer-Encoding: 8bit",
        f"Language: {lang}",
        f"Plural-Forms: {forms}",
    ]
    if lang_name:
        lines.append(f"X-Language-Name: {lang_name}")
    return "".join(l + "\n" for l in lines)


def write_po(path, header, entries):
    out = ['msgid ""', "msgstr " + po_quote(header), ""]
    for e in entries:
        out += e.get("comments", [])
        if e.get("refs"):
            out.append("#: " + " ".join(e["refs"]))
        if e.get("fuzzy"):
            out.append("#, fuzzy")
        if e["ctx"] is not None:
            out.append("msgctxt " + po_quote(e["ctx"]))
        out.append("msgid " + po_quote(e["id"]))
        if e["plural"] is not None:
            out.append("msgid_plural " + po_quote(e["plural"]))
            for i, s in enumerate(e["str"]):
                out.append(f"msgstr[{i}] " + po_quote(s))
        else:
            out.append("msgstr " + po_quote(e["str"]))
        out.append("")
    with open(path, "w", encoding="utf-8", newline="\n") as fh:
        fh.write("\n".join(out))


def pot_entries(found):
    entries = []
    for key in sorted(found):
        f = found[key]
        ctx, msg = split_key(key)
        if f["one"] is not None:
            entries.append({"ctx": ctx, "id": split_key(f["one"])[1], "plural": msg, "str": ["", ""], "refs": f["where"]})
        else:
            entries.append({"ctx": ctx, "id": msg, "plural": None, "str": "", "refs": f["where"]})
    return entries


def i18n_dir():
    return os.path.join(ROOT, cfg()[2])


def extract():
    d = i18n_dir()
    os.makedirs(d, exist_ok=True)
    pot = pot_entries(scan())
    write_po(os.path.join(d, "messages.pot"), po_header(None, None), pot)
    print(f"{len(pot)} strings ({sum(1 for e in pot if e['plural'] is not None)} plural) -> messages.pot")
    # Every language file in line: new strings empty, removed ones dropped.
    for tag, english, *_ in languages()[1:]:
        p = os.path.join(d, f"{tag}.po")
        old = {}
        if os.path.exists(p):
            old = {entry_key(e): e for e in read_po(p)[1]}
        n = len(categories(tag))
        entries = []
        for e in pot:
            o = old.get(entry_key(e))
            ne = dict(e)
            if e["plural"] is not None:
                ne["str"] = o["str"] if o and isinstance(o["str"], list) and len(o["str"]) == n else [""] * n
            else:
                ne["str"] = o["str"] if o and isinstance(o["str"], str) else ""
            ne["fuzzy"] = bool(o and o["fuzzy"])
            ne["comments"] = (o or {}).get("comments", [])
            entries.append(ne)
        write_po(p, po_header(tag, english), entries)


PH = re.compile(r"\{(\d+)\}")


def placeholders(s):
    return sorted(set(int(x) for x in PH.findall(s.replace("{{", "").replace("}}", ""))))


def check_entries(tag, pot, entries, strict=True):
    problems = []
    untranslated = 0
    cats = categories(tag)
    have = {entry_key(e): e for e in entries}
    pot_keys = set()
    for p in pot:
        k = entry_key(p)
        pot_keys.add(k)
        e = have.get(k)
        if e is None:
            problems.append(f"missing: {k!r}")
            continue
        want = placeholders(p["plural"] if p["plural"] is not None else p["id"])
        if p["plural"] is not None:
            if not isinstance(e["str"], list) or len(e["str"]) != len(cats):
                problems.append(f"needs {len(cats)} plural forms ({' '.join(cats)}): {k!r}")
                continue
            if not any(f.strip() for f in e["str"]):
                untranslated += 1
                if strict:
                    problems.append(f"untranslated: {k!r}")
                continue
            for cat, form in zip(cats, e["str"]):
                if not form.strip():
                    problems.append(f"untranslated {cat} form (the others are translated): {k!r}")
                    continue
                got = placeholders(form)
                extra = [x for x in got if x not in want]
                lost = [x for x in want if x not in got and not (x == 0 and cat in ("zero", "two"))]
                if extra or lost:
                    problems.append(f"{cat} placeholders {got} != {want}: {k!r} -> {form!r}")
        else:
            if not isinstance(e["str"], str):
                problems.append(f"should be one text, not plural forms: {k!r}")
                continue
            if not e["str"].strip():
                untranslated += 1
                if strict:
                    problems.append(f"untranslated: {k!r}")
                continue
            if placeholders(e["str"]) != want:
                problems.append(f"placeholders {placeholders(e['str'])} != {want}: {k!r} -> {e['str']!r}")
            if p["id"].endswith("\n") != e["str"].endswith("\n"):
                problems.append(f"trailing newline differs: {k!r}")
    for k in have:
        if k not in pot_keys:
            problems.append(f"extra string (not in messages.pot): {k!r}")
    return problems, untranslated


def check(strict=False):
    d = i18n_dir()
    _, pot = read_po(os.path.join(d, "messages.pot"))
    code = set(scan())
    if {entry_key(e) for e in pot} != code:
        print("messages.pot is out of date: run python3 scripts/i18n.py extract")
        sys.exit(1)
    bad = 0
    fuzzy = 0
    missing = 0
    for tag, *_ in languages()[1:]:
        p = os.path.join(d, f"{tag}.po")
        if not os.path.exists(p):
            print(f"{tag}: {tag}.po missing")
            bad += 1
            continue
        header, entries = read_po(p)
        if f"plural={PLURALS[rule_of(tag)][1]};" not in (header or ""):
            print(f"{tag}: Plural-Forms header differs from the apps' rule ({rule_of(tag)})")
            bad += 1
        probs, untranslated = check_entries(tag, pot, entries, strict)
        missing += untranslated
        if untranslated and not strict:
            print(f"{tag}: {untranslated} strings not translated yet (English is shown)")
        for x in probs[:20]:
            print(f"{tag}: {x}")
        if len(probs) > 20:
            print(f"{tag}: ... {len(probs) - 20} more")
        bad += len(probs)
        fuzzy += sum(1 for e in entries if e["fuzzy"])
    print(f"{len(pot)} strings x {len(languages()) - 1} languages: {bad} problems; "
          f"{missing} not translated; {fuzzy} translations not reviewed yet (fuzzy)")
    sys.exit(1 if bad else 0)


def catalog(tag, reviewed_only=False):
    """The app's runtime map for one language: key -> text, or {category: text}."""
    cats = categories(tag)
    out = {}
    for e in read_po(os.path.join(i18n_dir(), f"{tag}.po"))[1]:
        if reviewed_only and e["fuzzy"]:
            continue
        k = entry_key(e)
        if e["plural"] is not None:
            if isinstance(e["str"], list) and len(e["str"]) == len(cats) and all(s.strip() for s in e["str"]):
                out[k] = dict(zip(cats, e["str"]))
        elif e["str"].strip():
            out[k] = e["str"]
    return out


def to_json(outdir):
    """Also writes OUTDIR/_source.json, {key: {"plural": bool}}, for the Mac tests."""
    os.makedirs(outdir, exist_ok=True)
    _, pot = read_po(os.path.join(i18n_dir(), "messages.pot"))
    with open(os.path.join(outdir, "_source.json"), "w", encoding="utf-8") as fh:
        json.dump({entry_key(e): {"plural": e["plural"] is not None} for e in pot}, fh, ensure_ascii=False, sort_keys=True)
    n = 0
    for tag, *_ in languages()[1:]:
        if os.path.exists(os.path.join(i18n_dir(), f"{tag}.po")):
            with open(os.path.join(outdir, f"{tag}.json"), "w", encoding="utf-8") as fh:
                json.dump(catalog(tag, os.environ.get("MRM_I18N_REVIEWED_ONLY") == "1"), fh,
                          ensure_ascii=False, separators=(",", ":"), sort_keys=True)
            n += 1
    print(f"{n} languages -> {outdir}")


def import_dir(src):
    """Machine translations (key -> text or {category: text}) -> <tag>.po, fuzzy."""
    d = i18n_dir()
    _, pot = read_po(os.path.join(d, "messages.pot"))
    note = "#. Machine translation: needs review by a native speaker"
    for tag, english, *_ in languages()[1:]:
        p = os.path.join(src, f"{tag}.json")
        if not os.path.exists(p):
            continue
        tr = json.load(open(p, encoding="utf-8"))
        cats = categories(tag)
        entries = []
        for e in pot:
            v = tr.get(entry_key(e))
            ne = dict(e, comments=[], fuzzy=False)
            if e["plural"] is not None:
                if isinstance(v, str):
                    v = {c: v for c in cats}
                ne["str"] = [v.get(c, "") for c in cats] if isinstance(v, dict) else [""] * len(cats)
            else:
                if isinstance(v, dict):
                    v = next((v[c] for c in ("other", "many", "few") if c in v), list(v.values())[-1])
                ne["str"] = v or ""
            if v:
                ne["fuzzy"] = True
                ne["comments"] = [note]
            entries.append(ne)
        write_po(os.path.join(d, f"{tag}.po"), po_header(tag, english), entries)
    print("imported")


WIDE = {"ja", "ko", "zh-Hans", "zh-Hant"}


def overflow():
    rows = []
    for tag, *_ in languages()[1:]:
        if not os.path.exists(os.path.join(i18n_dir(), f"{tag}.po")):
            continue
        for k, v in catalog(tag).items():
            src = split_key(k)[1]
            if not isinstance(v, str) or len(src) > 24:
                continue
            w = len(v) * (2 if tag in WIDE else 1)
            if w > max(len(src) * 2, len(src) + 10):
                rows.append((w / max(len(src), 1), tag, src, v))
    rows.sort(reverse=True)
    for r, tag, k, v in rows[:300]:
        print(f"{r:4.1f}x  {tag:8} {k!r} -> {v!r}")
    print(f"{len(rows)} short labels more than twice as wide as the English")


def plural_table():
    """{tag: "ozto..."}: the category initial (z o t f m, x for other) of n = 0..200."""
    init = {"zero": "z", "one": "o", "two": "t", "few": "f", "many": "m", "other": "x"}
    print(json.dumps({tag: "".join(init[category_of(tag, n)] for n in range(201)) for tag, *_ in languages()},
                     indent=0, sort_keys=True))


if __name__ == "__main__":
    cmd = sys.argv[1] if len(sys.argv) > 1 else ""
    if cmd == "extract":
        extract()
    elif cmd == "check":
        check(strict="--strict" in sys.argv[2:])
    elif cmd == "overflow":
        overflow()
    elif cmd == "json" and len(sys.argv) == 3:
        to_json(sys.argv[2])
    elif cmd == "import" and len(sys.argv) == 3:
        import_dir(sys.argv[2])
    elif cmd == "plural-table":
        plural_table()
    else:
        sys.exit(__doc__)
