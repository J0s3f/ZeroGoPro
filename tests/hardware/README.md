# ZeroGoPro hardware tests

`zerogopro-hwtest` runs against a real GoPro and a real CardPuter Zero. It
prints one `PASS/SKIP` line per stage and exits non-zero on failure.

## Run

```sh
# Camera already paired and on:
ZEROGOPRO_HOST=pi@cardputerzero.local sh tests/hardware/run.sh \
    --address AA:BB:CC:DD:EE:FF

# First-time pairing: put the camera in
#   Preferences -> Connections -> Connect Device -> GoPro Quik App
# then:
ZEROGOPRO_HOST=pi@cardputerzero.local sh tests/hardware/run.sh --pair
```

Use Ethernet SSH (`pi@cardputerzero.local` here). The Wi-Fi stage joins the camera
AP on a second interface and verifies the primary NetworkManager connection
before and after removing the temporary camera link.

## Stages

* CardPuter fuel gauge (`bq27220`), BLE adapter and scan/connect.
* BLE model/firmware/serial, Wi-Fi AP SSID/password length, status/settings TLV.
* Keep-alive.
* Video group, record 3 s, stop, verify encoding transitions.
* Photo group, take a photo, wait for the busy/write cycle (`--skip-photo` to
  skip; night modes can take 10-15 s or more).
* Wi-Fi/LAN handoff, HTTP version/state, presets, media list, small-file
  download.
* Preview stream decoded by ffmpeg; at least one 320x170 RGB565 frame.
* USB camera probe if a wired GoPro interface is present.

Options: `--skip-wifi`, `--skip-preview`, `--skip-photo`, `--pair`,
`--address <MAC>`.

## Notes

* The runner starts the test with `systemd-run --user`, the same context
  APPLaunch uses. NetworkManager only lets `pi` create the camera AP profile
  from a local session; from a plain SSH login the Wi-Fi stage fails with
  "Insufficient privileges".
* The camera's Wi-Fi band is forced to 2.4 GHz (setting 178) before the AP is
  enabled; the CardPuter radio cannot see a 5 GHz AP. After a band change the
  AP can take 30+ s to appear.

* The CardPuter's radio is 2.4 GHz only. The app and this test set the
  camera's wireless band to 2.4 GHz before enabling the AP; if that fails, use
  USB or put the camera on the same LAN.
* The camera can be in standby; `connect_with_retry` wakes it with
  `bluetoothctl connect` and an adapter power-cycle fallback.
