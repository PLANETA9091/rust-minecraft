#!/usr/bin/env python3
"""autopush-564 — THE FMT REGION WALK (the 563 engine's own law the
round re-wears): the region text the rustfmt walk answers — the
MY-REGIONS verdict the marker ranges keep. Regions: the mob's trap
fns block (the setter + the ai-step clock + the can-use + the goal
tick + the spawn walk the rider bodies keep), the undead-seat consts
(the attachment + the TRAP_MAX_LIFE + the push delta rows), the tick
hook (the trap clock the ai-step tail serves), the check_despawn
gate (the persistence bit the whole lane refuses), the
walk_ride_links fn (the mount's own seat word the pass serves), the
screens' trap-triggers declaration + the goal serve + the spawn
serve (the caller's own walks the nest regions keep), the part_11
EOF test (the seven arms the full rustfmt walk serves)."""
import difflib
import os
import subprocess
import sys

RUSTFMT = os.path.expanduser("~/.cargo/bin/rustfmt")
MAXW = 100

MOB = "crates/mc-client/src/mob.rs"
MOB_REGIONS = [
    # the trap fns block (the setter + the clock + the can-use + the
    # goal tick + the spawn walk + the rider bodies — the impl
    # methods' own walk the dedent fold answers)
    (
        "    /// THE SKELETON TRAP'S OWN SETTER (javap `SkeletonHorse.setTrap`",
        "    /// THE TAME WALK'S OWN ROLL (javap `Wolf.tryToTame`",
        False,
    ),
    # the undead-seat consts (the attachment + the TRAP_MAX_LIFE +
    # the push delta rows — the top-level items the standalone walk
    # serves)
    (
        "/// THE UNDEAD MOUNT'S OWN SEAT (javap the 26.2 EntityTypes clinit's",
        "/// THE DONKEY'S OWN HEALTH GENETICS (javap",
        False,
    ),
    # the tick hook (the trap clock the ai-step tail serves — the
    # nest8 walk the 8-indent statements keep)
    (
        "        // THE SKELETON TRAP'S OWN CLOCK (javap `SkeletonHorse.aiStep`",
        "        // THE WING CLOCK (javap `Chicken.aiStep`'s own tail the 26.2",
        "nest8",
    ),
    # the check_despawn gate (the persistence bit the whole lane
    # refuses — the same nest8 walk)
    (
        "        // THE PERSISTENCE'S OWN GATE (javap `Mob.checkDespawn`",
        "        // THE DISTANCE FOLD (player.distanceToSqr(this)",
        "nest8",
    ),
    # the walk_ride_links fn (the mount's own seat word the pass
    # serves — the whole fn the standalone walk re-wears)
    (
        "pub fn walk_ride_links(mobs: &mut [Zombie]) {",
        "/// THE CREATURE'S OWN CAP (javap `MobCategory.<clinit>`",
        False,
    ),
]

SCREENS = "crates/mc-client/src/screens.rs"
SCREENS_REGIONS = [
    # the trap-triggers declaration (the caller's own vec the
    # post-loop tail serves — the nest16 walk the 16-indent
    # statements keep)
    (
        "                // THE SKELETON TRAP'S OWN TRIGGERS (the goal fires the",
        "                let mut booms: Vec<(f64, f64, f64, f32)> = Vec::new();",
        "nest16",
    ),
    # the goal serve (the canUse + the goal tick + the trigger push —
    # the nest28 walk the 28-indent branch keeps)
    (
        "                            // THE SKELETON TRAP'S OWN GOAL (javap",
        "                            let ev = mob.tick(world, player.as_ref(), day_time);",
        "nest28",
    ),
    # the spawn serve (the post-loop tail the riders' bodies banks —
    # the same nest16 walk)
    (
        "                // THE SKELETON TRAP'S OWN SPAWN SERVE (the goal tail",
        "                // THE RIDE'S OWN PASS (the jockey's caller-side walk",
        "nest16",
    ),
]

PART11 = "crates/mc-client/src/screens/tests/part_11.rs"
PART11_REGIONS = [
    # the new EOF test (the seven arms the full rustfmt walk serves)
    (
        "/// THE SKELETON TRAP'S OWN CLOCK + GOAL (javap `SkeletonTrapGoal` +",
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
