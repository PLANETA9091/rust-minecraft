#!/usr/bin/env python3
"""dev-248 — THE FMT REGION WALK (the dev-247 record's own law the
round re-wears): the region text the rustfmt walk answers — the
MY-REGIONS verdict the marker ranges keep. Regions: the avatar's
armor section (the banner + the overrides walk + the quads fn + the
model the full rustfmt walk serves), the screens' armor rows (the
field seat + the lazy load + the carry + the three armored render
arms' gate spans + the draw pass the width audit keeps), the part_11
test (the standalone item the full rustfmt walk serves)."""
import difflib
import os
import subprocess
import sys

RUSTFMT = os.path.expanduser("~/.cargo/bin/rustfmt")
MAXW = 100

AVATAR = "crates/mc-client/src/avatar.rs"
AVATAR_REGIONS = [
    # the equine armor section (the banner + the overrides walk + the
    # quads fn + the model the full rustfmt walk serves)
    (
        "// THE EQUINE ARMOR (javap 26.2 the HorseRenderer",
        "// THE DONKEY (javap",
        False,
    ),
]

SCREENS = "crates/mc-client/src/screens.rs"
SCREENS_REGIONS = [
    # the field seat (the equine_armor_models row — the struct wrap
    # the field's own item the rustfmt walk serves)
    (
        "    /// THE EQUINE ARMOR LAYER'S OWN CACHE",
        "    /// THE FOURTH MOB's own WOOL",
        "struct",
    ),
    # the lazy load block (the depth-matched fn wrap the statements
    # serve — the true absolute width the verdict keeps)
    (
        "        // THE EQUINE ARMOR LAYER'S OWN LAZY LOAD",
        "        // THE VARIANT SKINS' OWN LAZY WALK",
        "nest8",
    ),
    # the horse arm's saddle+armor gate span (the arm's own statements
    # the span keeps — the comment's second line the unique marker
    # opens, the arm's return tuple the span ends; the nest20 wrap the
    # arm's true depth the verdict serves)
    (
        "                    // SimpleEquipmentLayer submit the 26.2 bytecode",
        "                    (\n",
        "nest20",
    ),
    # the skeleton arm's saddle+armor gate span
    (
        "                    // UndeadHorseRenderer ctor the undeadrenderer_dev246",
        "                    (\n",
        "nest20",
    ),
    # the zombie arm's saddle+armor gate span
    (
        "                    // HORSE row the same walk the skeleton's lane",
        "                    (\n",
        "nest20",
    ),
    # the draw pass (the armor_overlay.take walk)
    (
        "            // THE EQUINE ARMOR LAYER's own draw",
        "            // THE EQUINE SADDLE LAYER's own draw",
        "nest12",
    ),
]

PART11 = "crates/mc-client/src/screens/tests/part_11.rs"
PART11_REGIONS = [
    ("fn the_equine_armor_the_layer_the_javap_banks() {", None, False),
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
    ded = 0
    if wrap is True:
        prefix = "fn __probe_wrap() {\n"
        suffix = "}\n"
        ded = 4
    elif wrap == "struct":
        prefix = "struct __probe_wrap {\n"
        suffix = "}\n"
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
