#!/usr/bin/env bash
# run_gate_dev245_tail.sh — the dev-245 round's gate tail walk (the
# twelve windows the round's own session the step-wise walks banked:
# 1542/1560/1518/1736/1531/1549/1564/1553/1541/1579/1875/1451 passed,
# each rc=0): the FULL workspace run, the fast trio, the release build
# + the golden matrix. The log the /tmp/gate_dev245.log the tail wears.
set -uo pipefail
cd /home/z/my-project/rust-minecraft
LOG=/tmp/gate_dev245.log
: > "$LOG"
export PATH="$HOME/.cargo/bin:$PATH"

echo "== FULL WORKSPACE ==" | tee -a "$LOG"
cargo test --workspace 2>&1 | grep -E "test result|running |error" | tee -a "$LOG"

echo "== FAST TRIO ==" | tee -a "$LOG"
cargo test -p mc-protocol 2>&1 | grep "test result" | tee -a "$LOG"
cargo test -p mc-registry 2>&1 | grep "test result" | tee -a "$LOG"
cargo test -p mc2rs-gen 2>&1 | grep "test result" | tee -a "$LOG"

echo "== RELEASE + GOLDENS ==" | tee -a "$LOG"
cargo build --release -p mc-client -p mc2rs-pixel 2>&1 | tail -2 | tee -a "$LOG"
bash scripts/verify_goldens.sh 2>&1 | tail -24 | tee -a "$LOG"

echo "== DRIVER DONE ==" | tee -a "$LOG"
