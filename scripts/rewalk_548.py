#!/usr/bin/env python3
"""autopush-548 — THE POST-BUMP w11 RE-WALK (the house law the round
re-wears): the FINAL code (the bump's own words the workspace wears)
the w11 window the single re-walk answers — the same count the
prediction wears."""
import re
import subprocess
import os

CARGO = os.path.expanduser("~/.cargo/bin/cargo")
MOD = "crates/mc-client/src/screens/tests/mod.rs"
ORIG = open(MOD).read()

s = ORIG
for k in range(1, 12):
    if k != 11:
        s = s.replace(f"mod part_{k};", f"// gate: mod part_{k};")
with open(MOD, "w") as f:
    f.write(s)

r = subprocess.run([CARGO, "test", "--workspace"],
                   capture_output=True, text=True, timeout=1800)
with open(MOD, "w") as f:
    f.write(ORIG)

out = r.stdout + r.stderr
passed = sum(int(m) for m in re.findall(r"test result: ok\. (\d+) passed", out))
failed = sum(int(m) for m in re.findall(r"test result: (?:ok|FAILED)\. \d+ passed; (\d+) failed", out))
print(f"[post-bump w11] rc={r.returncode} passed={passed} failed={failed} (house: {passed - 342})")
if r.returncode != 0 or failed > 0:
    print(out[-3000:])
    raise SystemExit(1)
