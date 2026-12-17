#!/usr/bin/env python3
"""dev-242 — THE FMT REGION WALK (the 559 record's own law the round
wears): the region text the rustfmt walk answers — the MY-REGIONS
verdict the marker ranges keep. Regions: the screens' swap-key block
(the pub dispatch + the wire half + the table + the echo + the kind
helpers + the add ride the one span wears), the window's digit-chain
arm (the width audit the short block keeps), the part_11 test (the
standalone item the full rustfmt walk serves)."""
import difflib
import os
import subprocess
import sys

RUSTFMT = os.path.expanduser("~/.cargo/bin/rustfmt")
MAXW = 100

SCREENS = "crates/mc-client/src/screens.rs"
SCREENS_REGIONS = [
    # the swap-key block — the pub dispatch + the wire half + the
    # table + the echo + the kind helpers + the add ride the one span
    # wears (top-level items — the bare rustfmt walk serves, no wrap)
    (
        "    /// THE MOUNT'S OWN SWAP KEY (javap 26.2 — the",
        "    /// THE FURNACE'S WIRE DISTRIBUTION (the offline walk's twin over",
        False,
    ),
]

WINDOW = "crates/mc-client/src/window.rs"
WINDOW_REGIONS = [
    # the digit-chain arm — the comment + the condition line the
    # width audit keeps (no wrap — the fragment the bigger expression
    # owns)
    (
        "                        // THE MOUNT'S OWN SWAP (the same base-class",
        "                        && !app.on_creative_swap_key(i)",
        None,
    ),
]

PART11 = "crates/mc-client/src/screens/tests/part_11.rs"
PART11_REGIONS = [
    (
        "/// THE MOUNT'S OWN SWAP KEY (javap 26.2 — the checkHotbarKeyPressed",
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
    (SCREENS, SCREENS_REGIONS),
    (WINDOW, WINDOW_REGIONS),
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
