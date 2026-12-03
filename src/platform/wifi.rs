// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright © 2026 Josef H.B. Schneider <git@netpage.dk>
//! Wi-Fi control through NetworkManager (`nmcli`).
//!
//! GoPro access points use a second client interface on the built-in radio.
//! Ordinary network selection continues to use the primary interface.

use std::fs;
use std::io::Read;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixListener};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::model::{WifiNetwork, WifiStatus};

pub struct WifiManager {
    pub available: bool,
    pub device: String,
    error: Option<String>,
    camera: Option<CameraWifi>,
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
                        && fields[0] != CAMERA_DEVICE
                    {
                        return Self {
                            available: true,
                            device: fields[0].clone(),
                            error: None,
                            camera: None,
                        };
                    }
                }
                Self {
                    available: false,
                    device: String::new(),
                    error: Some("no Wi-Fi device reported by NetworkManager".into()),
                    camera: None,
                }
            }
            Err(error) => Self {
                available: false,
                device: String::new(),
                error: Some(error),
                camera: None,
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
        scan_on(&self.device, None)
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
        let _ = wait_for_ssid(&self.device, ssid, Duration::from_secs(25), None);
        let mut args = vec![
            "--wait",
            "30",
            "device",
            "wifi",
            "connect",
            ssid,
            "ifname",
            &self.device,
        ];
        if !open {
            // nmcli has no stdin-only password option for a one-shot connect.
            args.extend(["password", password]);
        }
        run_nmcli(&args, Duration::from_secs(40))?;
        if self.status().current.as_deref() == Some(ssid) {
            Ok(())
        } else {
            Err(format!("NetworkManager did not activate '{ssid}'"))
        }
    }

    /// Keep ownership of the temporary interface for as long as the camera
    /// connection is in use. A failed join is cleaned up before a retry.
    pub fn connect_camera_ap(
        &mut self,
        ssid: &str,
        password: Option<&str>,
        stopping: &AtomicBool,
    ) -> Result<(), String> {
        if !self.available {
            return Err(self
                .error
                .clone()
                .unwrap_or_else(|| "NetworkManager is unavailable".into()));
        }
        if ssid.trim().is_empty() || password == Some("") {
            return Err("camera Wi-Fi credentials are missing".into());
        }
        self.disconnect_camera_ap();
        let camera = CameraWifi::create(&self.device, stopping)?;
        camera.join(ssid, password, stopping)?;
        self.camera = Some(camera);
        Ok(())
    }

    pub fn disconnect_camera_ap(&mut self) {
        self.camera = None;
    }

    pub fn restore(&self, ssid: &str) -> Result<(), String> {
        if !self.available {
            return Err("NetworkManager is unavailable".into());
        }
        run_nmcli(
            &[
                "--wait",
                "30",
                "connection",
                "up",
                "id",
                ssid,
                "ifname",
                &self.device,
            ],
            Duration::from_secs(40),
        )?;
        Ok(())
    }
}

fn scan_on(device: &str, stopping: Option<&AtomicBool>) -> Result<Vec<WifiNetwork>, String> {
    let output = run_command(
        Command::new("nmcli").args(&[
            "-t",
            "-f",
            "IN-USE,SSID,SIGNAL,SECURITY",
            "device",
            "wifi",
            "list",
            "ifname",
            device,
            "--rescan",
            "yes",
        ]),
        Duration::from_secs(12),
        stopping,
    )?;
    Ok(parse_scan(&output))
}

/// After a Bluetooth enable command or band change, the AP can take time to appear.
fn wait_for_ssid(
    device: &str,
    ssid: &str,
    timeout: Duration,
    stopping: Option<&AtomicBool>,
) -> bool {
    let deadline = Instant::now() + timeout;
    while !is_stopping(stopping) {
        if scan_on(device, stopping).is_ok_and(|networks| networks.iter().any(|n| n.ssid == ssid)) {
            return true;
        }
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    false
}

const CAMERA_DEVICE: &str = "zerogopro-wifi";
const CAMERA_PROFILE: &str = "570c28bf-a72a-46ec-99f9-68e9e107cea9";

struct CameraWifi {
    // The abstract socket is released even if the process is killed. Holding
    // it keeps another app instance from removing an interface in active use.
    _lock: UnixListener,
}

impl CameraWifi {
    fn create(parent: &str, stopping: &AtomicBool) -> Result<Self, String> {
        let addr = SocketAddr::from_abstract_name(b"zerogopro.camera-wifi")
            .map_err(|error| error.to_string())?;
        let lock = UnixListener::bind_addr(&addr)
            .map_err(|error| format!("Cannot reserve the camera Wi-Fi interface: {error}"))?;

        let net = Path::new("/sys/class/net");
        let camera = net.join(CAMERA_DEVICE);
        if camera.exists() {
            let parent_radio = net.join(parent).join("phy80211");
            let camera_radio = fs::canonicalize(camera.join("phy80211"));
            if !matches!((camera_radio, fs::canonicalize(parent_radio)), (Ok(a), Ok(b)) if a == b) {
                return Err(format!(
                    "Interface {CAMERA_DEVICE} belongs to another device"
                ));
            }
            // Reclaim the dedicated interface if an earlier app was killed.
            Self::delete_profile();
            run_iw(&["dev", CAMERA_DEVICE, "del"])?;
        }
        run_iw(&[
            "dev",
            parent,
            "interface",
            "add",
            CAMERA_DEVICE,
            "type",
            "managed",
        ])?;
        let camera = Self { _lock: lock };

        // NetworkManager sees the new device asynchronously and initially
        // treats it as unmanaged. Disable autoconnect before handing it over.
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if is_stopping(Some(stopping)) {
                return Err("Wi-Fi connection cancelled".into());
            }
            match run_nmcli(
                &[
                    "device",
                    "set",
                    CAMERA_DEVICE,
                    "autoconnect",
                    "no",
                    "managed",
                    "yes",
                ],
                Duration::from_secs(3),
            ) {
                Ok(_) => return Ok(camera),
                Err(error) if Instant::now() >= deadline => return Err(error),
                Err(_) => std::thread::sleep(Duration::from_millis(200)),
            }
        }
    }

    fn join(
        &self,
        ssid: &str,
        password: Option<&str>,
        stopping: &AtomicBool,
    ) -> Result<(), String> {
        if !wait_for_ssid(CAMERA_DEVICE, ssid, Duration::from_secs(45), Some(stopping)) {
            return Err(format!("No network with SSID '{ssid}' found"));
        }
        // The camera's DHCP server can be slow. Configure only a host route
        // to the camera so the other interface keeps all its regular routes.
        let mut args = vec![
            "connection",
            "add",
            "save",
            "no",
            "type",
            "wifi",
            "ifname",
            CAMERA_DEVICE,
            "con-name",
            "ZeroGoPro Camera",
            "connection.uuid",
            CAMERA_PROFILE,
            "connection.autoconnect",
            "no",
            "ssid",
            ssid,
            "ipv4.method",
            "manual",
            "ipv4.addresses",
            "10.5.5.200/32",
            "ipv4.routes",
            "10.5.5.9/32",
            "ipv4.never-default",
            "yes",
            "ipv6.method",
            "disabled",
        ];
        if let Some(password) = password {
            args.extend(["wifi-sec.key-mgmt", "wpa-psk", "wifi-sec.psk", password]);
        }
        // Remove a stale in-memory profile, even if its interface went away.
        Self::delete_profile();
        run_nmcli(&args, Duration::from_secs(5))?;
        run_command(
            Command::new("nmcli").args([
                "--wait",
                "30",
                "connection",
                "up",
                "uuid",
                CAMERA_PROFILE,
                "ifname",
                CAMERA_DEVICE,
            ]),
            Duration::from_secs(35),
            Some(stopping),
        )?;
        Ok(())
    }

    fn delete_profile() {
        let _ = run_nmcli(
            &["connection", "delete", "uuid", CAMERA_PROFILE],
            Duration::from_secs(3),
        );
    }
}

impl Drop for CameraWifi {
    fn drop(&mut self) {
        Self::delete_profile();
        if let Err(error) = run_iw(&["dev", CAMERA_DEVICE, "del"]) {
            crate::worker::trace(|| format!("Cannot remove camera Wi-Fi interface: {error}"));
        }
    }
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

pub(crate) fn is_gopro_ssid(ssid: &str) -> bool {
    let lower = ssid.trim().to_ascii_lowercase();
    lower.starts_with("gopro") || lower.starts_with("hero") || lower.contains(" gopro ")
}

fn is_stopping(stopping: Option<&AtomicBool>) -> bool {
    stopping.is_some_and(|stopping| stopping.load(Ordering::Relaxed))
}

fn run_nmcli(args: &[&str], timeout: Duration) -> Result<String, String> {
    run_command(Command::new("nmcli").args(args), timeout, None)
}

fn run_iw(args: &[&str]) -> Result<(), String> {
    let mut command = Command::new("sudo");
    command.args(["-n", "iw"]).args(args);
    run_command(&mut command, Duration::from_secs(5), None)
        .map(|_| ())
        .map_err(|error| format!("Cannot configure secondary Wi-Fi with iw: {error}"))
}

fn run_command(
    command: &mut Command,
    timeout: Duration,
    stopping: Option<&AtomicBool>,
) -> Result<String, String> {
    if is_stopping(stopping) {
        return Err("Wi-Fi connection cancelled".into());
    }
    let program = command.get_program().to_string_lossy().into_owned();
    let mut child = command
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("run {program}: {e}"))?;
    let mut stdout = child.stdout.take().ok_or("command stdout unavailable")?;
    let mut stderr = child.stderr.take().ok_or("command stderr unavailable")?;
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
                    format!("{program} failed ({status})")
                } else {
                    message.lines().next().unwrap_or(message).to_string()
                });
            }
            Ok(None) => {}
            Err(error) => return Err(format!("wait for {program}: {error}")),
        }
        if is_stopping(stopping) || Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(if is_stopping(stopping) {
                "Wi-Fi connection cancelled".into()
            } else {
                format!("{program} timed out after {}s", timeout.as_secs())
            });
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
