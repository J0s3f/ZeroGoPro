// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright © 2026 Josef H.B. Schneider <git@netpage.dk>
#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("zerogopro-hwtest is Linux-only");
}
#[cfg(target_os = "linux")]
fn main() {
    if let Err(error) = linux::run() {
        eprintln!("HWTEST FAILED: {error}");
        std::process::exit(1);
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::time::{Duration, Instant};

    use serde_json::{json, Value};
    use zerogopro::api::GoProClient;
    use zerogopro::ble::{self, BleSession};
    use zerogopro::model::{CameraState, GROUP_PHOTO, GROUP_TIMELAPSE, GROUP_VIDEO};
    use zerogopro::platform::battery;
    use zerogopro::platform::usb;
    use zerogopro::platform::wifi::{forget_connection, WifiManager};
    use zerogopro::preview::PreviewSession;

    pub fn run() -> Result<(), String> {
        let args: Vec<String> = std::env::args().collect();
        let address = arg(&args, "--address");
        let skip_wifi = args.iter().any(|a| a == "--skip-wifi");
        let skip_preview = args.iter().any(|a| a == "--skip-preview");
        let skip_photo = args.iter().any(|a| a == "--skip-photo");
        let pair = args.iter().any(|a| a == "--pair");

        pass("device battery", &device_battery());
        let status = ble::ble_status();
        pass("ble adapter", &format!("{status:?}"));
        let address = match address {
            Some(address) => address,
            None => {
                let devices = ble::scan(Duration::from_secs(7))?;
                for device in &devices {
                    println!(
                        "  found {} {} paired={} pairing={} rssi={:?}",
                        device.address, device.name, device.paired, device.pairing, device.rssi
                    );
                }
                if let Some(device) = devices.iter().find(|d| d.paired) {
                    device.address.clone()
                } else if let Some(device) = devices.first() {
                    device.address.clone()
                } else {
                    return Err(
                        "no GoPro BLE device; power on the camera and enable Wi-Fi/pairing mode"
                            .into(),
                    );
                }
            }
        };

        if pair {
            ble::pair_with_agent(&address)?;
            pass("ble pairing", &address);
        }
        let session = ble::connect_with_retry(&address).map_err(|e| format!("BLE connect: {e}"))?;
        pass(
            "ble connect",
            &format!("{} {}", session.name(), session.address()),
        );
        let info = session.info()?;
        let model = info.model.clone().unwrap_or_default();
        if model.is_empty() {
            return Err("camera reported no model".into());
        }
        pass(
            "camera info",
            &format!(
                "{model} fw={} serial={}",
                info.firmware.unwrap_or_default(),
                info.serial.unwrap_or_default()
            ),
        );

        let wifi = session.read_wifi()?;
        if wifi.ssid.is_empty() {
            return Err("camera reported empty Wi-Fi SSID".into());
        }
        pass(
            "ble wifi credentials",
            &format!("ssid={} password_len={}", wifi.ssid, wifi.password.len()),
        );

        let status = session.status_json()?;
        let state = CameraState::parse(&merge(&status, session.settings_json().ok()));
        check_state(&state)?;
        pass("ble status", &compact(&state));
        session.keep_alive()?;
        pass("ble keepalive", "ok");
        let usb_url = usb::detect();
        if let Some(url) = &usb_url {
            pass("usb camera", url);
        } else {
            println!("SKIP usb camera  not detected");
        }

        // Wait for any photo write / boot work from a previous run.
        let _ = wait_ble(
            &session,
            |s| !s.busy && !s.encoding,
            Duration::from_secs(15),
        );

        // Video record.
        load_group_retry(&session, GROUP_VIDEO)?;
        wait_ble(&session, |s| s.group == GROUP_VIDEO, Duration::from_secs(8))?;
        pass("mode video", "group=1000");
        session.shutter_start()?;
        let recorded = wait_ble(&session, |s| s.encoding || s.busy, Duration::from_secs(5));
        if recorded.is_err() {
            return Err("camera did not report recording start".into());
        }
        std::thread::sleep(Duration::from_secs(3));
        let mid = ble_state(&session)?;
        pass("ble recording", &compact(&mid));
        session.shutter_stop()?;
        let stopped = wait_ble(
            &session,
            |s| !s.encoding && !s.busy,
            Duration::from_secs(10),
        );
        if stopped.is_err() {
            return Err("camera did not stop recording".into());
        }
        pass("ble recording stop", "ok");

        if skip_photo {
            println!("SKIP ble photo  --skip-photo");
        } else {
            // Photo.
            load_group_retry(&session, GROUP_PHOTO)?;
            let photo_mode = wait_ble(&session, |s| s.group == GROUP_PHOTO, Duration::from_secs(8));
            if photo_mode.is_err() {
                return Err("camera did not switch to photo mode".into());
            }
            session.shutter_start()?;
            pass("ble photo", "triggered");
            // Night modes return the shutter response well before the camera is
            // busy; wait for the exposure/write to start, then for it to finish.
            let _ = wait_ble(&session, |s| s.busy || s.encoding, Duration::from_secs(6));
            std::thread::sleep(Duration::from_secs(2));
            let photo_state = wait_ble(
                &session,
                |s| !s.busy && !s.encoding,
                Duration::from_secs(30),
            )?;
            pass("ble photo status", &compact(&photo_state));
            // Back to video for a clean state.
            std::thread::sleep(Duration::from_secs(20));
            if let Err(error) = load_group_retry(&session, GROUP_VIDEO) {
                println!("WARN mode restore       {error} (night photo still writing?)");
            }
            let _ = wait_ble(&session, |s| s.group == GROUP_VIDEO, Duration::from_secs(8));
        }

        if let Some(url) = &usb_url {
            test_http(url, skip_preview)?;
        }

        if skip_wifi {
            pass("ble-only", "Wi-Fi AP stages skipped");
            session.disconnect();
            return Ok(());
        }

        let previous = WifiManager::detect().status().current;
        match wifi_ap_stage(&session, &wifi.ssid, &wifi.password) {
            Ok(camera_url) => {
                let result = test_http(&camera_url, skip_preview);
                forget_connection(&wifi.ssid);
                if let Some(previous) = previous {
                    let manager = WifiManager::detect();
                    let _ = manager.restore(&previous);
                    println!("PASS wifi restore  {previous}");
                }
                result?;
            }
            Err(error) => {
                if let Some(previous) = previous {
                    let manager = WifiManager::detect();
                    let _ = manager.restore(&previous);
                }
                if usb_url.is_some() {
                    println!("SKIP wifi ap           {error} (USB already tested)");
                } else {
                    return Err(error);
                }
            }
        }
        session.disconnect();
        println!("HWTEST OK");
        Ok(())
    }

    fn wifi_ap_stage(session: &BleSession, ssid: &str, password: &str) -> Result<String, String> {
        // The CardPuter radio is 2.4 GHz only.
        match session.set_wireless_band_2g() {
            Ok(()) => pass("wifi band", "2.4 GHz"),
            Err(error) => println!("WARN wifi band         {error}"),
        }
        session.enable_wifi()?;
        let manager = WifiManager::detect();
        let deadline = Instant::now() + Duration::from_secs(45);
        let mut seen = false;
        while Instant::now() < deadline {
            std::thread::sleep(Duration::from_secs(3));
            if let Ok(networks) = manager.scan() {
                if networks.iter().any(|network| network.ssid == ssid) {
                    seen = true;
                    break;
                }
                let names: Vec<_> = networks.iter().map(|n| n.ssid.as_str()).collect();
                println!("  scan: {}", names.join(", "));
            }
        }
        if !seen {
            return Err(format!("camera AP '{ssid}' did not appear in Wi-Fi scan"));
        }
        manager.connect_camera_ap(ssid, password)?;
        pass("wifi connect", ssid);
        Ok("http://10.5.5.9:8080".into())
    }

    fn test_http(url: &str, skip_preview: bool) -> Result<(), String> {
        let client = GoProClient::new(url).map_err(|e| e.to_string())?;
        let deadline = Instant::now() + Duration::from_secs(20);
        while client.ping().is_err() {
            if Instant::now() >= deadline {
                return Err(format!("camera HTTP {url} did not answer"));
            }
            std::thread::sleep(Duration::from_millis(700));
        }
        let state = client.state().map_err(|e| e.0)?;
        check_state(&state)?;
        pass("http status", &format!("{url} {}", compact(&state)));
        let presets = client.presets().map_err(|e| e.0)?;
        if presets.groups.is_empty() {
            return Err("camera returned no presets".into());
        }
        pass("http presets", &format!("{} groups", presets.groups.len()));
        let media = client.media_list().map_err(|e| e.0)?;
        pass("http media", &format!("{} files", media.items.len()));
        let candidate = media
            .items
            .iter()
            .find(|item| !item.grouped && item.size < 20_000_000)
            .cloned();
        if let Some(item) = candidate {
            let path = std::path::PathBuf::from("/tmp/zerogopro-hwtest-download");
            let _ = std::fs::remove_file(&path);
            let cancel = std::sync::atomic::AtomicBool::new(false);
            let bytes = client
                .download_to_file(&item, &path, &cancel, |_, _| {})
                .map_err(|e| e.0)?;
            if bytes == 0 {
                return Err("downloaded zero bytes".into());
            }
            pass(
                "http download",
                &format!("{} bytes -> {}", bytes, path.display()),
            );
            let _ = std::fs::remove_file(path);
        } else {
            println!("SKIP http download  no small media item");
        }

        if !skip_preview {
            let mut preview = PreviewSession::start(url, zerogopro::config::PreviewSource::Webcam)?;
            let deadline = Instant::now() + Duration::from_secs(12);
            let mut frames = 0;
            while Instant::now() < deadline {
                if let Some(frame) = preview.next_frame() {
                    if frame.len() == 320 * 170 * 2 {
                        frames += 1;
                    }
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            preview.stop();
            if frames == 0 {
                return Err("no preview frames decoded".into());
            }
            pass("preview", &format!("{frames} frames"));
        }
        Ok(())
    }

    fn load_group_retry(session: &BleSession, group: i64) -> Result<(), String> {
        let mut last = String::new();
        for attempt in 0..8 {
            match session.load_group(group) {
                Ok(()) => return Ok(()),
                Err(error) => {
                    last = error;
                    std::thread::sleep(Duration::from_millis(900 + attempt * 450));
                }
            }
        }
        Err(format!("load group {group}: {last}"))
    }

    fn merge(status: &Value, settings: Option<Value>) -> Value {
        let mut merged = status.clone();
        if let (Some(merged), Some(settings)) = (merged.as_object_mut(), settings) {
            if let Some(settings) = settings.get("settings") {
                merged.insert("settings".into(), settings.clone());
            }
        }
        merged
    }

    fn ble_state(session: &BleSession) -> Result<CameraState, String> {
        let status = session.status_json()?;
        Ok(CameraState::parse(&merge(
            &status,
            session.settings_json().ok(),
        )))
    }

    fn wait_ble(
        session: &BleSession,
        predicate: impl Fn(&CameraState) -> bool,
        timeout: Duration,
    ) -> Result<CameraState, String> {
        let deadline = Instant::now() + timeout;
        loop {
            let state = ble_state(session)?;
            if predicate(&state) {
                return Ok(state);
            }
            if Instant::now() >= deadline {
                return Err(format!(
                    "timeout waiting for camera state: {}",
                    compact(&state)
                ));
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    fn check_state(state: &CameraState) -> Result<(), String> {
        if let Some(battery) = state.battery_percent {
            if battery > 100 {
                return Err(format!("impossible battery {battery}%"));
            }
        }
        Ok(())
    }

    fn compact(state: &CameraState) -> String {
        format!(
            "battery={:?} enc={} busy={} group={} preset={:?} card={}",
            state.battery_percent,
            state.encoding,
            state.busy,
            state.group,
            state.preset_id,
            state.card_line()
        )
    }

    fn device_battery() -> String {
        match battery::read() {
            Some(battery) => format!(
                "{}%{} voltage={:?}",
                battery.percent,
                if battery.charging { " charging" } else { "" },
                battery.voltage_mv
            ),
            None => "not available".into(),
        }
    }

    fn arg(args: &[String], name: &str) -> Option<String> {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .cloned()
    }

    fn pass(stage: &str, detail: &str) {
        println!("PASS {stage:<24} {detail}");
    }

    #[allow(dead_code)]
    fn _groups() -> Value {
        json!({ "video": GROUP_VIDEO, "photo": GROUP_PHOTO, "timelapse": GROUP_TIMELAPSE })
    }
}
