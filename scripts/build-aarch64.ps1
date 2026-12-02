# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright © 2026 Josef H.B. Schneider <git@netpage.dk>
# Cross-build the Cardputer Zero (aarch64, glibc) binary on Windows.
# Requires: rustup target add aarch64-unknown-linux-gnu, Zig in PATH.
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$linker = Join-Path $PSScriptRoot "zig-link-aarch64.cmd"
$env:CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER = $linker
rustup target add aarch64-unknown-linux-gnu | Out-Null
cargo build --release --target aarch64-unknown-linux-gnu
Write-Host "Built: target/aarch64-unknown-linux-gnu/release/zerogopro"
