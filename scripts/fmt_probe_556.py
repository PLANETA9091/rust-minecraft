#!/usr/bin/env python3
"""autopush-556 — THE FMT REGION WALK (the 535..555 record's own law the
round wears): the region text the rustfmt walk answers — the MY-REGIONS
verdict the marker ranges keep. Regions: the horse steering arm (the
tickridden tail block the 556 walk extends), the mob's jump trio + the
ridden input/speed pair, the part_11 steering test. The
struct-field regions the width audit the law answers alone (the parse
the fragment never carries)."""
import difflib
import os
import subprocess
import sys

RUSTFMT = os.path.expanduser("~/.cargo/bin/rustfmt")
MAXW = 100

SCREENS = "crates/mc-client/src/screens.rs"
SCREENS_REGIONS = [
    # the horse tail arm — a statement block (the steering the walk's own block wears)
    (
        "                    // THE HORSE'S OWN TICKRIDDEN TAIL (javap",
        "                    // THE PIG'S OWN TRAVEL (the Mob.tick's own walk the",
        True,
        None,
    ),
]

MOB = "crates/mc-client/src/mob.rs"
MOB_REGIONS = [
    # the jump trio + the 556 input/speed pair — standalone items
    (
        "    /// THE RIDE-JUMP'S OWN PENDING SCALE LAW (javap",
        "    /// THE FOOD TAG TABLES (javap `Sheep.isFood` / `AbstractCow.isFood`",
        False,
        None,
    ),
]

PART11 = "crates/mc-client/src/screens/tests/part_11.rs"
PART11_REGIONS = [
    (
        "/// THE HORSE'S OWN STEERING (the 555 NEXT's own second lane",
        None,  # EOF tail — the test the file's last item wears
        False,
        None,
    ),
]


def region_span(lines, start, end, start2=None):
    s = e = None
    for i, ln in enumerate(lines):
        if s is None and ln.startswith(start):
            if start2 is not None:
                if i + 1 < len(lines) and lines[i + 1].startswith(start2):
                    s = i
            else:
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
    (SCREENS, SCREENS_REGIONS),
    (MOB, MOB_REGIONS),
    (PART11, PART11_REGIONS),
):
    lines = open(path).read().splitlines(keepends=True)
    for pair in pairs:
        start, end, wrap, start2 = pair[:4]
        width_only = pair[4] if len(pair) > 4 else False
        s, e = region_span(lines, start, end, start2)
        if s is None:
            bad.append(f"{path}: MARKER NOT FOUND :: {start[:60]}")
            continue
        region = "".join(lines[s:e])
        # the fragment region the standalone parse refuses — the width
        # audit the region's law answers alone
        if width_only or region.lstrip().startswith("}"):
            longs = [
                ln[:60]
                for ln in region.splitlines()
                if len(ln.rstrip("\n")) > MAXW
            ]
            if longs:
                bad.append(f"{os.path.basename(path)} ({s+1},{e}): WIDTH overflow :: {longs}")
            continue
        ok, got, probs = fmt_region(f"{os.path.basename(path)} ({s+1},{e})", region, wrap)
        bad += probs
        for ln in region.splitlines():
            if len(ln.rstrip("\n")) > MAXW:
                bad.append(f"{path} ({s+1},{e}): WIDTH {len(ln.rstrip())} > {MAXW} :: {ln[:60]}")
        if not ok and got is not None:
            writes.append((path, region, got, (s + 1, e)))

if "--write" in sys.argv:
    for path, old, new, rng in writes:
        text = open(path).read()
        if old not in text:
            print(f"WRITE-SKIP {path} {rng}: region text drifted")
            continue
        open(path, "w").write(text.replace(old, new, 1))
        print(f"WROTE {path} {rng}")

if bad:
    print("FMT-PROBE: NOT CLEAN")
    for b in bad:
        print(" ", b)
    sys.exit(1)
print("FMT-PROBE: ALL-REGIONS-CLEAN")
