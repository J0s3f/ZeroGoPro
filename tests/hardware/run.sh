#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright © 2026 Josef H.B. Schneider <git@netpage.dk>
# Real-hardware test runner for ZeroGoPro.
#
# Defaults to the CardPuter Zero on Ethernet (independent of Wi-Fi switching).
#   ZEROGOPRO_HOST=pi@cardputerzero.local sh tests/hardware/run.sh --address <MAC>
#
# Prerequisites:
#   * camera powered on, BLE paired (or pass --pair while it is in pairing mode)
#   * camera HTTP reachable over Wi-Fi/USB for the network stages
#   * Ethernet SSH so joining the camera AP cannot cut the shell
set -eu
cd "$(dirname "$0")/../.."
HOST="${ZEROGOPRO_HOST:-pi@cardputerzero.local}"
BIN="target/aarch64-unknown-linux-gnu/release/zerogopro-hwtest"

if [ ! -f "$BIN" ] || [ "${ZEROGOPRO_REBUILD:-0}" = "1" ]; then
    cargo build --release --target aarch64-unknown-linux-gnu --bin zerogopro-hwtest
fi
scp -q "$BIN" "$HOST:/tmp/zerogopro-hwtest"
# Run inside the user service manager, like an app started by APPLaunch.
# NetworkManager's polkit rule only lets `pi` add Wi-Fi profiles from a local
# session, never from a plain SSH login.
ssh "$HOST" "chmod +x /tmp/zerogopro-hwtest; systemd-run --user --wait --pipe -q /tmp/zerogopro-hwtest $*"
