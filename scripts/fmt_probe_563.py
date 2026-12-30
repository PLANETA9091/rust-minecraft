#!/usr/bin/env python3
"""autopush-563 — THE FMT REGION WALK (the 562 engine's own law the
round re-wears): the region text the rustfmt walk answers — the
MY-REGIONS verdict the marker ranges keep. Regions: the mob's
tame_by_mount_tick fn (the five-kind matches! arm the family rows
keep), the screens' ride-branch tame walk (the family comment + the
call the nest20 branch region keeps), the mount_tame_walk free fn
(the family doc the split-borrow walk serves), the part_11 jump +
steering tests (the tame-gate re-banks the setups keep), the undead
test (the ARM D reword the family row wears), the new EOF test (the
seven arms the full rustfmt walk serves)."""
import difflib
import os
import subprocess
import sys

RUSTFMT = os.path.expanduser("~/.cargo/bin/rustfmt")
MAXW = 100

MOB = "crates/mc-client/src/mob.rs"
MOB_REGIONS = [
    # the tame_by_mount_tick fn (the doc + the whole body — the impl
    # method's own walk the dedent fold answers)
    (
        "    /// THE TAME-BY-MOUNT'S OWN VERDICT (javap `RunAroundLikeCrazyGoal",
        "    /// THE TAME WALK'S OWN ROLL",
        False,
    ),
]

SCREENS = "crates/mc-client/src/screens.rs"
SCREENS_REGIONS = [
    # the ride branch's own tame walk (the family comment + the call —
    # the whole branch body the nest20 walk re-wears)
    (
        "                    // THE HORSE FAMILY'S OWN TAME WALK (javap",
        "                } else if let Some(w) = world {",
        "nest20",
    ),
    # the mount_tame_walk free fn (the family doc + the split-borrow
    # body — the top-level item the standalone walk serves)
    (
        "/// THE HORSE FAMILY'S OWN TAME WALK (javap `RunAroundLikeCrazyGoal",
        "/// THE RIDE-JUMP'S OWN CHARGE LAW",
        False,
    ),
]

PART11 = "crates/mc-client/src/screens/tests/part_11.rs"
PART11_REGIONS = [
    # the jump test (the tame-gate re-bank the setup keeps — the
    # top-level item the standalone walk serves)
    (
        "/// THE HORSE'S OWN JUMP/STAMINA RIDE (the 554 NEXT's own third lane",
        "/// THE HORSE'S OWN STEERING (the 555 NEXT's own second lane the round",
        False,
    ),
    # the steering test (the three re-banks the setups keep)
    (
        "/// THE HORSE'S OWN STEERING (the 555 NEXT's own second lane the round",
        "/// THE DONKEY'S OWN 15-SEAT WINDOW (javap 26.2 the donkey_557 census",
        False,
    ),
    # the undead test (the ARM D reword the family row wears)
    (
        "/// THE UNDEAD MOUNT'S OWN RIDE WALK (javap 26.2 the rideable family",
        "/// THE HORSE FAMILY'S OWN TAME RIDE (javap `RunAroundLikeCrazyGoal",
        False,
    ),
    # the new EOF test (the seven arms the full rustfmt walk serves)
    (
        "/// THE HORSE FAMILY'S OWN TAME RIDE (javap `RunAroundLikeCrazyGoal",
        None,
        False,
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
