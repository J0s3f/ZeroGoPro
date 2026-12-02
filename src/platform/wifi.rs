// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright © 2026 Josef H.B. Schneider <git@netpage.dk>
//! Wi-Fi control through NetworkManager (`nmcli`).
//!
//! The Cardputer Zero runs Debian 13 with NetworkManager. The GoPro creates
//! its own access point, so connecting to the camera means joining that AP and
//! losing the previous network. The app records the previous SSID and offers to
//! restore it.

use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::model::{WifiNetwork, WifiStatus};

pub struct WifiManager {
    pub available: bool,
    pub device: String,
    error: Option<String>,
}

impl WifiManager {
    pub fn detect() -> Self {
        match run_nmcli(
            &["-t", "-f", "DEVICE,TYPE", "device"],
            Duration::from_secs(5),
        ) {
            Ok(output) => {
                for line in output.lines() {
                    let fields = split_terse(line);
                    if fields.len() >= 2
                        && fields[1].eq_ignore_ascii_case("wifi")
                        && !fields[0].is_empty()
                    {
                        return Self {
                            available: true,
                            device: fields[0].clone(),
                            error: None,
                        };
                    }
                }
                Self {
                    available: false,
                    device: String::new(),
                    error: Some("no Wi-Fi device reported by NetworkManager".into()),
                }
            }
            Err(error) => Self {
                available: false,
                device: String::new(),
                error: Some(error),
            },
        }
    }

    pub fn status(&self) -> WifiStatus {
        if !self.available {
            return WifiStatus {
                available: false,
                device: self.device.clone(),
                current: None,
                ip: None,
                error: self.error.clone(),
            };
        }
        match run_nmcli(
            &[
                "-t",
                "-f",
                "GENERAL.CONNECTION,GENERAL.STATE,IP4.ADDRESS",
                "device",
                "show",
                &self.device,
            ],
            Duration::from_secs(5),
        ) {
            Ok(output) => {
                let (current, ip) = parse_status(&output);
                WifiStatus {
                    available: true,
                    device: self.device.clone(),
                    current,
                    ip,
                    error: None,
                }
            }
            Err(error) => WifiStatus {
                available: true,
                device: self.device.clone(),
                current: None,
                ip: None,
                error: Some(error),
            },
        }
    }

    pub fn scan(&self) -> Result<Vec<WifiNetwork>, String> {
        if !self.available {
            return Err(self
                .error
                .clone()
                .unwrap_or_else(|| "NetworkManager is unavailable".into()));
        }
        let output = run_nmcli(
            &[
                "-t",
                "-f",
                "IN-USE,SSID,SIGNAL,SECURITY",
                "device",
                "wifi",
                "list",
                "--rescan",
                "yes",
            ],
            Duration::from_secs(12),
        )?;
        Ok(parse_scan(&output))
    }

    pub fn connect(&self, ssid: &str, password: Option<&str>, open: bool) -> Result<(), String> {
        if !self.available {
            return Err(self
                .error
                .clone()
                .unwrap_or_else(|| "NetworkManager is unavailable".into()));
        }
        if ssid.trim().is_empty() {
            return Err("empty network name".into());
        }
        let password = password.unwrap_or("");
        if !open && password.is_empty() {
            return Err("this network needs a password".into());
        }
        let _ = self.wait_for_ssid(ssid, Duration::from_secs(25));
        let mut args = vec![
            "--wait".to_string(),
            "30".to_string(),
            "device".to_string(),
            "wifi".to_string(),
            "connect".to_string(),
            ssid.to_string(),
        ];
        if !open {
            // nmcli has no stdin-only password option for a one-shot connect.
            // Documented in the README: the password is briefly an argument.
            args.push("password".to_string());
            args.push(password.to_string());
        }
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        run_nmcli(&refs, Duration::from_secs(40))?;
        let status = self.status();
        if let Some(current) = status.current {
            if current == ssid {
                return Ok(());
            }
        }
        Err(format!("NetworkManager did not activate '{ssid}'"))
    }

    /// Rescan until `ssid` is listed. A GoPro needs several seconds to bring
    /// its AP up after the BLE enable command, and `nmcli device wifi connect`
    /// fails at once with "No network with SSID ... found" until a scan has
    /// seen it.
    fn wait_for_ssid(&self, ssid: &str, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            let seen = self
                .scan()
                .map(|networks| networks.iter().any(|n| n.ssid == ssid))
                .unwrap_or(false);
            if seen || Instant::now() >= deadline {
                return seen;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    /// Join a GoPro's own access point.
    ///
    /// The camera's DHCP server can take 40 s to answer, longer than a
    /// connect should block, but its subnet is fixed (`10.5.5.9/24`). The
    /// profile therefore uses a static address, which joins in about a second.
    /// It never becomes the default route and never autoconnects, so it
    /// cannot take over the Pi's internet link or capture the radio later.
    pub fn connect_camera_ap(&self, ssid: &str, password: &str) -> Result<(), String> {
        if !self.available {
            return Err(self
                .error
                .clone()
                .unwrap_or_else(|| "NetworkManager is unavailable".into()));
        }
        if ssid.trim().is_empty() || password.is_empty() {
            return Err("camera Wi-Fi credentials are missing".into());
        }
        // After a band change the camera can take 30+ s to restart its AP.
        if !self.wait_for_ssid(ssid, Duration::from_secs(45)) {
            return Err(format!("No network with SSID '{ssid}' found"));
        }
        let _ = run_nmcli(
            &["connection", "delete", "id", ssid],
            Duration::from_secs(10),
        );
        run_nmcli(
            &[
                "connection",
                "add",
                "type",
                "wifi",
                "ifname",
                &self.device,
                "con-name",
                ssid,
                "ssid",
                ssid,
                "wifi-sec.key-mgmt",
                "wpa-psk",
                "wifi-sec.psk",
                password,
                "ipv4.method",
                "manual",
                "ipv4.addresses",
                CAMERA_AP_ADDRESS,
                "ipv4.never-default",
                "yes",
                "ipv6.method",
                "disabled",
                "connection.autoconnect",
                "no",
            ],
            Duration::from_secs(10),
        )?;
        run_nmcli(
            &["--wait", "30", "connection", "up", "id", ssid],
            Duration::from_secs(40),
        )?;
        if self.status().current.as_deref() == Some(ssid) {
            Ok(())
        } else {
            Err(format!("NetworkManager did not activate '{ssid}'"))
        }
    }

    pub fn restore(&self, ssid: &str) -> Result<(), String> {
        if !self.available {
            return Err("NetworkManager is unavailable".into());
        }
        run_nmcli(
            &["--wait", "30", "connection", "up", "id", ssid],
            Duration::from_secs(40),
        )?;
        Ok(())
    }
}

/// Remove the profile that [`WifiManager::connect_camera_ap`] created. Call it
/// before restoring the previous network: deleting an active profile drops the
/// link, which NetworkManager then re-establishes on its own.
pub fn forget_connection(ssid: &str) {
    if ssid.trim().is_empty() {
        return;
    }
    let _ = run_nmcli(
        &["connection", "delete", "id", ssid],
        Duration::from_secs(5),
    );
}

/// Reconnect to the previous network after the app exits, without waiting for
/// it in the foreground. `nmcli` is its own process, so it survives us.
pub fn restore_detached(ssid: &str) {
    if ssid.trim().is_empty() {
        return;
    }
    // Right after leaving the camera AP the first association can time out;
    // retry a few times. The SSID is passed as `$1`, never spliced into the
    // script.
    let _ = Command::new("sh")
        .args([
            "-c",
            "for i in 1 2 3; do nmcli --wait 30 connection up id \"$1\" && exit 0; sleep 3; done",
            "zerogopro-restore",
            ssid,
        ])
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

fn parse_status(output: &str) -> (Option<String>, Option<String>) {
    let mut current = None;
    let mut ip = None;
    for line in output.lines() {
        let (key, value) = match line.split_once(':') {
            Some(pair) => pair,
            None => continue,
        };
        if key == "GENERAL.CONNECTION" {
            if value != "--" && !value.trim().is_empty() {
                current = Some(value.trim().to_string());
            }
        } else if key.starts_with("IP4.ADDRESS") {
            let value = value.split('/').next().unwrap_or(value).trim();
            if !value.is_empty() && value != "--" {
                ip = Some(value.to_string());
            }
        }
    }
    (current, ip)
}

fn parse_scan(output: &str) -> Vec<WifiNetwork> {
    let mut networks: Vec<WifiNetwork> = Vec::new();
    for line in output.lines() {
        let fields = split_terse(line);
        if fields.len() < 4 {
            continue;
        }
        let ssid = fields[1].trim();
        if ssid.is_empty() {
            continue;
        }
        let signal = fields[2].trim().parse::<i32>().unwrap_or(0).clamp(0, 100) as u8;
        let security = fields[3].trim().to_string();
        let network = WifiNetwork {
            ssid: ssid.to_string(),
            signal,
            security,
            active: fields[0].trim() == "*",
            gopro: is_gopro_ssid(ssid),
        };
        if let Some(existing) = networks.iter_mut().find(|item| item.ssid == network.ssid) {
            if network.active {
                existing.active = true;
            }
            if network.signal > existing.signal {
                existing.signal = network.signal;
            }
            if existing.security.is_empty() {
                existing.security = network.security.clone();
            }
        } else {
            networks.push(network);
        }
    }
    networks.sort_by(|a, b| {
        b.gopro
            .cmp(&a.gopro)
            .then_with(|| b.active.cmp(&a.active))
            .then_with(|| b.signal.cmp(&a.signal))
            .then_with(|| a.ssid.cmp(&b.ssid))
    });
    networks
}

/// nmcli terse output escapes `:` and `\` with a backslash.
fn split_terse(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut current = String::new();
    let mut escaped = false;
    for ch in line.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == ':' {
            fields.push(std::mem::take(&mut current));
        } else {
            current.push(ch);
        }
    }
    if escaped {
        current.push('\\');
    }
    fields.push(current);
    fields
}

fn is_gopro_ssid(ssid: &str) -> bool {
    let lower = ssid.trim().to_ascii_lowercase();
    lower.starts_with("gopro") || lower.starts_with("hero") || lower.contains(" gopro ")
}

/// Client address on the camera AP; the camera itself is 10.5.5.9.
const CAMERA_AP_ADDRESS: &str = "10.5.5.200/24";

fn run_nmcli(args: &[&str], timeout: Duration) -> Result<String, String> {
    let mut child = Command::new("nmcli")
        .args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("run nmcli: {e}"))?;
    let mut stdout = child.stdout.take().ok_or("nmcli stdout unavailable")?;
    let mut stderr = child.stderr.take().ok_or("nmcli stderr unavailable")?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let mut out = String::new();
                let mut err = String::new();
                let _ = stdout.read_to_string(&mut out);
                let _ = stderr.read_to_string(&mut err);
                if status.success() {
                    return Ok(out);
                }
                let message = err.trim();
                let message = if message.is_empty() {
                    out.trim()
                } else {
                    message
                };
                return Err(if message.is_empty() {
                    format!("nmcli failed ({status})")
                } else {
                    message.lines().next().unwrap_or(message).to_string()
                });
            }
            Ok(None) => {}
            Err(error) => return Err(format!("wait for nmcli: {error}")),
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("nmcli timed out after {}s", timeout.as_secs()));
        }
        std::thread::sleep(Duration::from_millis(40));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_scan_and_dedups() {
        let output =
            "  :HomeNet:72:WPA2\n* :GoPro 1234:91:WPA2\n  :HomeNet:80:WPA2\n  :OpenNet:20:\n";
        let networks = parse_scan(output);
        assert_eq!(networks.len(), 3);
        assert_eq!(networks[0].ssid, "GoPro 1234");
        assert!(networks[0].gopro);
        let home = networks.iter().find(|n| n.ssid == "HomeNet").unwrap();
        assert_eq!(home.signal, 80);
        assert!(networks.iter().any(|n| n.ssid == "OpenNet" && n.is_open()));
    }

    #[test]
    fn unescapes_colons_and_backslashes() {
        assert_eq!(
            split_terse(r"*:My\:Network:80:WPA2"),
            vec!["*", "My:Network", "80", "WPA2"]
        );
        assert_eq!(split_terse(r"a\\b:c"), vec![r"a\b", "c"]);
    }

    #[test]
    fn parses_status_fields() {
        let (current, ip) = parse_status(
            "GENERAL.CONNECTION:GoPro 1234\nGENERAL.STATE:100 (connected)\nIP4.ADDRESS[1]:10.5.5.2/24\n",
        );
        assert_eq!(current.as_deref(), Some("GoPro 1234"));
        assert_eq!(ip.as_deref(), Some("10.5.5.2"));
        let (current, ip) = parse_status("GENERAL.CONNECTION:--\nIP4.ADDRESS[1]:--\n");
        assert!(current.is_none());
        assert!(ip.is_none());
    }

    #[test]
    fn recognizes_gopro_names() {
        assert!(is_gopro_ssid("GoPro 1234"));
        assert!(is_gopro_ssid("HERO12 Black"));
        assert!(!is_gopro_ssid("HomeNet"));
    }
}
