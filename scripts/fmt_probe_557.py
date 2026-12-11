#!/usr/bin/env python3
"""autopush-557 — THE FMT REGION WALK (the 535..556 record's own law the
round wears): the region text the rustfmt walk answers — the MY-REGIONS
verdict the marker ranges keep. Regions: the mob's donkey census (the
variant doc + the consts + the genetics fn + the interact arm + the
spawn lanes), the avatar's DonkeyModel block, the screens' chested
window (the fields + the open + the map + the render + the click/Q/
gather patches + the dispatch arm), the world_view's chested predictor,
the part_11 donkey test. The struct-field regions the width audit the
law answers alone (the parse the fragment never carries)."""
import difflib
import os
import subprocess
import sys

RUSTFMT = os.path.expanduser("~/.cargo/bin/rustfmt")
MAXW = 100

MOB = "crates/mc-client/src/mob.rs"
MOB_REGIONS = [
    # the donkey consts + the genetics fn + the jumpable family — standalone items
    (
        "/// THE DONKEY'S OWN BOX (javap the EntityTypes clinit's DONKEY",
        "/// THE TRADER LLAMA'S OWN DESPAWN SEED (javap `TraderLlama.<init>`",
        False,
        None,
    ),
    # the donkey interact arm — the match arm the fragment parse
    # refuses (the width audit the region's law answers alone)
    (
        "            // THE DONKEY'S OWN INTERACT WALK (javap",
        "            // THE WOLF'S OWN TAME ARM (javap `Wolf.mobInteract` 328-369",
        None,  # the WIDTH-ONLY verdict the arm fragment wears
    ),
    # the chested pick table + the spawn walk's donkey lanes — standalone
    (
        "/// THE BIOME'S OWN WEIGHTED ROWS (the plains `MobSpawnSettings` the",
        "/// THE DYE-PAIR MIX TABLE (javap DyeColor.getMixedColor — the 26.2",
        False,
        None,
    ),
]

AVATAR = "crates/mc-client/src/avatar.rs"
AVATAR_REGIONS = [
    # the DonkeyModel block — the sha1s + the model + the parts walk
    (
        "// THE DONKEY (javap 26.2 `DonkeyModel extends AbstractEquineModel` the",
        "// THE HORSE MARKINGS LAYER (javap 26.2 `HorseMarkingLayer` the dev-239",
        False,
        None,
    ),
]

SCREENS = "crates/mc-client/src/screens.rs"
SCREENS_REGIONS = [
    # the chested open + the map + the boundary — standalone items
    (
        "    /// THE MOUNT WINDOW'S OWN OPEN WITH COLUMNS (javap 26.2 the",
        "    /// THE HORSE'S OWN HOVER SEAT (the container family's own",
        False,
        None,
    ),
    # the chested render — the statement block the canvas wears
    (
        "    /// THE CHESTED WINDOW'S OWN RENDER (javap 26.2",
        "    /// THE HORSE'S OWN Q WALK (javap 26.2",
        False,
        None,
    ),
]

WORLD_VIEW = "crates/mc-client/src/world_view.rs"
WORLD_VIEW_REGIONS = [
    # the chested predictor + the tail — standalone items
    (
        "/// THE CHESTED MOUNT'S OWN QUICK-MOVE ROUTING (javap 26.2",
        "/// The component patch's OWN bundle rows (the set-slot sync's",
        False,
        None,
    ),
]

PART11 = "crates/mc-client/src/screens/tests/part_11.rs"
PART11_REGIONS = [
    (
        "/// THE DONKEY'S OWN 15-SEAT WINDOW (javap 26.2 the donkey_557 census",
        None,  # EOF tail — the test the file's last item wears
        False,
        None,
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
    ind = min_indent(region_text)
    body = "\n".join(
        l[ind:] if len(l) >= ind else l.lstrip() for l in region_text.splitlines()
    ).rstrip("\n") + "\n"
    prefix = "fn __probe_wrap() {\n"
    inp = (prefix + body + "}\n") if wrap else body
    r = subprocess.run(
        [RUSTFMT, "--edition", "2021", "--emit", "stdout"],
        input=inp, capture_output=True, text=True,
    )
    if r.returncode != 0:
        return False, None, [f"{name}: rustfmt rc={r.returncode} :: {r.stderr[:200]}"]
    out = r.stdout
    if wrap:
        out = out[len(prefix):-2]
        out = "\n".join(
            (l[4:] if l.startswith("    ") else l) for l in out.splitlines()
        )
    got = reindent(out, ind).rstrip("\n") + "\n"
    want = region_text.rstrip("\n") + "\n"
    if got == want:
        return True, got, []
    diff = list(difflib.unified_diff(
        want.splitlines(), got.splitlines(), lineterm="", n=1))
    return False, got, [f"{name}: NOT fmt-clean ::"] + diff[:20]


bad = []
writes = []
for path, pairs in (
    (MOB, MOB_REGIONS),
    (AVATAR, AVATAR_REGIONS),
    (SCREENS, SCREENS_REGIONS),
    (WORLD_VIEW, WORLD_VIEW_REGIONS),
    (PART11, PART11_REGIONS),
):
    lines = open(path).read().splitlines(keepends=True)
    for pair in pairs:
        start, end, wrap = pair[0], pair[1], pair[2]
        s, e = region_span(lines, start, end)
        if s is None:
            bad.append(f"{path}: MARKER NOT FOUND :: {start[:60]}")
            continue
        region = "".join(lines[s:e])
        # the fragment region the standalone parse refuses — the width
        # audit the region's law answers alone
        if wrap is None or region.lstrip().startswith("}"):
            longs = [
                ln[:60]
                for ln in region.splitlines()
                if len(ln.rstrip("\n")) > MAXW
            ]
            if longs:
                bad.append(f"{os.path.basename(path)} ({s+1},{e}): WIDTH overflow :: {longs}")
            continue
        ok, got, errs = fmt_region(
            f"{os.path.basename(path)} ({s+1},{e})", region, wrap
        )
        if not ok:
            # the WIDTH audit the region's own law keeps (the doc
            # comment rows the 100-width law the parse never folds)
            longs = [
                ln[:60]
                for ln in region.splitlines()
                if len(ln.rstrip("\n")) > MAXW
            ]
            if longs and got is None:
                bad.append(f"{os.path.basename(path)} ({s+1},{e}): WIDTH overflow :: {longs}")
                continue
            bad.extend(errs)
            writes.append((path, s, e, got))

if bad:
    print("THE FIRST WALK THE REGIONS SPOKE:")
    for b in bad:
        print("  " + b)
    for path, s, e, got in writes:
        if got is None:
            continue
        lines = open(path).read().splitlines(keepends=True)
        lines[s:e] = [got]
        open(path, "w").write("".join(lines))
        print(f"  WROTE {path} ({s+1},{e})")
    sys.exit(1)
print("ALL-REGIONS-CLEAN")
