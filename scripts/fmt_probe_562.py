#!/usr/bin/env python3
"""autopush-562 — THE FMT REGION WALK (the 561 engine's own law the
round re-wears): the region text the rustfmt walk answers — the
MY-REGIONS verdict the marker ranges keep. Regions: the mob's
is_jumpable_mount family fn (the matches! extension the five rows
keep), the kind_bb_height helper (the box walk the kind table
reads), the TameRideWalk verdict enum (the three arms the walk
splits), the tame_by_mount_tick fn (the goal clock's own law the
whole-fn walk re-wears), the screens' ride-branch tame walk (the
insert + the three bucked gates + the eject tail the nest20 branch
region keeps), the mount seat pick (the box walk the nest8 block
keeps), the undead_mount_tame_walk free fn (the split borrows the
standalone walk serves), the part_11 test (the EOF item the full
rustfmt walk serves)."""
import difflib
import os
import subprocess
import sys

RUSTFMT = os.path.expanduser("~/.cargo/bin/rustfmt")
MAXW = 100

MOB = "crates/mc-client/src/mob.rs"
MOB_REGIONS = [
    # the is_jumpable_mount family fn (the doc + the matches! body —
    # the top-level item the standalone walk serves)
    (
        "/// THE JUMPABLE MOUNT'S OWN FAMILY (javap 26.2 the rideable family",
        "/// THE TRADER LLAMA'S OWN DESPAWN SEED",
        False,
    ),
    # the TameRideWalk verdict enum (the doc + the three arms — the
    # top-level item the standalone walk serves)
    (
        "/// THE TAME-BY-MOUNT'S OWN WALK VERDICT (javap `RunAroundLikeCrazyGoal",
        "impl MobInteract {",
        False,
    ),
    # the tame_by_mount_tick fn (the doc + the whole body — the impl
    # method's own walk the dedent fold answers)
    (
        "    /// THE TAME-BY-MOUNT'S OWN VERDICT (javap `RunAroundLikeCrazyGoal",
        "    /// THE TAME WALK'S OWN ROLL",
        False,
    ),
    # the kind_bb_height helper (the doc + the match body — the
    # top-level item the standalone walk serves)
    (
        "/// THE BODY'S OWN HEIGHT (the box_for match's own consts the helper",
        "/// THE DEFAULT'S OWN OFFSET",
        False,
    ),
]

SCREENS = "crates/mc-client/src/screens.rs"
SCREENS_REGIONS = [
    # the ride branch's own tame walk (the insert + the seat pose +
    # the steering gates + the vehicle tick gate + the eject tail —
    # the whole branch body the nest20 walk re-wears)
    (
        "                    // THE UNDEAD MOUNT'S OWN TAME WALK (javap",
        "                } else if let Some(w) = world {",
        "nest20",
    ),
    # the mount seat pick (the box walk the kind table's own consts
    # read — the nest8 block the pick's own rows keep)
    (
        "        // THE RIDE HEIGHT THE KIND'S OWN BOX SPEAKS (the box walk the",
        "        self.offline_ride = Some(crate::world_view::OfflineRide {",
        "nest8",
    ),
    # the undead_mount_tame_walk free fn (the doc + the split-borrow
    # body — the top-level item the standalone walk serves)
    (
        "/// THE UNDEAD MOUNT'S OWN TAME WALK (javap `RunAroundLikeCrazyGoal",
        "/// THE RIDE-JUMP'S OWN CHARGE LAW",
        False,
    ),
]

PART11 = "crates/mc-client/src/screens/tests/part_11.rs"
PART11_REGIONS = [
    ("/// THE UNDEAD MOUNT'S OWN RIDE WALK (javap 26.2 the rideable family", None, False),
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
    elif wrap == "struct":
        prefix = "struct __probe_wrap {\n"
        suffix = "}\n"
    elif wrap == "enum":
        prefix = "enum __probe_wrap {\n"
        suffix = "}\n"
        no_reindent = True
    elif wrap == "arm":
        prefix = "fn __probe_wrap(x: u8) {\n    match x {\n"
        suffix = "    }\n}\n"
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
    elif wrap == "arm":
        got = "\n".join(
            ("    " + l) if l.strip() else l for l in out.splitlines()
        ).rstrip("\n") + "\n"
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
    (MOB, MOB_REGIONS),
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
