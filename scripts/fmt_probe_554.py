#!/usr/bin/env python3
"""autopush-554 — THE FMT REGION WALK (the 535..553 record's own law the
round wears): the region text the rustfmt walk answers — the MY-REGIONS
verdict the marker ranges keep. Regions: the mount gather trio, the
release-dispatch arm, the press-walk comment, the part_11 test. The
statement snippets the fn wrapper the parse arms (the dedent the
re-indent the wrapper's own level never shifts the law)."""
import difflib
import os
import subprocess
import sys

RUSTFMT = os.path.expanduser("~/.cargo/bin/rustfmt")
MAXW = 100

SCREENS = "crates/mc-client/src/screens.rs"
SCREENS_REGIONS = [
    (
        "    /// THE MOUNT GATHER'S OWN RELEASE ARM (the 446 furnace round's",
        "    /// THE FURNACE'S WIRE DISTRIBUTION (the offline walk's twin over",
        False,
        None,
    ),
    (
        "        } else if self.screen == ScreenKind::Horse {",
        "        // THE QUICKCRAFT DRAG'S OWN RELEASE (mouseReleased pcs 246-462",
        False,
        "            // THE MOUNT GATHER'S OWN ARM (the 553-drag round's own",
    ),
    (
        "            // PICKUP dispatch keeps, the last-click seat the press",
        "            let hovered_menu = self.horse_hover_seat(mx, my).map(|(_, _, s)| s as usize);",
        True,
        None,
    ),
]

PART11 = "crates/mc-client/src/screens/tests/part_11.rs"
PART11_REGIONS = [
    (
        "/// THE MOUNT WINDOW'S OWN DOUBLE-CLICK GATHER (javap 26.2 the",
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
for path, pairs in ((SCREENS, SCREENS_REGIONS), (PART11, PART11_REGIONS)):
    lines = open(path).read().splitlines(keepends=True)
    for start, end, wrap, start2 in pairs:
        s, e = region_span(lines, start, end, start2)
        if s is None:
            bad.append(f"{path}: MARKER NOT FOUND :: {start[:60]}")
            continue
        region = "".join(lines[s:e])
        # the chain-arm region the leading `}` the standalone parse
        # refuses — the width audit the region's law answers alone
        if region.lstrip().startswith("}"):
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
    if writes:
        raise SystemExit(0)
    print("WRITE: nothing to write (already clean)")

if bad:
    print("FMT-PROBE: DIRTY")
    for b in bad:
        print(b)
    raise SystemExit(1)
print("FMT-PROBE: ALL-REGIONS-CLEAN")
