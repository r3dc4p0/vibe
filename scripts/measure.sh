#!/bin/sh
# Reproducible startup measurement.
#
# The number in the README and on the website is the whole process: spawn,
# dynamic linking, configuration, terminal setup, one frame, teardown. That is
# what a user feels when they run `vibe`, and it is the only figure that can be
# reproduced from a clean checkout without a benchmark harness.
#
# `--smoke` starts, draws exactly one frame and exits, and it refuses to run
# without a terminal — so the run is wrapped in a pseudo-terminal.
#
# Usage:  ./scripts/measure.sh [runs]
# Output: one line per run, then the median and the spread.
set -eu

runs=${1:-25}
cd "$(dirname "$0")/.."

cargo build --release --quiet

# Ask cargo where it put the binary instead of assuming `./target`: a
# CARGO_TARGET_DIR in the environment is honoured by the build, and a script
# that then times a different, older binary would publish a number for code
# that is not in the tree.
target_dir=$(cargo metadata --format-version 1 --no-deps \
    | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')
bin="$target_dir/release/vibe"

if [ ! -x "$bin" ]; then
    echo "no release binary at $bin" >&2
    exit 1
fi

# Warm the page cache: the first run after a build reads a file the kernel has
# never seen, which measures the disk rather than the editor.
script -q /dev/null "$bin" --smoke >/dev/null 2>&1 || true

tmp=$(mktemp)
trap 'rm -f "$tmp"' EXIT

i=0
while [ "$i" -lt "$runs" ]; do
    # `time` is not portable; python3 is, and it can read a monotonic clock.
    python3 - "$bin" >>"$tmp" <<'PY'
import os, subprocess, sys, time

bin = sys.argv[1]
start = time.perf_counter()
subprocess.run(
    ["script", "-q", "/dev/null", bin, "--smoke"],
    stdout=subprocess.DEVNULL,
    stderr=subprocess.DEVNULL,
    check=False,
)
print(f"{(time.perf_counter() - start) * 1000:.1f}")
PY
    i=$((i + 1))
done

sort -n "$tmp" | python3 -c '
import sys
values = [float(line) for line in sys.stdin if line.strip()]
if not values:
    sys.exit("no samples")
median = values[len(values) // 2]
p95 = values[min(len(values) - 1, int(len(values) * 0.95))]
print(f"runs={len(values)}  min={values[0]:.1f} ms  median={median:.1f} ms  "
      f"p95={p95:.1f} ms  max={values[-1]:.1f} ms")
'

echo
echo "Machine: $(sysctl -n machdep.cpu.brand_string 2>/dev/null || uname -m), $(uname -s) $(uname -r)"
echo "Method: process spawn to exit, one frame drawn, median of $runs runs, warm page cache."
