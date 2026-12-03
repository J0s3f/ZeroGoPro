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

Use Ethernet SSH (`pi@cardputerzero.local` here). The Wi-Fi stage uses the built-in
adapter in Additional mode and verifies the primary NetworkManager connection
while the camera link is up and after the temporary link is removed.
To test on a device with standard sudo permissions, install the package and
run `sudo zerogopro-wifi-setup` once before starting the hardware test.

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
* The built-in radio uses 2.4 GHz. The app sets the camera to the selected
  shared band before starting the AP. After a band change the AP can take
  30 seconds or more to appear.
* The camera can be in standby; `connect_with_retry` wakes it with
  `bluetoothctl connect` and an adapter power-cycle fallback.

## USB adapter checks

Select the USB adapter in **Setup -> Wi-Fi Adapter**, leave **Wi-Fi Mode** on
**Additional**, and press `F`. Check the camera interface and the regular
Wi-Fi over Ethernet SSH. Substitute the actual device names if needed.

```sh
/usr/sbin/iw dev wlan1 link
/usr/sbin/iw dev wlan0 link
ip route get 10.5.5.9
curl --interface wlan1 -fsS http://10.5.5.9:8080/gopro/camera/state
```

For a 5 GHz test, select **5 GHz** in Setup and check that `iw` reports a
5 GHz frequency on the camera link. For an Exclusive test, start with the
selected USB adapter connected to another network and verify that it returns
to that network after closing ZeroGoPro.

On the Cardputer Zero with a HERO13 Black, the Realtek RTL8188CUS
(`0bda:8176`) and RTL8192CU (`0bda:8178`) both delivered preview video using
2.4 GHz while the built-in Wi-Fi stayed connected. Exclusive mode restored
the previous USB connection on the RTL8188CUS. Both adapters report only
2.4 GHz, so these hardware tests cover adapter selection and parallel Wi-Fi
at 2.4 GHz. The HERO13 Black acknowledged the 5 GHz band change over BLE and
reported AP mode active on that band. Software tests cover the band menu,
regional fallback and cases with no shared band.

The built-in Additional mode was also tested with password-protected
administrative commands and only the ZeroGoPro `netdev` rule available.
The app delivered preview frames, kept the primary Wi-Fi link up, and
removed its virtual interface on exit. The separate setup command was tested
in an isolated sudo configuration for installation, repeated runs, removal,
and preservation of a rule an administrator had edited.
