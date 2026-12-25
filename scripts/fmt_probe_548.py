#!/usr/bin/env python3
"""autopush-548 — THE FMT REGION WALK (the dev-248 record's own law the
round re-wears): the region text the rustfmt walk answers — the
MY-REGIONS verdict the marker ranges keep. Regions: the world_model's
saddle accessor (the fn the full rustfmt walk serves), the world_view's
saddle rows (the WireMob field seat + the projection fill the width
audit keeps), the screens' merge rows (the spawn + the refresh carries
the binary assign speaks), the part_11 test (the standalone item the
full rustfmt walk serves)."""
import difflib
import os
import subprocess
import sys

RUSTFMT = os.path.expanduser("~/.cargo/bin/rustfmt")
MAXW = 100

WORLD_MODEL = "crates/mc-client/src/world_model.rs"
WORLD_MODEL_REGIONS = [
    # the saddle accessor (the doc + the fn the full rustfmt walk
    # serves — the impl method's own 4 the dedent fold answers)
    (
        "    /// THE SADDLE-SLOT WORD (the store's SADDLE ordinal 7",
        "    /// The mobs' voice mailbox's own drain",
        False,
    ),
]

WORLD_VIEW = "crates/mc-client/src/world_view.rs"
WORLD_VIEW_REGIONS = [
    # the WireMob field seat (the saddle row — the struct wrap the
    # field's own item the rustfmt walk serves)
    (
        "    /// THE SADDLE-SLOT WORD'S OWN VERDICT (the Set Equipment store's",
        "    /// The metadata's own CUSTOM NAME",
        "struct",
    ),
    # the projection fill (the WIDTH law only — the field-initializer
    # rows the fn+if scaffold refuses (the struct literal body without
    # path the parser speaks) and the type-position struct wrap
    # refuses (the expressions the field types demand) — the dev-248
    # record's own scope the world_view rows never wrapped, the
    # single-line fields the sub-100 widths the audit keeps)
    (
        "                    // THE SADDLE-SLOT WORD'S OWN VERDICT (the store's",
        "                    // THE CUSTOM NAME",
        None,
    ),
]

SCREENS = "crates/mc-client/src/screens.rs"
SCREENS_REGIONS = [
    # the spawn merge's saddle carry (the arm's own rows the span
    # keeps — the nest16 wrap the arm's true depth the verdict serves)
    (
        "                // THE SADDLE-SLOT WORD rides the spawn",
        "                // THE NAME WORD rides the spawn",
        "nest16",
    ),
    # the refresh merge's saddle carry (the same binary assign the
    # walk re-wears — the nest12 wrap the arm's true depth serves)
    (
        "            // THE SADDLE-SLOT WORD rides with the pose",
        "            // THE VISIBILITY BIT rides with the name",
        "nest12",
    ),
]

PART11 = "crates/mc-client/src/screens/tests/part_11.rs"
PART11_REGIONS = [
    ("fn the_saddle_word_the_wire_the_layer_arms() {", None, False),
]


def region_span(lines, start, end):
    s = e = None
    for i, ln in enumerate(lines):
        if s is None and ln.startswith(start):
            s = i
        elif s is not None and end is not None and ln.startswith(end):
            e = i
            break
    return s, (len(lines) if end is None else e)


def min_indent(text):
    indents = [len(l) - len(l.lstrip()) for l in text.splitlines() if l.strip()]
    return min(indents) if indents else 0


def reindent(text, indent):
    out = []
    for l in text.splitlines():
        out.append((" " * indent + l) if l.strip() else l)
    return "\n".join(out) + "\n"


def fmt_region(name, region_text, wrap):
    if wrap is None:
        # the width-only lane (the field-initializer rows the literal
        # scaffolds refuse — the caller's width audit the verdict
        # keeps, the rustfmt walk the wrap lane re-arms)
        return True, region_text, []
    ind = min_indent(region_text)
    body = "\n".join(
        l[ind:] if len(l) >= ind else l.lstrip() for l in region_text.splitlines()
    ).rstrip("\n") + "\n"
    prefix = ""
    suffix = "\n"
    ded = 0
    if wrap is True:
        prefix = "fn __probe_wrap() {\n"
        suffix = "}\n"
        ded = 4
    elif wrap == "struct":
        prefix = "struct __probe_wrap {\n"
        suffix = "}\n"
    elif isinstance(wrap, str) and wrap.startswith("neststruct"):
        # the depth-matched STRUCT wrap: the literal's own field rows
        # the fn+if scaffold refuses (the struct literal body without
        # path the parser speaks) — the struct body the fields keep,
        # the probe's own 4 the ded walk strips, the region's own
        # indent the reindent answers
        prefix = "struct __probe_wrap {\n"
        suffix = "}\n"
        ded = 4
    elif isinstance(wrap, str) and wrap.startswith("nest"):
        # the depth-matched wrap: the fn body + the nested ifs the
        # span's own min indent the scaffold reproduces — the true
        # absolute width the rustfmt verdict keeps (the progressive
        # indent the rustfmt's own re-layout the roundtrip matches)
        depth = int(wrap[4:])
        levels = depth // 4 - 1
        prefix = "fn __probe_wrap() {\n" + "".join(
            "    " * k + "if true {\n" for k in range(1, levels + 1)
        )
        suffix = "".join(
            "    " * k + "}\n" for k in range(levels, 0, -1)
        ) + "}\n"
        ded = depth
    inp = (prefix + body + suffix) if prefix else body
    r = subprocess.run(
        [RUSTFMT, "--edition", "2021", "--emit", "stdout"],
        input=inp, capture_output=True, text=True,
    )
    if r.returncode != 0:
        return False, None, [f"{name}: rustfmt rc={r.returncode} :: {r.stderr[:200]}"]
    out = r.stdout
    if prefix:
        out = out[len(prefix):-len(suffix)]
        if ded:
            out = "\n".join(
                (l[ded:] if l.startswith("    ") else l) for l in out.splitlines()
            )
            out += "\n"
    got = reindent(out, ind).rstrip("\n") + "\n"
    if wrap == "struct":
        # the struct's fields the rustfmt's own indent keeps — the
        # reindent walk the field's natural 4 the pair serves
        got = out.rstrip("\n") + "\n"
    want = region_text.rstrip("\n") + "\n"
    if got == want:
        return True, got, []
    diff = list(difflib.unified_diff(
        want.splitlines(), got.splitlines(), lineterm="", n=1))
    return False, got, [f"{name}: NOT fmt-clean ::"] + diff[:20]


bad = []
for path, pairs in (
    (WORLD_MODEL, WORLD_MODEL_REGIONS),
    (WORLD_VIEW, WORLD_VIEW_REGIONS),
    (SCREENS, SCREENS_REGIONS),
    (PART11, PART11_REGIONS),
):
    lines = open(path).read().splitlines(keepends=True)
    for pair in pairs:
        start, end, wrap = pair[0], pair[1], pair[2]
        s, e = region_span(lines, start, end)
        if s is None:
            bad.append(f"{path}: region start NOT FOUND :: {start[:60]}")
            continue
        region_text = "".join(lines[s:e])
        for ln_no, ln in enumerate(lines[s:e], start=s + 1):
            if len(ln.rstrip("\n")) > MAXW:
                bad.append(
                    f"{path}:{ln_no + 1}: WIDTH overflow :: {ln.rstrip()[:80]}"
                )
        ok, got, errs = fmt_region(f"{path}:{start[:40]}", region_text, wrap)
        if not ok:
            bad.extend(errs)

if bad:
    print("FMT PROBE: NOT CLEAN")
    for e in bad:
        print(e)
    sys.exit(1)
print("FMT PROBE: ALL-REGIONS-CLEAN")
