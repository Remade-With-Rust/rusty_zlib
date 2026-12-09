"""CPython zlib oracle for bench/madler-diff.

Usage: python -I py_oracle.py DIR TAG

Reads DIR/inputs/*.bin (written by `cargo run --release -- write-inputs DIR`) and writes, for
each input, level in LEVELS and wbits in WBITS, into DIR/out-TAG/:
  NAME.L.WB.compress  zlib.compress(data, L, WB)
  NAME.L.WB.cobj      c = zlib.compressobj(L, zlib.DEFLATED, WB, 8, 0); c.compress(data) + c.flush()
  NAME.L.WB.chunked   the same with c.compress() called on chunks of CHUNKS sizes (cycled)
  NAME.L.gzpayload    gzip.compress(data, L, mtime=0)[10:-8] for L in (6, 9): the raw deflate
                      stream inside the gzip module's container
and DIR/out-TAG/VERSION. Then `cargo run --release -- check-oracle DIR TAG [OS_CODE]` compares.
"""

import gzip
import os
import sys
import zlib

LEVELS = (0, 1, 6, 9)
WBITS = (-15, 15, 31)
CHUNKS = (1, 7, 4500, 65536, 100000, 3)  # keep in sync with CHUNKS in src/main.rs


def main():
    root, tag = sys.argv[1], sys.argv[2]
    src = os.path.join(root, "inputs")
    out = os.path.join(root, "out-" + tag)
    os.makedirs(out, exist_ok=True)

    def put(name, data):
        with open(os.path.join(out, name), "wb") as f:
            f.write(data)

    put(
        "VERSION",
        (
            "python %s; zlib.ZLIB_VERSION %s; ZLIB_RUNTIME_VERSION %s\n"
            % (sys.version.split()[0], zlib.ZLIB_VERSION, zlib.ZLIB_RUNTIME_VERSION)
        ).encode(),
    )
    for fn in sorted(os.listdir(src)):
        if not fn.endswith(".bin"):
            continue
        name = fn[:-4]
        with open(os.path.join(src, fn), "rb") as f:
            data = f.read()
        for level in LEVELS:
            for wb in WBITS:
                stem = "%s.%d.%d" % (name, level, wb)
                put(stem + ".compress", zlib.compress(data, level, wb))
                c = zlib.compressobj(level, zlib.DEFLATED, wb, 8, 0)
                put(stem + ".cobj", c.compress(data) + c.flush())
                c = zlib.compressobj(level, zlib.DEFLATED, wb, 8, 0)
                parts, pos, k = [], 0, 0
                while pos < len(data):
                    n = min(CHUNKS[k % len(CHUNKS)], len(data) - pos)
                    parts.append(c.compress(data[pos : pos + n]))
                    pos += n
                    k += 1
                parts.append(c.flush())
                put(stem + ".chunked", b"".join(parts))
            if level in (6, 9):
                g = gzip.compress(data, compresslevel=level, mtime=0)
                put("%s.%d.gzpayload" % (name, level), g[10:-8])
    print("wrote", out)


if __name__ == "__main__":
    main()
