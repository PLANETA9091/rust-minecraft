#!/usr/bin/env python3
"""autopush-548 — THE TWELVE-WINDOW WALL-GATE (the dev-248 record's own
law the round re-wears): each window the FULL workspace test with the
part wall gated to ONE part module (the codegen ceiling the split
answers), the twelfth window the BARE crate (no parts — the base the
rest speaks), the FULL run the wall restored wears, the fast trio the
banks keep. The counts the log's own tail answers."""
import re
import subprocess
import sys
import os

CARGO = os.path.expanduser("~/.cargo/bin/cargo")
MOD = "crates/mc-client/src/screens/tests/mod.rs"
ORIG = open(MOD).read()
LOG = open("/tmp/gate548.log", "w")
LOG.write("== gate 548 start ==\n")
LOG.flush()


def write_mod(part):
    s = ORIG
    for k in range(1, 12):
        line = f"mod part_{k};"
        if part is None or k != part:
            s = s.replace(line, "// gate: " + line)
    with open(MOD, "w") as f:
        f.write(s)


def restore():
    with open(MOD, "w") as f:
        f.write(ORIG)


def cargo_test(tag):
    r = subprocess.run(
        [CARGO, "test", "--workspace"],
        capture_output=True, text=True, timeout=1800,
    )
    out = r.stdout + r.stderr
    passed = sum(int(m) for m in re.findall(r"test result: ok\. (\d+) passed", out))
    failed = sum(int(m) for m in re.findall(r"test result: (?:ok|FAILED)\. \d+ passed; (\d+) failed", out))
    ignored = sum(int(m) for m in re.findall(r"(\d+) ignored", out))
    LOG.write(f"[{tag}] rc={r.returncode} passed={passed} failed={failed} ignored={ignored}\n")
    LOG.flush()
    if r.returncode != 0 or failed > 0:
        LOG.write(f"[{tag}] FAIL TAIL:\n{out[-3000:]}\n")
        LOG.flush()
        restore()
        LOG.write("== gate 548 ABORTED ==\n")
        LOG.flush()
        sys.exit(1)
    return passed, ignored


def trio():
    rows = []
    for crate, want in (("mc-protocol", None), ("mc-registry", None), ("mc2rs-gen", None)):
        r = subprocess.run(
            [CARGO, "test", "-p", crate],
            capture_output=True, text=True, timeout=1200,
        )
        out = r.stdout + r.stderr
        passed = sum(int(m) for m in re.findall(r"test result: ok\. (\d+) passed", out))
        failed = sum(int(m) for m in re.findall(r"test result: (?:ok|FAILED)\. \d+ passed; (\d+) failed", out))
        LOG.write(f"[trio {crate}] rc={r.returncode} passed={passed} failed={failed}\n")
        LOG.flush()
        if r.returncode != 0 or failed > 0:
            LOG.write(f"[trio {crate}] FAIL TAIL:\n{out[-3000:]}\n")
            LOG.flush()
            sys.exit(1)
        rows.append(passed)
    return rows


for w in range(1, 12):
    write_mod(w)
    cargo_test(f"w{w}")
    restore()
write_mod(None)
cargo_test("rest")
restore()
full = cargo_test("FULL")
t = trio()
LOG.write(f"== gate 548 done: windows+full+trio ALL green; FULL={full[0]}+{full[1]} ignored; trio={t} ==\n")
LOG.flush()
