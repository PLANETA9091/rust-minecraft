#!/usr/bin/env python3
"""dev-247 — THE FMT REGION WALK (the dev-246 record's own law the
round re-wears): the region text the rustfmt walk answers — the
MY-REGIONS verdict the marker ranges keep. Regions: the avatar's
saddle section (the banner + the five-path tables + the graft + the
quads walk + the model the full rustfmt walk serves), the screens'
saddle rows (the field + the lazy load + the overlay carry + the five
render arms' saddle gates + the draw pass the width audit keeps), the
part_11 test (the standalone item the full rustfmt walk serves)."""
import difflib
import os
import subprocess
import sys

RUSTFMT = os.path.expanduser("~/.cargo/bin/rustfmt")
MAXW = 100

AVATAR = "crates/mc-client/src/avatar.rs"
AVATAR_REGIONS = [
    # the equine saddle section (the banner + the sha1/path tables +
    # the cube rows + the graft + the quads walk + the model the full
    # rustfmt walk serves)
    (
        "// THE EQUINE SADDLE'S OWN LAYER (javap 26.2 `EquineSaddleModel`",
        "// THE DONKEY (javap",
        False,
    ),
]

SCREENS = "crates/mc-client/src/screens.rs"
SCREENS_REGIONS = [
    # the field seat (the equine_saddle_model pair — the struct wrap
    # the field's own item the rustfmt walk serves)
    (
        "    /// THE EQUINE SADDLE LAYER'S OWN BAKE",
        "    /// THE FOURTH MOB's own WOOL",
        "struct",
    ),
    # the lazy load block (the fn wrap the statements serve)
    (
        "        // THE EQUINE SADDLE LAYER'S OWN LAZY LOAD",
        "        // THE VARIANT SKINS' OWN LAZY WALK",
        True,
    ),
    # the overlay carry + the ridden word
    (
        "        // THE EQUINE SADDLE LAYER's out-of-band carry",
        "        // THE UNDERCOAT LAYER's out-of-band carry",
        True,
    ),
    # the five render arms' saddle gates (each arm's own statements
    # the span keeps — the comment's second line the unique marker
    # opens, the gate's close the span ends, the arm boundary the
    # walk never crosses)
    (
        "                    // SimpleEquipmentLayer submit the 26.2 bytecode",
        "                    (\n",
        True,
    ),
    (
        "                    // DonkeyRenderer ctor the donkeyrenderer_dev247.txt",
        "                    (\n",
        True,
    ),
    (
        "                    // layerdefinitions_dev246.txt MULE_SADDLE row the",
        "                    (\n",
        True,
    ),
    (
        "                    // UndeadHorseRenderer ctor the undeadrenderer_dev246",
        "                    (\n",
        True,
    ),
    (
        "                    // HORSE row the same walk the skeleton's lane",
        "                    (\n",
        True,
    ),
    # the draw pass (the saddle_overlay.take walk)
    (
        "            // THE EQUINE SADDLE LAYER's own draw",
        "            // THE FLAME FEATURE",
        True,
    ),
]

PART11 = "crates/mc-client/src/screens/tests/part_11.rs"
PART11_REGIONS = [
    ("fn the_equine_saddle_the_layer_the_javap_banks() {", None, False),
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
    ind = min_indent(region_text)
    body = "\n".join(
        l[ind:] if len(l) >= ind else l.lstrip() for l in region_text.splitlines()
    ).rstrip("\n") + "\n"
    prefix = ""
    suffix = "\n"
    if wrap is True:
        prefix = "fn __probe_wrap() {\n"
        suffix = "}\n"
    elif wrap == "struct":
        prefix = "struct __probe_wrap {\n"
        suffix = "}\n"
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
        ded = 4 if wrap is True else 0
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
    (AVATAR, AVATAR_REGIONS),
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
