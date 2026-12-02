// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright © 2026 Josef H.B. Schneider <git@netpage.dk>
#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("BLE probe is Linux-only");
}

#[cfg(target_os = "linux")]
mod linux {
    use std::time::Duration;

    use zerogopro::ble;

    pub fn main() -> Result<(), Box<dyn std::error::Error>> {
        let args: Vec<String> = std::env::args().collect();
        let command = args.get(1).map(String::as_str).unwrap_or("scan");
        match command {
            "scan" => {
                let duration = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(8);
                let status = ble::ble_status();
                println!("ble status: {status:?}");
                let devices = ble::scan(Duration::from_secs(duration))?;
                println!("found {} GoPro candidates", devices.len());
                for device in devices {
                    println!("{device:?}");
                }
            }
            "pair" => {
                let address = args.get(2).ok_or("pair needs an address")?;
                ble::pair_with_agent(address)?;
                println!("paired {address}");
            }
            "test" => {
                let address = args.get(2).ok_or("test needs an address")?;
                let session = ble::connect_with_retry(address)?;
                println!("connected: {} ({})", session.name(), session.address());
                println!("wifi: {:?}", session.read_wifi());
                println!("status: {:?}", session.status_json());
                println!("settings: {:?}", session.settings_json());
                println!("info: {:?}", session.info());
                println!("keep_alive: {:?}", session.keep_alive());
                let compact = |v: serde_json::Value| {
                    let s = &v["status"];
                    format!(
                        "busy={} enc={} dur={} group={} preset={} delay={} ready={}",
                        s["8"], s["10"], s["13"], s["96"], s["97"], s["101"], s["82"]
                    )
                };
                println!("state: {}", compact(session.status_json()?));
                session.disconnect();
            }
            "reboot" => {
                let address = args.get(2).ok_or("reboot needs an address")?;
                let session = ble::connect_with_retry(address)?;
                let _ = session.set_wireless_band_2g();
                println!("reboot: {:?}", session.reboot());
            }
            "wifi" => {
                let address = args.get(2).ok_or("wifi needs an address")?;
                let session = ble::connect_with_retry(address)?;
                let before = session.status_json()?;
                println!(
                    "before 17={} 69={} 76={} 29={} 30={}",
                    before["status"]["17"],
                    before["status"]["69"],
                    before["status"]["76"],
                    before["status"]["29"],
                    before["status"]["30"]
                );
                if let Ok(settings) = session.settings_json() {
                    println!("setting 178 = {}", settings["settings"]["178"]);
                }
                println!("band 2.4: {:?}", session.set_wireless_band_2g());
                println!("wifi off: {:?}", session.wifi_power(false));
                std::thread::sleep(std::time::Duration::from_secs(2));
                println!("wifi on: {:?}", session.wifi_power(true));
                println!("enable_wifi: {:?}", session.enable_wifi());
                for i in 0..4 {
                    std::thread::sleep(std::time::Duration::from_secs(3));
                    let status = session.status_json()?;
                    println!(
                        "state {}: 17={} 29={} 30={} 69={} 76={}",
                        i + 1,
                        status["status"]["17"],
                        status["status"]["29"],
                        status["status"]["30"],
                        status["status"]["69"],
                        status["status"]["76"]
                    );
                    println!("wap state: {:?}", session.wifi_state());
                }
                session.disconnect();
            }
            "group" => {
                let address = args.get(2).ok_or("group needs an address")?;
                let group: i64 = args.get(3).ok_or("group needs an id")?.parse()?;
                let session = ble::connect_with_retry(address)?;
                session.load_group(group)?;
                std::thread::sleep(std::time::Duration::from_secs(2));
                println!("group result: {:?}", session.status_json());
                session.disconnect();
            }
            _ => println!(
                "usage: ble_probe scan [secs] | pair <addr> | test <addr> | group <addr> <id>"
            ),
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
fn main() {
    if let Err(error) = linux::main() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
