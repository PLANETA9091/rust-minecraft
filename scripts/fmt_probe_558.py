#!/usr/bin/env python3
"""autopush-558 — THE FMT REGION WALK (the 535..557 record's own law the
round wears): the region text the rustfmt walk answers — the MY-REGIONS
verdict the marker ranges keep. Regions: the mob's Mule census (the
variant doc + the category/admission/wire/eye/health/panic/speed/stroll/
voice/step/eat/angry/food/age-lock/loot/bb/width/jumpable rows + the
chested interact guard), the avatar's MuleModel block + the scaled
parts walk, the screens' mule lanes (the field + the selector row + the
render arm + the bbox row + the chest voice), the part_11 mule test.
The match-arm regions the width audit the law answers alone (the parse
the fragment never carries)."""
import difflib
import os
import subprocess
import sys

RUSTFMT = os.path.expanduser("~/.cargo/bin/rustfmt")
MAXW = 100

MOB = "crates/mc-client/src/mob.rs"
MOB_REGIONS = [
    # the Mule variant doc — the enum's tail the width audit wears
    # (the enum-close tail the bare parse refuses — the width-only
    # verdict the doc rows answer)
    (
        "    /// THE MULE'S OWN KIND (javap 26.2 `Mule extends",
        "/// THE MOB CATEGORY'S OWN CENSUS SLICE (javap the 26.2 jar the",
        None,
    ),
    # the Mule category row — the match arm the fragment parse
    # refuses (the width audit the region's law answers alone)
    (
        "            // THE MULE'S OWN CREATURE WORD (javap the EntityTypes",
        "            // THE WANDERER'S OWN CREATURE WORD (the villager family",
        None,  # the WIDTH-ONLY verdict the arm fragment wears
    ),
    # the Mule admission arm — the width-only verdict
    (
        "        } else if name == \"minecraft:mule\" {",
        "        } else {",
        None,
    ),
    # the mule consts — standalone items
    (
        "/// THE MULE'S OWN BOX (javap the EntityTypes clinit's MULE",
        "/// THE DONKEY'S OWN HEALTH GENETICS (javap",
        False,
        None,
    ),
    # the jumpable family — standalone item
    (
        "/// THE JUMPABLE MOUNT'S OWN FAMILY (javap 26.2 the rideable family",
        "/// THE TRADER LLAMA'S OWN DESPAWN SEED (javap `TraderLlama.<init>`",
        False,
        None,
    ),
    # the chested family interact guard — the width-only verdict
    (
        "            // THE CHESTED FAMILY'S OWN INTERACT WALK (javap",
        "            // THE WOLF'S OWN TAME ARM (javap `Wolf.mobInteract` 328-369",
        None,
    ),
    # the mule step voice arm — the width-only verdict
    (
        "            // THE MULE'S BASE LAW — the playStepSound override the",
        "/// THE SOUND VARIANT'S OWN VOICE TABLE (javap the 26.2 jar's own",
        None,
    ),
]

AVATAR = "crates/mc-client/src/avatar.rs"
AVATAR_REGIONS = [
    # the MULE_SCALE const + the MuleModel block — the sha1s + the
    # model + the scaled walk + the wrapper
    (
        "/// THE MULE SKIN TEXTURES' OWN SHA1S (the 26.2 jar's verbatim bytes,",
        "/// The chested equine's parts AT THE BAKE'S OWN SCALE — the donkey's",
        False,
        None,
    ),
    # the scaled parts walk — standalone item
    (
        "/// The chested equine's parts AT THE BAKE'S OWN SCALE — the donkey's",
        "// ===========================================================================",
        False,
        None,
    ),
]

SCREENS = "crates/mc-client/src/screens.rs"
SCREENS_REGIONS = [
    # the mule_model field — the struct-field region the width audit
    # the law answers alone
    (
        "    /// THE MULE'S OWN BAKE (javap `DonkeyModel` the MULE_SCALE 0.92f",
        "    /// THE HORSE MARKINGS LAYER'S OWN BAKE (javap `HorseMarkingLayer`",
        None,
    ),
    # the mule selector row — the width-only verdict
    (
        "        // THE MULE'S OWN ID (the chested sibling's own row the same",
        "/// THE ENTITY NAME'S OWN STATIC ID (the award-stats merge's own",
        None,
    ),
    # the mule render arm — the match arm the fragment parse refuses
    # (the width audit the region's law answers alone)
    (
        "                crate::mob::MobKind::Mule => {",
        "                crate::mob::MobKind::Sheep => {",
        None,
    ),
    # the mule bbox row — the width-only verdict
    (
        "                // THE MULE'S OWN SIZED LAW (javap the EntityTypes",
        "            };",
        None,
    ),]

PART11 = "crates/mc-client/src/screens/tests/part_11.rs"
PART11_REGIONS = [
    (
        "/// THE MULE'S OWN SIBLING TEST (javap 26.2 the mule_558.txt the",
        "/// THE SPAWN WALK'S OWN PICK MIRROR (the table's own fold the test's",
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

if len(sys.argv) > 1 and sys.argv[1] == "--fix":
    print("THE WRITES THE FIRST WALK WORE (rerun the probe for the SECOND walk)")
