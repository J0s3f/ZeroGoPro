#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright © 2026 Josef H.B. Schneider <git@netpage.dk>
set -eu
PATH=/usr/sbin:/usr/bin:/sbin:/bin
export PATH

case "$#:${1-}" in
    0:|1:--remove) ;;
    *) printf '%s\n' 'Usage: sudo zerogopro-wifi-setup [--remove]' >&2; exit 2 ;;
esac
if [ "$(id -u)" -ne 0 ]; then
    printf '%s\n' 'Run this command with sudo.' >&2
    exit 1
fi

rule=/etc/sudoers.d/zerogopro
# sudo ignores names containing a dot while the candidate is staged.
candidate=$(mktemp /etc/sudoers.d/.zerogopro.XXXXXXXX)
trap 'rm -f -- "$candidate"' EXIT
trap 'exit 1' HUP INT TERM
cat >"$candidate" <<'EOF'
# Allow the Cardputer's network users to manage only ZeroGoPro's client interface.
%netdev ALL=(root) NOPASSWD: /usr/sbin/iw ^dev [a-zA-Z0-9][-a-zA-Z0-9_.]* interface add zerogopro-wifi type managed$, \
    /usr/sbin/iw dev zerogopro-wifi del
EOF

if [ -L "$rule" ] || { [ -e "$rule" ] && { [ ! -f "$rule" ] || ! cmp -s -- "$rule" "$candidate"; }; }; then
    printf '%s\n' "Existing rule $rule differs. Review it with visudo." >&2
    exit 1
fi

if [ "${1-}" = --remove ]; then
    # An active camera link must be released while this authenticated helper
    # can still remove its virtual interface.
    if [ -f "$rule" ] && [ -d /sys/class/net/zerogopro-wifi/phy80211 ]; then
        /usr/sbin/iw dev zerogopro-wifi del
    fi
    rm -f -- "$rule"
    printf '%s\n' 'ZeroGoPro virtual Wi-Fi permission removed.'
else
    chown root:root -- "$candidate"
    chmod 0440 -- "$candidate"
    visudo -c -q -f "$candidate"
    mv -fT -- "$candidate" "$rule"
    printf '%s\n' 'ZeroGoPro virtual Wi-Fi permission enabled for netdev members.'
fi
