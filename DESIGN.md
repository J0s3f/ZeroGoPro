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

A HERO13's plain preview stream is 1080p HEVC, which the Cardputer's CPU can
only decode at 6-7 fps (about 120 % of a core). The `bcm2835-codec` hardware
decoder (`/dev/video10`) does H.264 only, so the preview uses the camera's
webcam mode instead: 720p H.264 in MPEG-TS over UDP (a HERO13 offers 720p and
1080p, not 480p), decoded by ffmpeg's `h264_v4l2m2m`. Measured on the device:
15+ fps at about 55 % of one core, against 6-7 fps at 118 %.

The decoder is not the cost any more, the scaler is, so only every second frame
is scaled (`framestep=2`), on one filter thread with `fast_bilinear`, and
nothing is buffered (`nobuffer`, `low_delay`, small probe). If the hardware
decoder yields no frame, or the camera has no webcam mode, the preview falls
back to software decode of the plain stream. `ZEROGOPRO_DECODER=hw|sw` forces
a choice. A cable-connected camera needs `wired_usb?p=1` first.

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

NetworkManager is the source of truth. The worker detects the first
`type=wifi` device, parses `nmcli -t` output (including `\:` escaping), and
connects with `nmcli device wifi connect`. It records the previous SSID and
offers optional auto-restore on exit. AP names containing `gopro`/`hero` are
marked and sorted first.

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
