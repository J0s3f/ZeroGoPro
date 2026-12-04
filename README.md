# ZeroGoPro

[![Build](https://github.com/J0s3f/ZeroGoPro/actions/workflows/build.yml/badge.svg)](https://github.com/J0s3f/ZeroGoPro/actions/workflows/build.yml)

Pocket remote control for GoPro cameras on the **M5Stack Cardputer Zero**.
ZeroGoPro is a native aarch64 Linux app written in Rust for the Cardputer's
320x170 screen and TCA8418 keyboard. It controls the camera over **Bluetooth
LE**, **USB** (the camera's wired USB-C network) or **Wi-Fi**, using the
[Open GoPro API](https://gopro.github.io/OpenGoPro/): start/stop recording,
take photos, switch modes and presets, live preview, browse and download
media, locate the camera, and keep it awake.

> **Trademarks and affiliation.** GoPro, HERO and the GoPro logo are
> trademarks or registered trademarks of GoPro, Inc. **All rights to the GoPro
> name and marks belong to GoPro, Inc.** ZeroGoPro is an independent community
> project. It is not affiliated with, endorsed by or sponsored by GoPro, Inc.
> The name only states which cameras the app works with; it uses no GoPro
> logos or artwork. The app talks to cameras through GoPro's publicly
> documented Open GoPro interface.

![ZeroGoPro Basic interface](store/screenshots/basic-recording.png)
![ZeroGoPro live preview](store/screenshots/preview.png)

## Links: BLE, USB, Wi-Fi

The header shows the active links (`BLE`, `USB`, `WIFI`, `B+W`, ...). They are
combined automatically:

* **BLE** (the default): pair once, then record, stop, switch mode and take
  photos without any network setup.
* **BLE to Wi-Fi upgrade**: pressing `F` (preview) or opening media starts the
  camera's access point over BLE. The default **Additional** mode keeps regular
  Wi-Fi connected and uses an idle adapter or creates a second client on the
  selected adapter. A temporary profile routes only `10.5.5.9` to the camera.
* **USB**: plug the camera in with USB-C. Press `U` to look for it; it needs no
  pairing and no Wi-Fi.
* **Wi-Fi only**: join the camera's AP by hand on the Wi-Fi page (`W`).

## Two interfaces, one app

* **Basic** — one large status panel and one primary action. Space records or
  shoots; `1/2/3` switch video, photo and time-lapse; `L` locates the camera.
* **Advanced** — five keyboard pages: **Live**, **Presets**, **Media**,
  **Wi-Fi**, **Setup**. `V` switches between Basic and Advanced at any time
  (the choice is remembered).

Both are designed for 320x170: no touch, no pointer, no scrolling chrome. Every
list is selected with Up/Down and opened with Enter.

| Key | Action |
| --- | --- |
| `Space` / `Enter` | shutter (record / stop / photo); open the selected row |
| `1`-`5` | pages in Advanced; modes in Basic (`1` video, `2` photo, `3` lapse, `4` Wi-Fi) |
| `Tab` / `Shift+Tab` | next / previous page |
| `V` | Basic / Advanced |
| `W` | Wi-Fi page |
| `P` / `M` | Presets / Media page (Advanced) |
| `F` | live preview (needs USB or Wi-Fi; upgrades BLE to Wi-Fi) |
| `B` | Bluetooth: scan, pair, connect |
| `U` | look for a USB-connected camera |
| `L` | locate camera (beep/flash) |
| `R` | refresh camera / presets / media / Wi-Fi scan |
| `G` | next preset group |
| `H` or `?` | key help |
| `Esc` | back; **hold 1.5 s** on Live to exit |
| `Fn+P` (F12/SysRq) | save a PNG screenshot to `~` |

On the Cardputer, `Fn+F/Z/X/C` are the arrow keys. Plain `F/Z/X/C` stay letters
so Wi-Fi passwords and URLs can be typed. Outside text fields they are also
accepted as arrows for one-handed use.

## Requirements

* Cardputer Zero (CM0, Debian 13, aarch64) with NetworkManager. Optional
  Wi-Fi rights enable a second client on the same radio.
* A GoPro with the Open GoPro API. Developed and tested on a **HERO13 Black**;
  HERO9 Black and newer should work, and older models fall back to the legacy
  shutter/status endpoints (untested).
* Pair the camera once over BLE (`B` -> select -> pair; put the camera in
  pairing mode). Without BLE, enable the camera's Wi-Fi AP by hand (camera menu
  or GoPro Quik) or connect it by USB.
* USB-C power is recommended while the Wi-Fi radio is active.
* `ffmpeg` is only needed as a fallback for the live preview (and for the normal
  stream on a HERO13).

## Install

Download the arm64 `.deb` from the
[latest release](https://github.com/J0s3f/ZeroGoPro/releases/latest) (or build
it, see below) and install it on the Cardputer Zero:

```sh
sudo apt install ./zerogopro_0.2.0_arm64.deb
```

`apt` pulls in NetworkManager, BlueZ, `iw` and `sudo`. It recommends
`ffmpeg` as a preview fallback.

The package installs:

```text
/usr/bin/zerogopro
/usr/bin/zerogopro-wifi-setup
/usr/share/APPLaunch/applications/zerogopro.desktop
/usr/share/APPLaunch/share/images/zerogopro.png
/usr/share/doc/zerogopro/README.md
```

Open **ZeroGoPro** from APPLaunch. If APPLaunch caches its app list, restart it:

```sh
systemctl --user restart APPLaunch.service
```

### Enable a second Wi-Fi client on the same radio

When a GoPro connection first needs a second client on the same radio,
ZeroGoPro offers to enable Wi-Fi rights. Choose **Yes** and enter your
Cardputer sudo password to continue the connection. **Never ask** saves
your choice. Open **Setup → Wi-Fi Rights** at any time to enable or remove
the permission with your sudo password.

An idle Wi-Fi adapter, Exclusive mode, USB-C and Bluetooth work without
this permission. To manage it from Terminal or SSH, use:

```sh
sudo zerogopro-wifi-setup
```

The setup allows users in `netdev` to create and delete only the
dedicated `zerogopro-wifi` interface from APPLaunch.

To revoke the permission, run `sudo zerogopro-wifi-setup --remove` before
uninstalling the app.

The same ARM64 package can be submitted to the CardputerZero Store. Its
installation places the setup command under `/usr/bin` and leaves the
system's sudo policy to the administrator.

## First run

**Bluetooth (recommended)**

1. Put the camera in pairing mode: *Preferences -> Connections -> Connect
   Device -> GoPro Quik App*.
2. On the Cardputer, open **ZeroGoPro** and press `B`. Select the camera and
   press `Enter` to pair. Pairing is remembered.
3. Press `Space` to record. Press `F` for the live preview; the app brings up
   the camera's Wi-Fi by itself.

**USB**: connect the camera with USB-C, wait a few seconds (or press `U`), then
use it like any other link. No pairing is needed.

**Wi-Fi only**

1. Enable the camera's Wi-Fi access point.
2. Open `W` (Wi-Fi) -> `R` (scan), select the `GoPro ...` network, press
   `Enter`, and type the password shown by the camera.
3. ZeroGoPro joins the AP through its camera interface and probes
   `http://10.5.5.9:8080`.

If the camera is reachable at another address (e.g. it joined your home
network), set it under **Setup -> Camera URL** or at launch:

```sh
zerogopro --camera http://192.168.1.50:8080
```

The default camera URL is `http://10.5.5.9:8080`.

### Downloads

`Media -> Enter` downloads the selected clip or photo to:

```text
~/Downloads/ZeroGoPro/
```

Downloads run on their own thread, so status polling and keep-alive continue.
`Esc` cancels; the partial file is removed. Grouped media (bursts, lapses) are
listed but cannot be downloaded as a single file.

### Camera Wi-Fi settings

| Setup option | Availability and behavior |
| --- | --- |
| **Wi-Fi Mode** | Always available. **Additional** is the default and keeps existing connections. **Exclusive** switches the selected adapter to the camera and restores its previous connection when the camera link closes. |
| **Wi-Fi Adapter** | Appears when multiple adapters are detected. The built-in adapter is the default and is used while the selected USB adapter is unplugged. |
| **Wi-Fi Band** | Appears when the selected adapter supports both bands. Choose 5 GHz (default) or 2.4 GHz. A single-band adapter uses its available band. |

Settings apply to the next camera Wi-Fi connection. In **Additional** mode an
idle USB adapter connects directly. An adapter already on another network needs
driver support for a second Wi-Fi client. Use an idle adapter to keep the
existing connection when the selected driver supports only one client.

During an automatic upgrade, ZeroGoPro checks which bands the GoPro supports
in its current region. It uses the other band if the preferred one is excluded
and both devices support the alternative. If there is no shared band, the app
shows a warning and leaves the existing network and Bluetooth link in place.

### Configuration file

`~/.config/zerogopro/config.ini` (or `$XDG_CONFIG_HOME/zerogopro/config.ini`)
is created on first change:

```ini
camera_url=http://10.5.5.9:8080
ui_mode=basic
poll_ms=1000
keep_alive=true
restore_wifi_on_exit=true
camera_wifi_exclusive=false
camera_wifi_band=5
wifi_ssid=GoPro 1234
wifi_password=...
previous_ssid=HomeNet
```

The file is written with mode **0600** because it can contain a Wi-Fi password.
Clear the saved password from **Setup -> Saved password**. The password is also
passed to `nmcli` as a command argument for the duration of the connect, which
is visible to root and `ps`; this is a single-user handheld, but it is a real
limit. Use `Setup -> Camera URL` or SSH for everything else.

## Build

### Linux (native or cross)

```sh
rustup target add aarch64-unknown-linux-gnu
sudo apt-get install gcc-aarch64-linux-gnu
CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc \
    cargo build --release --target aarch64-unknown-linux-gnu
```

### Windows (cross with Zig)

Requires Rust, the `aarch64-unknown-linux-gnu` target and Zig in `PATH`.

```powershell
powershell -ExecutionPolicy Bypass -File scripts/build-aarch64.ps1
```

The script points Cargo at `scripts/zig-link-aarch64.cmd`, which filters the
`--fix-cortex-a53-843419` linker flag that Zig's LLD does not accept.

### Package

With the binary already built:

```sh
sh scripts/package-deb.sh
```

On Windows, use the WSL container that has `dpkg-deb`:

```sh
wslc run --rm -v "$PWD":/src -w /src debian:trixie-slim sh scripts/package-deb.sh
```

The result is `dist/zerogopro_0.2.0_arm64.deb`.

After changing dependencies, regenerate the bundled third-party notices with
`python3 scripts/gen-third-party.py` (needs `cargo`).

## Test

```sh
cargo test
```

Host tests cover HTTP framing (Content-Length and chunked), JSON parsing for
camera state/presets/media, config round-trips and permissions, PNG output, the
key map, and every UI page. Hardware-specific tests are compiled for Linux and
are also run on the device with a cross-compiled test binary.

Manual/device verification used in this repository:

* aarch64 cross-build runs on the Cardputer Zero;
* framebuffer opens `/dev/fb_lcd` at 320x170 and evdev finds the TCA8418;
* every page and dialog rendered on the real panel;
* a virtual evdev keyboard exercised V/page navigation, URL text input
  (`z/x/c/f` included), and key release handling;
* a mock Open GoPro server exercised state polling, keep-alive, record/stop,
  media listing, a 200 KB download to `~/Downloads/ZeroGoPro`, and preset load;
* the built-in adapter and two 2.4 GHz USB adapters delivered a live preview
  while the regular Wi-Fi remained connected in Additional mode. The USB
  Exclusive test also confirmed restoration of the previous USB connection.
  [Hardware test details](https://github.com/J0s3f/ZeroGoPro/blob/main/tests/hardware/README.md)

## Limits

* The preview needs a USB or Wi-Fi link (not BLE alone) and the camera must not
  be recording. By default it uses the camera's webcam mode (720p H.264), which
  the SoC decodes and scales in hardware: about 19 fps for 12 % of one core. In
  **Setup -> PREVIEW** you can switch to the camera's normal preview stream; a
  HERO13 sends 1080p HEVC there, which can only be decoded in software by
  `ffmpeg` (about 6-7 fps, a full core). Without the hardware nodes the preview
  falls back to `ffmpeg`. `ZEROGOPRO_DECODER=sw` forces software decoding and
  `ffmpeg-hw` skips the native pipeline.
* In the Advanced interface `G` only changes which preset group is shown;
  load a preset to change the camera mode, or use `1`/`2`/`3` in Basic.
* `ZEROGOPRO_TRACE=1` prints a timestamped log of keys, commands and camera
  events to stderr; `ZEROGOPRO_DEBUG_PREVIEW=1` logs the preview pipeline.
* No camera power-off or SD-card format (deliberately avoided).
* One camera at a time; one download at a time.
* Open GoPro HTTP is plain HTTP on the local link; there is no TLS.
* Basic status uses the numeric status IDs published by GoPro. A camera that
  omits some IDs shows `--` for those fields but control still works.

## License and trademarks

Copyright © 2026 Josef H.B. Schneider <git@netpage.dk>

ZeroGoPro is free software: you can redistribute it and/or modify it under the
terms of the GNU Affero General Public License as published by the Free
Software Foundation, either version 3 of the License, or (at your option) any
later version (`AGPL-3.0-or-later`, see [LICENSE](LICENSE)). It is distributed
in the hope that it will be useful, but WITHOUT ANY WARRANTY; without even the
implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.

Every source file carries an `SPDX-License-Identifier` header. The Rust
crates the binary links (including the `font8x8` bitmap font, MIT, Copyright
(c) 2017 Joaquin Rosales) are all MIT, Apache-2.0, Unlicense or Unicode-3.0
licensed, which are compatible with the AGPL; their notices are in
[THIRD-PARTY-LICENSES.md](THIRD-PARTY-LICENSES.md). `ffmpeg`, NetworkManager
and BlueZ are only run as separate programs and are not part of this work.

GoPro, HERO and the GoPro logo are trademarks or registered trademarks of
GoPro, Inc. All rights to the GoPro name and marks belong to GoPro, Inc. This
project is not affiliated with, endorsed by or sponsored by GoPro, Inc. Open
GoPro is GoPro's public developer interface; this project is an independent
client of it.
