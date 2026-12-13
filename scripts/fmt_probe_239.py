#!/usr/bin/env python3
"""dev-239 — THE FMT REGION WALK (the 535..558 record's own law the
round wears): the region text the rustfmt walk answers — the MY-REGIONS
verdict the marker ranges keep. Regions: the mob's chested death chest
(the Donkey arm + the Mule arm — the match-arm fragments the width
audit the law answers alone), the part_11 chest death test (the
standalone fn the full rustfmt walk serves)."""
import difflib
import os
import subprocess
import sys

RUSTFMT = os.path.expanduser("~/.cargo/bin/rustfmt")
MAXW = 100

MOB = "crates/mc-client/src/mob.rs"
MOB_REGIONS = [
    # the Donkey death chest arm — the match-arm fragment the fragment
    # parse refuses (the width audit the region's law answers alone)
    (
        "            MobKind::Donkey => {",
        "            MobKind::Mule => {",
        None,
    ),
    # the Mule death chest arm — the width-only verdict
    (
        "            MobKind::Mule => {",
        "        }",
        None,
    ),
]

PART11 = "crates/mc-client/src/screens/tests/part_11.rs"
PART11_REGIONS = [
    (
        "/// THE DEATH'S OWN CHEST TAIL (javap 26.2 the walk the chested",
        "/// THE SPAWN WALK'S OWN PICK MIRROR (the table's own fold the test's",
        True,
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
for path, pairs in (
    (MOB, MOB_REGIONS),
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
            longs = [
                ln[:60]
                for ln in region.splitlines()
                if len(ln.rstrip("\n")) > MAXW
            ]
            if longs and got is None:
                bad.append(f"{os.path.basename(path)} ({s+1},{e}): WIDTH overflow :: {longs}")
            else:
                bad.extend(errs)

if bad:
    print("FMT VERDICT: DIRTY")
    for b in bad:
        print(b)
    sys.exit(1)
print("FMT VERDICT: CLEAN (all regions)")
