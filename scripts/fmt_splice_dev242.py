#!/usr/bin/env python3
"""dev-242 — the region splicer: each probe region re-written with its
own rustfmt verdict (the walk the probe's DIRTY verdict names)."""
import os
import subprocess
import sys

RUSTFMT = os.path.expanduser("~/.cargo/bin/rustfmt")

REGIONS = [
    (
        "crates/mc-client/src/screens.rs",
        "    /// THE MOUNT'S OWN SWAP KEY (javap 26.2 — the",
        "    /// THE FURNACE'S WIRE DISTRIBUTION (the offline walk's twin over",
        False,
    ),
    (
        "crates/mc-client/src/screens/tests/part_11.rs",
        "/// THE MOUNT'S OWN SWAP KEY (javap 26.2 — the checkHotbarKeyPressed",
        None,
        False,
    ),
]


def min_indent(text):
    indents = [len(l) - len(l.lstrip()) for l in text.splitlines() if l.strip()]
    return min(indents) if indents else 0


def reindent(text, indent):
    out = []
    for l in text.splitlines():
        out.append((" " * indent + l) if l.strip() else l)
    return "\n".join(out) + "\n"


for path, start, end, wrap in REGIONS:
    lines = open(path).read().splitlines(keepends=True)
    s = e = None
    for i, ln in enumerate(lines):
        if s is None and ln.startswith(start):
            s = i
        elif s is not None and end is not None and ln.startswith(end):
            e = i
            break
    assert s is not None, f"{path}: start marker missing"
    if e is None:
        e = len(lines)
    region = "".join(lines[s:e])
    ind = min_indent(region)
    body = "\n".join(
        l[ind:] if len(l) >= ind else l.lstrip() for l in region.splitlines()
    ).rstrip("\n") + "\n"
    r = subprocess.run(
        [RUSTFMT, "--edition", "2021", "--emit", "stdout"],
        input=body, capture_output=True, text=True,
    )
    assert r.returncode == 0, f"{path}: rustfmt rc={r.returncode}"
    got = reindent(r.stdout, ind)
    if got != region:
        open(path, "w").write("".join(lines[:s]) + got + "".join(lines[e:]))
        print(f"{os.path.basename(path)} ({s+1},{e}): SPLICED")
    else:
        print(f"{os.path.basename(path)} ({s+1},{e}): already clean")
print("splice done")
