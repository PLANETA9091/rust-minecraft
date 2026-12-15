#!/usr/bin/env python3
"""dev-241 — THE FMT REGION WALK (the 240 record's own law the round
wears): the region text the rustfmt walk answers — the MY-REGIONS
verdict the marker ranges keep. Regions: the model's binding field +
the two births + the projection's ride + the screens' wire arm + the
round's own test (the standalone items the full rustfmt walk serves)."""
import difflib
import os
import subprocess
import sys

RUSTFMT = os.path.expanduser("~/.cargo/bin/rustfmt")
MAXW = 100

SCREENS = "crates/mc-client/src/screens.rs"
SCREENS_REGIONS = [
    # the binding field — the struct-field region the width audit
    # answers alone
    (
        "    /// THE MOUNT BINDING'S OWN WORD (javap 26.2 the",
        "    /// THE HORSE SCREEN'S OWN DOUBLE-CLICK FLAG (the same",
        None,
    ),
    # the wire binding arm — the in-method fragment the full walk
    # answers
    (
        "                    // THE WIRE BINDING'S OWN WORD (the packet's entity id",
        "                    // the wire's own seats (the store's slot 0/1 the",
        True,
    ),
]

WORLDMODEL = "crates/mc-client/src/world_model.rs"
WORLDMODEL_REGIONS = [
    # the binding field — the struct-field region the width audit
    # answers alone
    (
        "    /// THE MOUNT BINDING'S OWN WIRE WORD (javap 26.2",
        "    /// The title's network-NBT bytes, retained verbatim (the",
        None,
    ),
    # the generic birth's zero pair — the in-literal fragment the walk
    # answers
    (
        "                    // THE NON-MOUNT WINDOWS' OWN ZERO (the generic birth",
        "                    title_nbt: o.title_nbt,",
        "lit",
    ),
    # the mount birth's own pair — the in-literal fragment the walk
    # answers
    (
        "                    // THE COLUMNS WORD'S OWN BANK (the packet's",
        "                    title_nbt: Vec::new(),",
        "lit",
    ),
    # the projection pin — the in-test fragment the walk answers
    (
        "        // THE PROJECTION'S OWN RIDE (the store's word the view carries",
        "        assert!(",
        True,
    ),
]

WORLDVIEW = "crates/mc-client/src/world_view.rs"
WORLDVIEW_REGIONS = [
    # the binding field — the struct-field region the width audit
    # answers alone
    (
        "    /// THE MOUNT WINDOW'S OWN BINDING WORD (javap 26.2",
        "    /// THE MENU'S OWN DATA SLOTS (the Set Data packet's projection —",
        None,
    ),
    # the projection's own ride — the in-literal fragment the walk
    # answers
    (
        "        // THE MOUNT BINDING'S OWN RIDE (the store's own word the",
        "        id: oc.id,",
        "lit",
    ),
]

PART11 = "crates/mc-client/src/screens/tests/part_11.rs"
PART11_REGIONS = [
    (
        "/// THE WIRE LANE'S OWN BINDING WORD (javap 26.2 the",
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
    if wrap == "lit":
        # the struct-literal body the typed path the parse alone wears
        prefix = "fn __probe_wrap() {\n    let _probe = Probe {\n"
        suffix = "};\n}\n"
        strip = 8
    else:
        prefix = "fn __probe_wrap() {\n"
        suffix = "}\n"
        strip = 4
    inp = prefix + body + suffix
    r = subprocess.run(
        [RUSTFMT, "--edition", "2021", "--emit", "stdout"],
        input=inp, capture_output=True, text=True,
    )
    if r.returncode != 0:
        return False, None, [f"{name}: rustfmt rc={r.returncode} :: {r.stderr[:200]}"]
    out = r.stdout
    out_lines = out.splitlines()
    # the wrapper lines the probe's own prefix wore — the fn opener + the
    # let's typed path the lit kind adds
    inner = out_lines[1 + (1 if wrap == "lit" else 0):]
    inner = inner[:-(2 if wrap == "lit" else 1)]
    out = "\n".join(inner)
    out = "\n".join(
        (l[strip:] if l.startswith(" " * strip) else l.lstrip())
        for l in out.splitlines()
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
    (WORLDMODEL, WORLDMODEL_REGIONS),
    (WORLDVIEW, WORLDVIEW_REGIONS),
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
