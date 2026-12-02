#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright © 2026 Josef H.B. Schneider <git@netpage.dk>
"""Link an aarch64 Rust binary with Zig, dropping an unsupported lld flag.

Rust's aarch64-unknown-linux-gnu target spec passes
``-Wl,--fix-cortex-a53-843419``. Zig's bundled lld rejects that optimization
flag. The argument can be on the command line or inside rustc's ``@response``
file, so both are filtered here.
"""
import os
import subprocess
import sys
import tempfile

BAD = "fix-cortex-a53-843419"
temporary = []


def filtered_response(path: str) -> str:
    with open(path, encoding="utf-8", errors="replace") as handle:
        lines = handle.readlines()
    handle = tempfile.NamedTemporaryFile(
        mode="w", encoding="utf-8", suffix=".rsp", delete=False
    )
    for line in lines:
        if BAD in line:
            continue
        handle.write(line)
    handle.close()
    temporary.append(handle.name)
    return "@" + handle.name


args = []
for arg in sys.argv[1:]:
    if BAD in arg:
        continue
    if arg.startswith("@") and os.path.isfile(arg[1:]):
        args.append(filtered_response(arg[1:]))
    else:
        args.append(arg)

try:
    status = subprocess.call(["zig", "cc", "-target", "aarch64-linux-gnu", *args])
finally:
    for path in temporary:
        try:
            os.unlink(path)
        except OSError:
            pass
raise SystemExit(status)
