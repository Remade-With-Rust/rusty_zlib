#!/bin/sh
# Deterministic instruction census (instruction-counting skill): build housebench natively in
# WSL against a source tree and run callgrind over a workload set.
#
#   wsl.exe -e sh /mnt/f/coding/rusty_zlib/bench/cg.sh <tag> <src_root> [workloads...]
#
# Workloads are <mode><level>[:<data>], and data is text (default), png or incomp:
#   c6 compress, x6 the same with the dense levels, w6 through write::ZlibEncoder,
#   d6 decompress data compressed at level 6, r6 the same through read::ZlibDecoder,
#   k6 / s 4 KiB streams, p6 / pd 12.8 KB streams (compress / decompress).
# One line per workload: tag workload Ir out_len fnv. out_len and fnv are the work-parity
# anchor: they must match the baseline's line for the Ir to be comparable.
# Raw callgrind files: /tmp/cg/<tag>_<workload>.out
# DATA is a folder with the files `text`, `png` and `incomp`.
set -e
TAG=$1
SRC=${2:-/mnt/f/coding/rusty_zlib}
shift 2 2>/dev/null || shift $#
WL=${*:-"c1 c3 c6 c9 c1:png c4:png c6:png c6:incomp c9:incomp d6 d1 d6:png d6:incomp k1 k6 s p6 pd x1:png x6 r6 w6"}
DATA=${DATA:-/tmp/cg/data}
CARGO=$HOME/.cargo/bin/cargo
mkdir -p /tmp/cg /tmp/cgtarget
export CARGO_TARGET_DIR=/tmp/cgtarget/$TAG
B=$CARGO_TARGET_DIR/release/housebench
rm -f "$B"   # a failed build must not leave the previous binary to be measured
# One build at a time across everyone who uses this script.
(cd "$SRC/bench/housebench" && flock /tmp/cg/build.lock "$CARGO" build -j2 --release -q --bin housebench) || { echo "BUILD FAILED"; exit 1; }
[ -x "$B" ] || { echo "BUILD FAILED"; exit 1; }

one() {  # one <workload>
  w=$1; m=${w%%:*}; data=text; [ "$m" = "$w" ] || data=${w#*:}
  in=$DATA/$data; mode=$(echo $m | cut -c1); level=$(echo $m | cut -c2-)
  dense=; f=/tmp/cg/${TAG}_$(echo $w | tr : _).out
  z=$DATA/$data.$level.zlib
  case $m in
    pd) args="pd @ $in" ;;
    s)  args="kd @ $in" ;;
    x*) args="c $level 1 $in"; dense=1 ;;
    c*|w*) args="$mode $level 1 $in" ;;
    k*|p*) args="$mode $level @ $in" ;;
    d*|r*) args="$mode 1 $z"
      [ -f $z ] || { "$B" mk $level $in $z.$$ && mv $z.$$ $z; } ;;
    *) echo "bad workload $w"; exit 1 ;;
  esac
  cg() { env ${dense:+HB_DENSE=1} valgrind --tool=callgrind --callgrind-out-file=$1 "$B" $2 2>&1; }
  irof() { echo "$1" | grep -o "refs: *[0-9,]*" | tr -d ', ' | cut -d: -f2; }
  case "$args" in
    *@*)
      # These modes prepare before the timed loop, so take the exact difference between two
      # iterations and one: a single timed pass.
      o1=$(cg $f.1 "$(echo "$args" | sed 's/@/1/')"); o2=$(cg $f "$(echo "$args" | sed 's/@/2/')")
      ir=$(( $(irof "$o2") - $(irof "$o1") )); out=$o2 ;;
    *) out=$(cg $f "$args"); ir=$(irof "$out") ;;
  esac
  echo "$TAG $w Ir=$ir $(echo "$out" | grep -o "out_len=[0-9]* fnv=[0-9a-f]*")"
}
# Counts do not depend on what else runs, so a few at a time is safe.
n=0
for w in $WL; do
  one $w & n=$((n+1))
  [ $((n % ${JOBS:-4})) -eq 0 ] && wait
done
wait
