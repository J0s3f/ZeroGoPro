#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright © 2026 Josef H.B. Schneider <git@netpage.dk>
"""Drive the real CardPuter panel/keyboard through the UI (demo camera)."""
import fcntl
import glob
import hashlib
import os
import struct
import subprocess
import time
from PIL import Image

UINPUT = "/dev/uinput"
UI_SET_EVBIT = 0x40045564
UI_SET_KEYBIT = 0x40045565
UI_DEV_SETUP = 0x405c5503
UI_DEV_CREATE = 0x5501
UI_DEV_DESTROY = 0x5502

KEYS = {
    "esc": 1, "1": 2, "2": 3, "3": 4, "enter": 28, "v": 47,
    "b": 48, "h": 35, "f": 33, "down": 108,
}

fd = os.open(UINPUT, os.O_WRONLY | os.O_NONBLOCK)
fcntl.ioctl(fd, UI_SET_EVBIT, 1)
for code in KEYS.values():
    fcntl.ioctl(fd, UI_SET_KEYBIT, code)
fcntl.ioctl(fd, UI_DEV_SETUP,
            struct.pack("HHHH80sI", 3, 0x1209, 1, 1, b"ZeroGoPro UI Test", 0))
fcntl.ioctl(fd, UI_DEV_CREATE)
time.sleep(0.8)

event = None
for path in sorted(glob.glob("/sys/class/input/event*/device/name")):
    if open(path).read().strip() == "ZeroGoPro UI Test":
        event = "/dev/input/" + path.split("/")[4]
if not event:
    raise SystemExit("virtual keyboard not found")


def sync():
    os.write(fd, struct.pack("llHHi", 0, 0, 0, 0, 0))


def tap(name):
    code = KEYS[name]
    os.write(fd, struct.pack("llHHi", 0, 0, 1, code, 1))
    sync()
    time.sleep(0.08)
    os.write(fd, struct.pack("llHHi", 0, 0, 1, code, 0))
    sync()
    time.sleep(0.35)


def snap(name):
    handle = os.open("/dev/fb0", os.O_RDONLY)
    data = os.read(handle, 320 * 170 * 2)
    os.close(handle)
    rgb = b"".join(
        bytes(((p >> 11 & 0x1F) * 8 + 4,
               ((p >> 5) & 0x3F) * 4 + 2,
               (p & 0x1F) * 8 + 4))
        for p in struct.unpack("<54400H", data)
    )
    path = f"/home/pi/zg-ui-{name}.png"
    Image.frombytes("RGB", (320, 170), rgb).save(path)
    return path, hashlib.sha256(rgb).hexdigest()


for path in glob.glob("/home/pi/zg-ui-*.png"):
    os.unlink(path)
with open("/home/pi/zg-ui.ini", "w") as handle:
    handle.write("camera_url=http://10.5.5.9:8080\nui_mode=basic\n"
                 "auto_wifi=false\nrestore_wifi_on_exit=false\n")
os.chmod("/home/pi/zg-ui.ini", 0o600)
env = {**os.environ, "HOME": "/home/pi"}
proc = subprocess.Popen(
    ["/home/pi/zerogopro", "--demo", "--ui", "basic", "--kbd", event,
     "--config", "/home/pi/zg-ui.ini", "--exit-after-ms", "12000"],
    stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, env=env)
time.sleep(1.2)
shots = {}
shots["basic"] = snap("basic")
tap("v")
shots["advanced"] = snap("advanced")
tap("2")
shots["presets"] = snap("presets")
tap("b")
shots["pairing"] = snap("pairing")
tap("esc")
tap("h")
shots["help"] = snap("help")
out, _ = proc.communicate(timeout=8)
fcntl.ioctl(fd, UI_DEV_DESTROY)
os.close(fd)
hashes = {name: digest for name, (_, digest) in shots.items()}
if len(set(hashes.values())) != len(hashes):
    raise SystemExit(f"UI screens are not distinct: {hashes}")
for name, (path, _) in shots.items():
    print(f"PASS ui-{name:<16} {path} {os.path.getsize(path)} bytes")
print("UI SMOKE OK")
