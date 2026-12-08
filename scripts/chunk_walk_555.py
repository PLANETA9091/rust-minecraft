#!/usr/bin/env python3
"""THE CHUNK WALK (the autopush-555 round): the mc-client full run the
600s tool timeout the chunks the union answers — the --list the sorted
names the N-sized chunks wear, each chunk the foreground run the log
appends, the union the summary speaks. The fast trio (the protocol /
registry / gen banks) rides after, the compile law the build --tests
tail keeps."""
import re
import subprocess
import sys

CARGO = "/home/z/.cargo/bin/cargo"
REPO = "/home/z/my-project/rust-minecraft"
N = 350


def run(args, **kw):
    return subprocess.run(args, capture_output=True, text=True, cwd=REPO, **kw)


out = run(
    [CARGO, "test", "-p", "mc-client", "--bin", "mc-client", "--", "--list"]
).stdout
names = sorted(
    ln.rsplit(": test", 1)[0].strip() for ln in out.splitlines() if ln.endswith(": test")
)
print(f"total tests: {len(names)}")
sys.stdout.flush()
total_passed = total_failed = total_ignored = 0
failed_names = []
for ci in range(0, len(names), N):
    chunk = names[ci : ci + N]
    r = run(
        [CARGO, "test", "-p", "mc-client", "--bin", "mc-client", "--"]
        + chunk
        + ["--test-threads", "4"]
    )
    tail = r.stdout + r.stderr
    m = re.search(r"(\d+) passed", tail)
    p = int(m.group(1)) if m else 0
    m = re.search(r"(\d+) failed", tail)
    f = int(m.group(1)) if m else 0
    m = re.search(r"(\d+) ignored", tail)
    ig = int(m.group(1)) if m else 0
    total_passed += p
    total_failed += f
    total_ignored += ig
    if f:
        for ln in tail.splitlines():
            if ln.startswith("failures:") and ln != "failures:":
                failed_names.append(ln)
        for ln in tail.splitlines():
            if ln.startswith("    "):
                failed_names.append(ln.strip())
    print(f"chunk {ci // N}: {p} passed, {f} failed, {ig} ignored (rc={r.returncode})")
    sys.stdout.flush()

print(f"MC-CLIENT UNION: {total_passed} passed, {total_failed} failed, {total_ignored} ignored")
sys.stdout.flush()

# THE FAST TRIO (the protocol / registry / gen banks)
for crate in ["mc-protocol", "mc-registry", "mc2rs-gen"]:
    r = run([CARGO, "test", "-p", crate])
    tail = r.stdout + r.stderr
    m = re.search(r"(\d+) passed", tail)
    p = int(m.group(1)) if m else 0
    m = re.search(r"(\d+) failed", tail)
    f = int(m.group(1)) if m else 0
    print(f"TRIO {crate}: {p} passed, {f} failed (rc={r.returncode})")
    sys.stdout.flush()
    if f:
        failed_names.append(f"{crate}: see log")

print("FAILED-NAMES:" if failed_names else "NO-FAILURES")
for n in failed_names[:20]:
    print(f"  {n}")
sys.stdout.flush()
