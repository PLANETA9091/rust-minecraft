#!/usr/bin/env python3
"""autopush-561 — THE FMT REGION WALK (the 548 engine's own law the
round re-wears): the region text the rustfmt walk answers — the
MY-REGIONS verdict the marker ranges keep. Regions: the mob's
BodyArmorEquip verdict (the enum scaffold the variant row keeps), the
saddle_equip_voice helper (the doc + the fn the standalone walk
serves), the horse_super_chain fn (the item-side arms the whole-fn
walk re-wears), the undead dispatch arms (the match scaffold the arms
keep), the screens' Saddle voice rows + the BodyArmorEquip block (the
nest scaffolds the true depth serves), the part_11 test (the
standalone item the full rustfmt walk serves)."""
import difflib
import os
import subprocess
import sys

RUSTFMT = os.path.expanduser("~/.cargo/bin/rustfmt")
MAXW = 100

MOB = "crates/mc-client/src/mob.rs"
MOB_REGIONS = [
    # the BodyArmorEquip verdict (the doc + the variant row — the enum
    # scaffold the variant's own item keeps)
    (
        "    /// THE EQUINE'S OWN BODY-ARMOR ARM (javap",
        "    /// the FOOD arm the `Animal.mobInteract` super speaks",
        "enum",
    ),
    # the saddle_equip_voice helper (the doc + the fn the standalone
    # walk serves — the impl method's own 4 the dedent fold answers)
    (
        "    /// THE EQUIP VOICE'S OWN CLASS LAW (javap",
        "    /// `LivingEntity.getVoicePitch` — the hurt/death/ambient voices'",
        False,
    ),
    # the horse_super_chain fn (the doc + the whole body — the
    # item-side arms the round arms the fn's own walk re-wears)
    (
        "    /// `AbstractHorse.mobInteract`'s OWN CHAIN (javap pc 0-115 the",
        "    /// THE TAME WALK'S OWN ROLL",
        False,
    ),
    # the skeleton arm (the doc + the guard + the body — the match
    # scaffold the arm's own rows keep)
    (
        "            // THE SKELETON HORSE'S OWN INTERACT WALK (javap",
        "            // THE ZOMBIE HORSE'S OWN INTERACT WALK (javap",
        "arm",
    ),
    # the zombie arm (the same match scaffold the chain's own rows
    # keep — the loc3 word + the own arms + the super fall)
    (
        "            // THE ZOMBIE HORSE'S OWN INTERACT WALK (javap",
        '            "shears" if self.kind == MobKind::Sheep',
        "arm",
    ),
]

SCREENS = "crates/mc-client/src/screens.rs"
SCREENS_REGIONS = [
    # the Saddle voice rows (the bit + the helper call + the voice —
    # the nest24 wrap the arm's true depth the verdict serves)
    (
        "                        self.mobs[i].saddled = true;",
        "                        // THE SPLIT'S OWN WALK (stack.split(1) the",
        "nest24",
    ),
    # the BodyArmorEquip block (the if-let + the walk — the nest20
    # scaffold the if's own rows keep)
    (
        "                    if let crate::mob::MobInteract::BodyArmorEquip = verdict {",
        "                    if let crate::mob::MobInteract::Ride = verdict {",
        "nest20",
    ),
]

PART11 = "crates/mc-client/src/screens/tests/part_11.rs"
PART11_REGIONS = [
    ("/// THE EQUINE'S OWN ITEM ARMS (javap `AbstractHorse.mobInteract` 44-115", None, False),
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
        # the depth-matched MATCH-ARM wrap: the arm's own rows the
        # match scaffold keeps — the doc + the guard + the body the
        # parse law serves (rustfmt the parse-only walk the types
        # never check)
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
        # the arm's own rows the scaffold's match nesting re-indents —
        # the +4 delta the region's match depth re-adds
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
