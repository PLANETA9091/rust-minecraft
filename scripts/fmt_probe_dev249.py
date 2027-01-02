#!/usr/bin/env python3
"""dev-249 — THE FMT REGION WALK (the 564 engine's own law the round
re-wears): the region text the rustfmt walk answers — the MY-REGIONS
verdict the marker ranges keep. Regions: the avatar HorseModel doc
block (the neck row the census re-banks), the build_horse_parts whole
fn (the neck cube the head part's own FIRST row the builder walk
lays), the part_11 census fn (the 12-cube re-pin), the new neck test
(the bare row + the 1.1 bake + the armor lane + the undead pair the
arms keep), the markings fn (the 12-cube overlay re-pin), the undead
lanes fn (the twelve-cube adult row), the saddle fn (the 17-cube/102
row + the head ten-cube pair), the armor fn (the twelve-cube/72
rows)."""
import difflib
import os
import subprocess
import sys

RUSTFMT = os.path.expanduser("~/.cargo/bin/rustfmt")
MAXW = 100

AVATAR = "crates/mc-client/src/avatar.rs"
AVATAR_REGIONS = [
    # the HorseModel doc block (the neck row the census re-banks —
    # the top-level doc the standalone walk serves)
    (
        "/// The horse's equine model — the 26.2 `AbstractEquineModel",
        "impl HorseModel {",
        False,
    ),
    # the build_horse_parts whole fn (the neck cube the head part's
    # own FIRST row the builder walk lays — the whole-fn walk the
    # 564 law re-wears)
    (
        "pub(crate) fn build_horse_parts(state: &QuadrupedState, s: f32) -> Vec<Part> {",
        "/// THE HORSE BABY'S OWN BAKE (javap 26.2 `BabyHorseModel.createBabyMesh(",
        False,
    ),
]

PART11 = "crates/mc-client/src/screens/tests/part_11.rs"
PART11_REGIONS = [
    # the mesh census fn (the 12-cube re-pin — the whole-fn walk)
    (
        "fn the_horse_the_mesh_the_quads_wear() {",
        "/// THE HORSE NECK'S OWN CUBE (javap 26.2 `AbstractEquineModel",
        False,
    ),
    # the new neck test (the bare row + the 1.1 bake + the armor lane
    # + the undead pair the arms keep — the whole-fn walk)
    (
        "fn the_horse_the_neck_the_twelfth_cube_wears() {",
        "/// THE HORSE MARKINGS LAYER'S OWN WALK (javap 26.2 `HorseMarkingLayer`",
        False,
    ),
    # the markings fn (the 12-cube overlay re-pin — the edited count
    # block the wrap walk serves)
    (
        "    let quads = coats.quads(&state, feet, 0.0, 0.0);",
        "    // THE SAME GEOMETRY, THE DIFFERENT TEXTURE (the body's coat sample",
        True,
    ),
    # the undead lanes fn (the twelve-cube adult row — the whole-fn
    # walk)
    (
        "fn the_undead_horse_the_lanes_the_javap_banks() {",
        "/// THE EQUINE SADDLE LAYER'S OWN WALK (javap 26.2 `EquineSaddleModel`",
        False,
    ),
    # the saddle fn (the 17-cube/102 row + the head ten-cube pair —
    # the whole-fn walk)
    (
        "fn the_equine_saddle_the_layer_the_javap_banks() {",
        "/// THE EQUINE ARMOR LAYER'S OWN WALK (javap 26.2 the HorseRenderer",
        False,
    ),
    # the armor fn (the twelve-cube/72 rows — the whole-fn walk)
    (
        "fn the_equine_armor_the_layer_the_javap_banks() {",
        "/// THE SADDLE-SLOT WORD'S OWN WIRE WALK (javap 26.2 `EquipmentSlot`",
        False,
    ),
    # the baby bake fn (the adult twelve-cube re-pin — the edited
    # split block the wrap walk serves)
    (
        "    // THE QUADS' OWN SPLIT (javap the HorseRenderer ctor the",
        "    let adult_quads = horse.quads(&adult_state, feet0(), 0.0, 0.0);",
        True,
    ),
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
        return True, region_text, []
    ind = min_indent(region_text)
    body = "\n".join(
        l[ind:] if len(l) >= ind else l.lstrip() for l in region_text.splitlines()
    ).rstrip("\n") + "\n"
    prefix = ""
    suffix = "\n"
    ded = 0
    no_reindent = False
    if wrap is True:
        prefix = "fn __probe_wrap() {\n"
        suffix = "}\n"
        ded = 4
    elif isinstance(wrap, str) and wrap.startswith("nest"):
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
        return False, None, [f"{name}: rustfmt rc={r.returncode} :: {r.stderr[:300]}"]
    out = r.stdout
    if prefix:
        out = out[len(prefix):-len(suffix)]
        if ded:
            out = "\n".join(
                (l[ded:] if l.startswith("    ") else l) for l in out.splitlines()
            )
            out += "\n"
    if no_reindent:
        got = out.rstrip("\n") + "\n"
    else:
        got = reindent(out, ind).rstrip("\n") + "\n"
    want = region_text.rstrip("\n") + "\n"
    if got == want:
        return True, got, []
    diff = list(difflib.unified_diff(
        want.splitlines(), got.splitlines(), lineterm="", n=1))
    return False, got, [f"{name}: NOT fmt-clean ::"] + diff[:20]


bad = []
for path, pairs in (
    (AVATAR, AVATAR_REGIONS),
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
