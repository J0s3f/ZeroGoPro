#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright © 2026 Josef H.B. Schneider <git@netpage.dk>
# Build dist/zerogopro_<version>_arm64.deb from an already-built aarch64 binary.
set -eu
cd "$(dirname "$0")/.."
VERSION="${VERSION:-0.1.4}"
ARCH="arm64"
BIN="${BIN:-target/aarch64-unknown-linux-gnu/release/zerogopro}"
ROOT="dist/zerogopro_${VERSION}_${ARCH}"

if [ ! -f "$BIN" ]; then
    echo "missing binary: $BIN (build it first)" >&2
    exit 1
fi

rm -rf "$ROOT"
mkdir -p "$ROOT/DEBIAN" \
         "$ROOT/usr/bin" \
         "$ROOT/usr/share/APPLaunch/applications" \
         "$ROOT/usr/share/APPLaunch/share/images" \
         "$ROOT/usr/share/doc/zerogopro" \
         "$ROOT/etc/sudoers.d"

install -m 755 "$BIN" "$ROOT/usr/bin/zerogopro"
install -m 440 packaging/zerogopro.sudoers "$ROOT/etc/sudoers.d/zerogopro"
install -m 644 packaging/zerogopro.desktop \
    "$ROOT/usr/share/APPLaunch/applications/zerogopro.desktop"
install -m 644 assets/images/zerogopro.png \
    "$ROOT/usr/share/APPLaunch/share/images/zerogopro.png"
install -m 644 README.md DESIGN.md LICENSE THIRD-PARTY-LICENSES.md \
    "$ROOT/usr/share/doc/zerogopro/"
install -m 644 packaging/copyright "$ROOT/usr/share/doc/zerogopro/copyright"

SIZE="$(du -sk "$ROOT/usr" | cut -f1)"
sed -e "s/^Version:.*/Version: $VERSION/" \
    -e "s/^Installed-Size:.*/Installed-Size: $SIZE/" packaging/control \
    > "$ROOT/DEBIAN/control"
if ! grep -q '^Installed-Size:' "$ROOT/DEBIAN/control"; then
    printf 'Installed-Size: %s\n' "$SIZE" >> "$ROOT/DEBIAN/control"
fi
# CI passes the glibc version the binary really needs.
if [ -n "${LIBC_MIN:-}" ]; then
    sed -i "s/libc6 (>= [0-9.]*)/libc6 (>= $LIBC_MIN)/" "$ROOT/DEBIAN/control"
fi
# Set the version even if packaging/control changes format later.
sed -i "s/^Version:.*/Version: $VERSION/" "$ROOT/DEBIAN/control"
dpkg-deb --build --root-owner-group "$ROOT" "dist/zerogopro_${VERSION}_${ARCH}.deb"
echo "built dist/zerogopro_${VERSION}_${ARCH}.deb"
