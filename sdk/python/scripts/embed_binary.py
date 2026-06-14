#!/usr/bin/env python3
"""Copy a built spendwall-daemon (and optionally the spendwall CLI) binary into
the package's _bin/ dir so the wheel embeds it. Usage:

    python scripts/embed_binary.py /path/to/dir-containing-binaries

Looks for `spendwall-daemon` (required) and `spendwall` (optional) in the given
directory and copies them to spendwall/_bin/, preserving the executable bit.
"""
import os
import shutil
import stat
import sys

PKG_BIN = os.path.join(
    os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "spendwall", "_bin"
)


def main(src_dir: str) -> int:
    os.makedirs(PKG_BIN, exist_ok=True)
    copied = []
    for name in ("spendwall-daemon", "spendwall"):
        src = os.path.join(src_dir, name)
        if not os.path.isfile(src):
            if name == "spendwall-daemon":
                print(f"error: required binary {src} not found", file=sys.stderr)
                return 1
            continue
        dst = os.path.join(PKG_BIN, name)
        shutil.copy2(src, dst)
        os.chmod(dst, os.stat(dst).st_mode | stat.S_IEXEC | stat.S_IXGRP | stat.S_IXOTH)
        copied.append(name)
    print(f"embedded into {PKG_BIN}: {', '.join(copied)}")
    return 0


if __name__ == "__main__":
    if len(sys.argv) != 2:
        print(__doc__, file=sys.stderr)
        sys.exit(2)
    sys.exit(main(sys.argv[1]))
