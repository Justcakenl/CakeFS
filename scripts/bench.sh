#!/usr/bin/env bash
# Benchmark cakefs against other disk-usage tools with hyperfine.
# Usage: scripts/bench.sh [DIR]   (DIR defaults to $HOME)
# Env:   BENCH_TOOLS_DIR  extra directory with tool binaries (searched before PATH)
#        SM_BIN           cakefs binary (default: target/release/cakefs)
#        BENCH_OUT        results directory (default: bench-results)
# Tools that are not installed are skipped with a message.
set -euo pipefail

cd "$(dirname "$0")/.."
DIR="${1:-$HOME}"
SM_BIN="${SM_BIN:-$PWD/target/release/cakefs}"
OUT="${BENCH_OUT:-bench-results}"

if ! command -v hyperfine >/dev/null 2>&1; then
    echo "hyperfine is not installed; cannot benchmark." >&2
    exit 1
fi
if [ ! -x "$SM_BIN" ]; then
    echo "Binary not found: $SM_BIN (run: cargo build --release)" >&2
    exit 1
fi

# Look for a tool in BENCH_TOOLS_DIR first, then in PATH. Prints the path or nothing.
find_tool() {
    local name="$1"
    if [ -n "${BENCH_TOOLS_DIR:-}" ]; then
        local hit
        hit="$(find "$BENCH_TOOLS_DIR" -type f -name "$name" -perm -u+x 2>/dev/null | head -n1)"
        if [ -n "$hit" ]; then
            echo "$hit"
            return
        fi
    fi
    command -v "$name" 2>/dev/null || true
}

mkdir -p "$OUT"
declare -a CMDS=()
add() {
    local name="$1" bin="$2" cmd="$3"
    if [ -z "$bin" ]; then
        echo "skip: $name (not installed)"
        return
    fi
    CMDS+=("$cmd")
}

SM_TOOL="$SM_BIN"
add "cakefs" "$SM_TOOL" "'$SM_TOOL' -s '$DIR'"
add "cakefs --apparent-size" "$SM_TOOL" "'$SM_TOOL' -s --apparent-size '$DIR'"
add "du" "$(command -v du)" "du -sB1 '$DIR'"

DISKUS="$(find_tool diskus)"; add diskus "$DISKUS" "'$DISKUS' '$DIR'"
PDU="$(find_tool pdu)";       add pdu "$PDU" "'$PDU' '$DIR'"
DUST="$(find_tool dust)";     add dust "$DUST" "'$DUST' -d 0 '$DIR'"
GDU="$(find_tool gdu)";       add gdu "$GDU" "'$GDU' -n -p -o /dev/null '$DIR'"
NCDU="$(find_tool ncdu)";     add ncdu "$NCDU" "'$NCDU' -0 -o /dev/null '$DIR'"

if [ "${#CMDS[@]}" -eq 0 ]; then
    echo "Nothing to benchmark." >&2
    exit 1
fi

hyperfine -w 2 -r 8 -i \
    --export-markdown "$OUT/results.md" \
    --export-json "$OUT/results.json" \
    "${CMDS[@]}"
echo "Results: $OUT/results.md"
