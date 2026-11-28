#!/bin/sh
# Deterministic instruction census (instruction-counting skill): build housebench
# natively in WSL against a source tree and run callgrind over the fixed workload set.
#
#   wsl.exe -e sh /mnt/f/coding/rusty_zlib/bench/cg.sh <tag> [src_root] [workloads...]
#
# Prints one line per workload: tag workload Ir out_len fnv. The out_len+fnv is the
# work-parity anchor; it must match the baseline's line for the Ir to be comparable.
# Raw callgrind files land in /tmp/cg/<tag>_<workload>.out for line-level annotation.
set -e
TAG=$1
SRC=${2:-/mnt/f/coding/rusty_zlib}
shift 2 2>/dev/null || shift $#
WL=${*:-"c1 c6 c9 d6"}
CARGO=$HOME/.cargo/bin/cargo
CORPUS=/mnt/f/coding/rusty_zlib/silesia-small.tar
mkdir -p /tmp/cg /tmp/cgtarget
export CARGO_TARGET_DIR=/tmp/cgtarget/$TAG
(cd "$SRC/bench/housebench" && $CARGO build --release -q 2>&1 | grep -E "^error" && exit 1 || true)
B=$CARGO_TARGET_DIR/release/housebench
[ -x "$B" ] || { echo "BUILD FAILED"; exit 1; }
[ -f /tmp/cg/silesia6.zlib ] || $B mk 6 $CORPUS /tmp/cg/silesia6.zlib
[ -f /tmp/cg/silesia1.zlib ] || $B mk 1 $CORPUS /tmp/cg/silesia1.zlib
for w in $WL; do
  case $w in
    c*) args="c ${w#c} 1 $CORPUS" ;;
    d*) args="d 1 /tmp/cg/silesia${w#d}.zlib" ;;
  esac
  out=$(valgrind --tool=callgrind --callgrind-out-file=/tmp/cg/${TAG}_$w.out $B $args 2>&1)
  ir=$(echo "$out" | grep -o "refs: *[0-9,]*" | tr -d ', ' | cut -d: -f2)
  par=$(echo "$out" | grep -o "out_len=[0-9]* fnv=[0-9a-f]*")
  echo "$TAG $w Ir=$ir $par"
done
