#!/usr/bin/env python3
"""dev-241 — THE WIRE LANE'S OWN LITERAL CHURN (the 240 record's own
law the round wears): the mount_entity_id field the LiveContainer
literals the test parts fill — the `mount_entity_id: 0` row the
mount_columns line the insertion serves (the unbound honest zero the
wire lane alone re-wears). The test files the walk touches ONLY (the
world_model/world_view literals the round's own hand wrote)."""
import re
import sys

FILES = [
    "crates/mc-client/src/screens/tests/part_4.rs",
    "crates/mc-client/src/screens/tests/part_7.rs",
    "crates/mc-client/src/screens/tests/part_9.rs",
    "crates/mc-client/src/screens/tests/part_10.rs",
    "crates/mc-client/src/screens/tests/part_11.rs",
]

PAT = re.compile(r"^(\s*)mount_columns: .*,\s*$")

total = 0
for path in FILES:
    with open(path) as f:
        lines = f.readlines()
    out = []
    n = 0
    for ln in lines:
        out.append(ln)
        m = PAT.match(ln.rstrip("\n"))
        if m:
            # the field row the literal gains — the same indent the
            # mount_columns line wears, the unbound zero the tests keep
            out.append(f"{m.group(1)}mount_entity_id: 0,\n")
            n += 1
    if n:
        with open(path, "w") as f:
            f.writelines(out)
    print(f"{path}: {n} literals filled")
    total += n
print(f"TOTAL: {total}")
sys.exit(0)
