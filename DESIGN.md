# ZeroGoPro design

## Goal

A complete GoPro remote that is comfortable on a 320x170 keyboard-only handheld
and still exposes the useful parts of the Open GoPro HTTP API. One binary, no
runtime besides glibc and NetworkManager, and no desktop toolkit.

## Layers

| Layer | Path | Responsibility |
| --- | --- | --- |
| CLI / demo render | `src/app.rs` | Argument parsing, config overrides, offscreen PNG rendering for development and store screenshots |
| Runtime | `src/runtime.rs` | Framebuffer loop, evdev input, page state, dialogs, actions |
| Worker | `src/worker.rs` | Camera polling, keep-alive, commands, Wi-Fi scan/connect, downloads |
| API | `src/api.rs` | Open GoPro endpoints + legacy fallbacks |
| HTTP | `src/http.rs` | Minimal HTTP/1.1 GET client, timeouts, chunked, streaming |
| Model | `src/model.rs` | Numeric status/settings to typed camera state, presets, media |
| Config | `src/config.rs` | 0600 INI file |
| UI | `src/ui/mod.rs` | RGB565 canvas, 8x8 font, Basic and Advanced layouts, dialogs |
| Platform | `src/platform/` | `/dev/fb*` mmap, evdev keyboard, `nmcli` |
| Key map | `src/keymap.rs` | Pure, testable evdev code to semantic keys |

Hardware modules are compiled only on Linux, so `cargo test` and `--render`
work on a development laptop.

## Threading

```
UI thread ── Cmd ──▶ camera worker ── Event ──▶ UI thread
   │                     │
   │                     └── download thread (own GoPro client)
   └── 20 ms evdev poll, redraw on change or 8 fps
```

* The UI thread never blocks on network, `nmcli`, or file I/O.
* The camera worker polls `/gopro/camera/state`, sends
  `/gopro/camera/keep_alive` every 3 s, and serializes shutter/preset commands.
* Downloads run on a third thread with an `AtomicBool` cancel flag so
  keep-alive does not stop during a long file.
* On exit the worker is signalled and not joined if it is inside a slow
  `nmcli`/HTTP call; the process is terminating, so blocking the UI there only
  hurts. (Normal idle shutdown is immediate.)
* A download writes `<name>.part` and renames only after success, so a killed
  app cannot leave a plausible-looking truncated file.

## Camera API

| Operation | Endpoint |
| --- | --- |
| State | `GET /gopro/camera/state` (fallback `/gp/gpControl/status`) |
| Info | `GET /gopro/camera/info` |
| Presets | `GET /gopro/camera/presets/get?include-hidden=0` |
| Load preset | `GET /gopro/camera/presets/load?id=...` |
| Set group | `GET /gopro/camera/presets/set_group?id=...` |
| Shutter | `GET /gopro/camera/shutter/start|stop` (fallback legacy) |
| Keep-alive | `GET /gopro/camera/keep_alive` |
| Locate | `GET /gp/gpControl/command/system/locate?p=1` |
| Media list | `GET /gopro/media/list` |
| Download | `GET /videos/DCIM/<dir>/<name>` |
| Preview (default) | `GET /gopro/webcam/start?res=7&fov=4&port=8554`, then `webcam/stop` + `webcam/exit` |
| Preview (fallback) | `GET /gopro/camera/stream/start?port=8554`, then `stream/stop` |

State parsing uses the IDs the API publishes: 70 battery %, 10 encoding, 13
encoding seconds, 33 storage, 34/35 remaining photos/video, 54/117 SD free and
capacity, 56 Wi-Fi bars, 96/97 active group and preset, 122 camera name; settings
2/3 resolution and frame rate. Values may be numbers or strings.

### Live preview

Two sources, chosen in **Setup -> PREVIEW** (`preview_source=webcam|stream`,
webcam is the default):

* **Webcam** (`/gopro/webcam/start?res=7&fov=4`): 720p H.264 in MPEG-TS over
  UDP (a HERO13 offers 720p and 1080p, not 480p). A cable-connected camera needs
  `wired_usb?p=1` first. Ends with `webcam/stop` + `webcam/exit`.
* **Normal stream** (`/gopro/camera/stream/start`): what older cameras offer,
  and on a HERO13 1080p HEVC.

The Pi's `bcm2835-codec` hardware decodes H.264 only, never HEVC. Decoding the
HERO13's 1080p HEVC in software gave 6-7 fps at about 120 % of a core, which is
why webcam mode is the default.

**Pipeline (`src/v4l2.rs`, `src/ts.rs`).** For H.264 nothing is decoded or scaled
by the CPU:

```text
UDP/TS -> TsDemux -> decoder /dev/video10 --dma-buf--> ISP /dev/video12 -> RGB565 320x170
```

The demuxer cuts one access unit per PES packet; the decoder (stateful V4L2
mem2mem) returns I420 pictures exported as dma-bufs; the ISP node of the same
driver scales them to fit the panel and converts to RGB565 in hardware; the CPU
copies the finished picture into a black 320x170 frame. The decoder reports the
stream size by a source-change event at the first keyframe and then wants its
picture queue built again (stop, free, request, queue, start), and the ISP is
stopped around that so it never holds a freed picture. The structure follows
the author's zerocast `recode` helper, which uses the same nodes.

Measured on the device with the camera's 720p25 webcam stream:

| | Frame rate | CPU |
| --- | --- | --- |
| Software decode of the 1080p HEVC stream (before) | 6-7 fps | 118 % of a core |
| ffmpeg `h264_v4l2m2m` + software scaling | 13-17 fps | 55-68 % |
| Native decoder + ISP (default) | 19+ fps | 12 % for the whole app |

Offline, a recorded 15 s clip (365 pictures) goes through in 3.2 s using 0.57 s
of CPU (`examples/hw_decode.rs` is the harness for that).

**Fallbacks.** The native pipeline is tried first. It reads the codec from the
stream's PMT and rejects anything but H.264 at once, freeing the UDP port. Then
ffmpeg takes over: with the V4L2 decoder for H.264 (scaling in software), else in
software (`framestep=2`, `fast_bilinear`, one filter thread). `ZEROGOPRO_DECODER`
forces a choice: `sw` = ffmpeg software only, `ffmpeg-hw` = skip the native
pipeline.

Mode semantics follow the camera: the shutter endpoint is start/stop for video
and start for a photo. The primary action label comes from the active preset
group, not from a hard-coded mode list.

## Small-screen UI

### Basic

```
header 18 px   ZEROGOPRO  status  battery  Wi-Fi
mode chip       VIDEO / PHOTO / LAPSE + preset
48..92 px       STANDBY or REC + elapsed, large type
100..115 px     battery, card space, camera model
122..146 px     one full-width action
150..170 px     mode, locate, help and exit hints
```

### Advanced

```
0..18   header
19..34  five tabs (LIVE PRESETS MEDIA WIFI SETUP)
35..150 page content (7 list rows of 13 px)
155..170 one-line key hint
```

Lists render a filled selection bar and a 2 px scrollbar when the item count
exceeds the visible rows. Long names/SSIDs are truncated with `..` based on
pixel width, not character count. Dialogs dim the page, use a 288 px panel with
a visible input cursor, and mask passwords. A toast uses the footer strip so it
does not cover a list row.

## Input

Cardputer TCA8418 device detection is by evdev name (`tca8418`). The DT keymap
was inspected on the device: plain F/Z/X/C are letters; Fn+F/Z/X/C emit
`KEY_UP/DOWN/LEFT/RIGHT`; the symbol layer emits numpad and Japanese key codes.
`keymap.rs` maps the Fn arrows, and the app accepts plain F/Z/X/C as arrows only
outside text fields. This keeps passwords typeable.

No terminal, no root, no input grab. The keyboard is read with non-blocking
read() on the event node.

## Wi-Fi

The worker discovers physical Wi-Fi adapters in NetworkManager, with the
built-in adapter first. It refreshes the list during operation so Setup can
reflect USB adapter changes. The saved adapter is resolved by interface name,
with the built-in adapter used when that interface is absent. Additional mode
uses the selected adapter directly when idle or creates a second client
on it with `iw`. An administrator can run the packaged
`zerogopro-wifi-setup` command to grant `netdev` users permission for exactly
the add and delete commands for `zerogopro-wifi`. The Store package installs
the command as a regular executable and applies the rule only when an
administrator runs it. APPLaunch runs the app as the regular user.
When creating the interface needs sudo authentication, the worker can
resume the camera connection after the user opts in and authenticates.
The password dialog sends the password over standard input to sudo for
the installed setup command. The UI stores the decision to stop prompting
in the app configuration.
Exclusive mode uses the selected adapter directly and restores its previous
connection when the camera link closes. A temporary NetworkManager profile
limits camera traffic to the host route for `10.5.5.9`. NetworkManager's
capability flags report the adapter's supported bands. For an automatic
connection, the worker queries
the camera's available bands over BLE and chooses a shared band, giving
priority to the configured preference. With no shared band, it warns and
stops before enabling the AP. Otherwise it sets the camera's band, scans for
the SSID at the matching frequency, and constrains the profile to that band.
The worker removes the profile and any virtual interface when the camera
link closes.

## Verification

* `cargo test`: HTTP, model, config, PNG, keymap, UI pages.
* Cross-compiled aarch64 binary runs on the Cardputer Zero; 320x170 panel and
  TCA8418 are auto-detected.
* Offscreen `--render` output and raw framebuffer captures inspected for every
  page.
* Virtual evdev keyboard drove page changes, a URL edit with `z/x/c/f`, and
  dialog cancel.
* Mock GoPro server exercised polling, keep-alive, record/stop, preset load and
  a 200 KB download.
