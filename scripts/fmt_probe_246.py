#!/usr/bin/env python3
"""dev-246 — THE FMT REGION WALK (the dev-245 record's own law the
round re-wears): the region text the rustfmt walk answers — the
MY-REGIONS verdict the marker ranges keep. Regions: the mob's undead
census rows (the enum variants + the category/wire/eye/health/panic/
speed/stroll/voice/step/eat/angry/loot/food/age-lock/box/bb arms the
width audit keeps), the avatar's undead section (the HORSE_SCALE
const + the UNDEAD HORSES block + the scaled horse bake the full
rustfmt walk serves), the screens' undead rows (the selector + the
field/lazy-load/prefetch + the two render arms + the bb pairs the
width audit keeps), the part_11 test (the standalone item the full
rustfmt walk serves)."""
import difflib
import os
import subprocess
import sys

RUSTFMT = os.path.expanduser("~/.cargo/bin/rustfmt")
MAXW = 100

MOB = "crates/mc-client/src/mob.rs"
MOB_REGIONS = [
    # the undead enum variants (the two doc blocks the width audit
    # keeps — the census comments the rustfmt law never re-wraps)
    (
        "    /// THE SKELETON HORSE'S OWN KIND (javap 26.2 `SkeletonHorse",
        "/// THE MOB CATEGORY'S OWN CENSUS SLICE",
        None,
    ),
    # the category fn (the undead rows the width audit keeps)
    (
        "    pub fn mob_category(self) -> MobCategory {",
        "impl MobKind {",
        None,
    ),
    # the from_wire_name admissions (the two arms)
    (
        "        } else if name == \"minecraft:skeleton_horse\" {",
        "    /// THE REGISTRY NAME'S OWN INVERSE",
        None,
    ),
    # the wire_name rows
    (
        "            // THE UNDEAD HORSES' OWN IDS (the $Type rows the renderer",
        "    /// THE MONSTER CHAIN'S OWN WORD",
        None,
    ),
    # the eye_height fn
    ("    pub fn eye_height(self) -> f64 {", "    pub fn max_health(self) -> f32 {", None),
    # the max_health fn
    ("    pub fn max_health(self) -> f32 {", "    pub fn panic_speed(self) -> Option<f64> {", None),
    # the panic fn
    (
        "    pub fn panic_speed(self) -> Option<f64> {",
        "    pub fn movement_speed(self) -> f64 {",
        None,
    ),
    # the movement_speed fn
    (
        "    pub fn movement_speed(self) -> f64 {",
        "    pub fn stroll_speed(self) -> f64 {",
        None,
    ),
    # the stroll fn
    (
        "    pub fn stroll_speed(self) -> f64 {",
        "    pub fn voice_event(self, slot: VoiceSlot) -> &'static str {",
        None,
    ),
    # the voice_event fn
    (
        "    pub fn voice_event(self, slot: VoiceSlot) -> &'static str {",
        "    /// THE STEP VOICE",
        None,
    ),
    # the step_voice fn
    (
        "    pub fn step_voice(self, under: Option<&str>) -> Option<(&'static str, f32, f32)> {",
        "/// THE SOUND VARIANT'S OWN VOICE TABLE",
        None,
    ),
    # the consts block (the undead sized pairs)
    (
        "/// THE UNDEAD HORSES' OWN SIZED PAIRS",
        "/// THE DONKEY'S OWN HEALTH GENETICS",
        None,
    ),
    # the box_for fn
    ("    pub fn box_for(&self) -> (f64, f64, f64, f64, f64, f64) {", "    pub fn touches_fire(", None),
    # the eat_voice fn
    ("    pub fn eat_voice(&self) -> Option<&'static str> {", "    pub fn angry_voice(", None),
    # the angry_voice fn
    ("    pub fn angry_voice(&self) -> Option<&'static str> {", "    pub fn voice_pitch(", None),
    # the is_food fn
    (
        "    pub fn is_food(&self, held_item: &str) -> bool {",
        "    pub fn can_use_golden_dandelion(",
        None,
    ),
    # the age-lock fn
    (
        "    pub fn can_use_golden_dandelion(&self, held_item: &str) -> bool {",
        "    fn use_golden_dandelion(",
        None,
    ),
    # the death_loot fn (the impl's tail the undead pools end)
    (
        "    pub fn death_loot(&mut self, killed_by_player: bool) -> Vec<(i32, i32)> {",
        "}",
        None,
    ),
    # the bb width fn
    ("pub fn kind_bb_width(kind: MobKind) -> f64 {", "pub fn default_leash_offset(", None),
]

AVATAR = "crates/mc-client/src/avatar.rs"
AVATAR_REGIONS = [
    # the HORSE_SCALE const block (the doc + the const the full
    # rustfmt walk serves — the top-level item)
    ("/// THE HORSE'S OWN BAKE SCALE", "const HORSE_COAT_PNG_SHA1S", False),
    # the undead horses section (the banner + the tables + the struct
    # + the impl the full rustfmt walk serves)
    ("// THE UNDEAD HORSES (javap", "// THE DONKEY (javap", False),
    # the scaled horse bake (the parameterized walk the full rustfmt
    # walk serves)
    (
        "fn build_horse_parts(state: &QuadrupedState, s: f32) -> Vec<Part> {",
        "// ===========================================================================",
        False,
    ),
    # the horse quads arm fragment (the width audit the short block
    # keeps)
    (
        "        // THE AGE'S OWN MODEL SPLIT (javap the HorseRenderer ctor the",
        "        let (fold_point, fold_normal) = entity_folds",
        None,
    ),
    # the undead quads arm fragment (the width audit)
    (
        "        // THE AGE'S OWN MODEL SPLIT (javap the UndeadHorseRenderer",
        "        let (fold_point, fold_normal) = entity_folds",
        None,
    ),
]

SCREENS = "crates/mc-client/src/screens.rs"
SCREENS_REGIONS = [
    # the selector rows
    ("        // THE UNDEAD HORSES' OWN IDS (the $Type rows the dev-246", "/// THE ENTITY NAME'S OWN STATIC ID", None),
    # the field seat (the horse_model pair)
    ("    pub horse_model: Option<crate::avatar::HorseModel>,", "    pub horse_markings_model: Option", None),
    # the lazy load pair
    ("        if self.horse_model.is_none() {", "        if self.undead_horse_model.is_none() {", None),
    # the prefetch binding
    ("        let horse_model = self.horse_model.as_ref();", "        let donkey_model = self.donkey_model.as_ref();", None),
    # the two undead render arms
    ("                crate::mob::MobKind::SkeletonHorse => {", "                crate::mob::MobKind::Sheep => {", None),
    # the bb sized pairs
    ("                // THE UNDEAD HORSES' OWN SIZED LAW (javap the", "            };", None),
]

PART11 = "crates/mc-client/src/screens/tests/part_11.rs"
PART11_REGIONS = [
    ("fn the_undead_horse_the_lanes_the_javap_banks() {", None, False),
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
            if longs:
                bad.append(f"{os.path.basename(path)} ({s+1},{e}): WIDTH overflow :: {longs}")
            else:
                bad.extend(errs)
                out = os.path.join("/tmp", f"fmt_dev246_{s+1}.rs")
                with open(out, "w") as f:
                    f.write(got or "")
                bad.append(f"  (rustfmt's answer wrote {out})")

if bad:
    print("FMT PROBE: NOT CLEAN")
    for b in bad:
        print(" ", b)
    sys.exit(1)
print("FMT PROBE: ALL-REGIONS-CLEAN")
