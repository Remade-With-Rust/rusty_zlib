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
WL=${*:-"c1 c6 c9 d6 k1 k6 s p6 pd"}
CARGO=$HOME/.cargo/bin/cargo
CORPUS=/mnt/f/coding/rusty_zlib/silesia-small.tar
mkdir -p /tmp/cg /tmp/cgtarget
export CARGO_TARGET_DIR=/tmp/cgtarget/$TAG
B=$CARGO_TARGET_DIR/release/housebench
rm -f "$B"   # a failed build must not leave the previous binary to be measured
(cd "$SRC/bench/housebench" && $CARGO build --release -q --bin housebench) || { echo "BUILD FAILED"; exit 1; }
[ -x "$B" ] || { echo "BUILD FAILED"; exit 1; }
[ -f /tmp/cg/silesia6.zlib ] || $B mk 6 $CORPUS /tmp/cg/silesia6.zlib
[ -f /tmp/cg/silesia1.zlib ] || $B mk 1 $CORPUS /tmp/cg/silesia1.zlib
run() {  # run <outfile> <args...> -> prints Ir
  valgrind --tool=callgrind --callgrind-out-file=$1 $B $(shift; echo "$@") 2>&1
}
irof() { echo "$1" | grep -o "refs: *[0-9,]*" | tr -d ', ' | cut -d: -f2; }
for w in $WL; do
  case $w in
    c*) args="c ${w#c} 1 $CORPUS" ;;
    k*) args="k ${w#k} @ $CORPUS" ;;   # k6 = 512 x 4 KiB compress calls at L6
    pd) args="pd @ $CORPUS" ;;         # pd = 163 x 12.8 KB decompress calls (PDF-sized)
    p*) args="p ${w#p} @ $CORPUS" ;;   # p6 = 163 x 12.8 KB compress calls at L6
    s*) args="kd @ $CORPUS" ;;         # s  = 512 x 4 KiB decompress calls
    d*) args="d 1 /tmp/cg/silesia${w#d}.zlib" ;;
  esac
  case $w in
    k*|s*|p*)
      # These modes prepare (compress the chunks) before the timed loop, so the census is
      # the exact difference of a 2-iteration and a 1-iteration run: one timed pass only.
      o1=$(run /tmp/cg/${TAG}_${w}_1.out $(echo $args | sed 's/@/1/'))
      o2=$(run /tmp/cg/${TAG}_$w.out $(echo $args | sed 's/@/2/'))
      ir=$(( $(irof "$o2") - $(irof "$o1") ))
      out=$o2 ;;
    *)
      out=$(run /tmp/cg/${TAG}_$w.out $args)
      ir=$(irof "$out") ;;
  esac
  par=$(echo "$out" | grep -o "out_len=[0-9]* fnv=[0-9a-f]*")
  echo "$TAG $w Ir=$ir $par"
done
