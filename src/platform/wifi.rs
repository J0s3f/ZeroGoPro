// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright © 2026 Josef H.B. Schneider <git@netpage.dk>
//! Wi-Fi control through NetworkManager (`nmcli`).
//!
//! GoPro access points use the selected radio. Ordinary network selection
//! continues to use the primary interface.

use std::fmt;
use std::fs;
use std::io::{Read, Write};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::{SocketAddr, UnixListener};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::config::{CameraWifiConfig, WifiBand};
use crate::model::{WifiAdapter, WifiNetwork, WifiStatus};

#[derive(Debug)]
pub enum CameraWifiError {
    PermissionRequired,
    Other(String),
}

impl From<String> for CameraWifiError {
    fn from(error: String) -> Self {
        Self::Other(error)
    }
}

impl From<&str> for CameraWifiError {
    fn from(error: &str) -> Self {
        Self::Other(error.into())
    }
}

impl fmt::Display for CameraWifiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PermissionRequired => f.write_str("Enable Wi-Fi rights in Setup"),
            Self::Other(message) => f.write_str(message),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WifiPermissionAction {
    Enable,
    Remove,
}

const WIFI_SETUP_COMMAND: &str = "/usr/bin/zerogopro-wifi-setup";
const WIFI_PERMISSION_FILE: &str = "/etc/sudoers.d/zerogopro";

pub fn wifi_permissions_enabled() -> bool {
    fs::symlink_metadata(WIFI_PERMISSION_FILE).is_ok_and(|metadata| {
        metadata.is_file() && metadata.uid() == 0 && metadata.mode() & 0o777 == 0o440
    })
}

/// Keeps administrative credentials out of formatting, configuration, and the
/// renderer. The buffer has a fixed limit so it does not reallocate on input.
pub struct SudoPassword(Vec<u8>);

impl Default for SudoPassword {
    fn default() -> Self {
        Self(Vec::with_capacity(Self::LIMIT))
    }
}

impl SudoPassword {
    const LIMIT: usize = 256;

    pub fn push(&mut self, ch: char) {
        if ch.is_control() {
            return;
        }
        let mut encoded = [0; 4];
        let bytes = ch.encode_utf8(&mut encoded).as_bytes();
        if self.0.len() + bytes.len() <= Self::LIMIT {
            self.0.extend_from_slice(bytes);
        }
    }

    pub fn pop(&mut self) {
        if let Some(start) = self.0.iter().rposition(|byte| byte & 0xc0 != 0x80) {
            clear_bytes(&mut self.0[start..]);
            self.0.truncate(start);
        }
    }

    pub fn masked(&self) -> String {
        "*".repeat(self.0.iter().filter(|byte| *byte & 0xc0 != 0x80).count())
    }
}

impl fmt::Debug for SudoPassword {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SudoPassword(..)")
    }
}

impl Drop for SudoPassword {
    fn drop(&mut self) {
        clear_bytes(&mut self.0);
    }
}

fn clear_bytes(bytes: &mut [u8]) {
    for byte in bytes {
        // SAFETY: each byte is valid and uniquely borrowed. Volatile writes
        // keep the compiler from removing the clearing operation on drop.
        unsafe { std::ptr::write_volatile(byte, 0) };
    }
}

pub fn change_wifi_permissions(
    action: WifiPermissionAction,
    password: SudoPassword,
    stopping: &AtomicBool,
) -> Result<(), String> {
    if !Path::new(WIFI_SETUP_COMMAND).is_file() {
        return Err("Install the ZeroGoPro package".into());
    }
    let mut command = Command::new("/usr/bin/sudo");
    command.args(["-S", "-k", "-p", "", "--", WIFI_SETUP_COMMAND]);
    if action == WifiPermissionAction::Remove {
        command.arg("--remove");
    }
    run_command_with_password(
        &mut command,
        Duration::from_secs(15),
        Some(stopping),
        Some(password),
    )
    .map(|_| ())
    .map_err(|error| {
        if error.contains("incorrect password") || error.contains("Sorry, try again") {
            "Incorrect sudo password".into()
        } else if error.contains("Existing rule") {
            "Custom Wi-Fi rule. Use Terminal.".into()
        } else {
            "Wi-Fi permission change failed".into()
        }
    })
}

pub struct WifiManager {
    adapters: Vec<WifiAdapter>,
    error: Option<String>,
    camera: Option<CameraWifi>,
}

impl WifiManager {
    pub fn detect() -> Self {
        let mut manager = Self {
            adapters: Vec::new(),
            error: None,
            camera: None,
        };
        manager.refresh_adapters();
        manager
    }

    pub fn refresh_adapters(&mut self) -> bool {
        let Ok(output) = run_nmcli(
            &[
                "-t",
                "-f",
                "GENERAL.DEVICE,GENERAL.TYPE,WIFI-PROPERTIES.2GHZ,WIFI-PROPERTIES.5GHZ",
                "device",
                "show",
            ],
            Duration::from_secs(5),
        ) else {
            self.error = Some("Cannot read Wi-Fi adapters from NetworkManager".into());
            return false;
        };
        let adapters = parse_adapters(&output, |name| {
            fs::read_link(
                Path::new("/sys/class/net")
                    .join(name)
                    .join("device/subsystem"),
            )
            .is_ok_and(|path| path.ends_with("usb"))
        });
        self.error = None;
        if adapters == self.adapters {
            return false;
        }
        self.adapters = adapters;
        true
    }

    pub fn adapters(&self) -> &[WifiAdapter] {
        &self.adapters
    }

    pub fn camera_adapter(&self, config: &CameraWifiConfig) -> Result<&WifiAdapter, String> {
        self.adapters
            .get(config.adapter_index(&self.adapters))
            .ok_or_else(|| self.no_adapter())
    }

    fn no_adapter(&self) -> String {
        self.error
            .clone()
            .unwrap_or_else(|| "No Wi-Fi adapter is available".into())
    }

    fn primary(&self) -> Result<&str, String> {
        self.adapters
            .first()
            .map(|adapter| adapter.device.as_str())
            .ok_or_else(|| self.no_adapter())
    }

    pub fn status(&self) -> WifiStatus {
        let Ok(device) = self.primary() else {
            return WifiStatus {
                error: Some(self.no_adapter()),
                ..WifiStatus::default()
            };
        };
        match run_nmcli(
            &[
                "-t",
                "-f",
                "GENERAL.CONNECTION,GENERAL.STATE,IP4.ADDRESS",
                "device",
                "show",
                device,
            ],
            Duration::from_secs(5),
        ) {
            Ok(output) => {
                let (current, ip) = parse_status(&output);
                WifiStatus {
                    available: true,
                    device: device.into(),
                    current,
                    ip,
                    error: None,
                }
            }
            Err(error) => WifiStatus {
                available: true,
                device: device.into(),
                current: None,
                ip: None,
                error: Some(error),
            },
        }
    }

    pub fn scan(&self, config: &CameraWifiConfig) -> Result<Vec<WifiNetwork>, String> {
        let primary = self.primary()?;
        let adapter = self.camera_adapter(config)?;
        let mut networks = parse_scan(&scan_on(primary, None)?);
        if adapter.device != primary {
            let camera = parse_scan(&scan_on(&adapter.device, None)?);
            networks.retain(|network| !network.gopro);
            networks.splice(0..0, camera.into_iter().filter(|network| network.gopro));
        }
        Ok(networks)
    }

    pub fn connect(&self, ssid: &str, password: Option<&str>, open: bool) -> Result<(), String> {
        let device = self.primary()?;
        if ssid.trim().is_empty() {
            return Err("empty network name".into());
        }
        let password = password.unwrap_or("");
        if !open && password.is_empty() {
            return Err("this network needs a password".into());
        }
        let _ = wait_for_ssid(device, ssid, Duration::from_secs(25), None, None);
        let mut args = vec![
            "--wait", "30", "device", "wifi", "connect", ssid, "ifname", device,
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
        adapter: &WifiAdapter,
        config: &CameraWifiConfig,
        band: WifiBand,
        ssid: &str,
        password: Option<&str>,
        stopping: &AtomicBool,
    ) -> Result<(), CameraWifiError> {
        if ssid.trim().is_empty() || password == Some("") {
            return Err("camera Wi-Fi credentials are missing".into());
        }
        self.disconnect_camera_ap();
        let mut camera = CameraWifi::create(&adapter.device, config.exclusive, stopping)?;
        camera.join(ssid, password, band, stopping)?;
        self.camera = Some(camera);
        Ok(())
    }

    pub fn has_camera_ap(&self) -> bool {
        self.camera.is_some()
    }

    pub fn has_virtual_camera_ap(&self) -> bool {
        self.camera
            .as_ref()
            .is_some_and(|camera| camera.virtual_device)
    }

    pub fn disconnect_camera_ap(&mut self) {
        self.camera = None;
    }

    pub fn restore(&self, ssid: &str) -> Result<(), String> {
        let device = self.primary()?;
        run_nmcli(
            &[
                "--wait",
                "30",
                "connection",
                "up",
                "id",
                ssid,
                "ifname",
                device,
            ],
            Duration::from_secs(40),
        )?;
        Ok(())
    }
}

fn parse_adapters(output: &str, is_usb: impl Fn(&str) -> bool) -> Vec<WifiAdapter> {
    let mut adapters: Vec<_> = output
        .split("\n\n")
        .filter_map(|record| {
            let property = |key| {
                record
                    .lines()
                    .filter_map(|line| line.split_once(':'))
                    .find_map(|(name, value)| (name == key).then_some(value))
            };
            let device = property("GENERAL.DEVICE")?;
            if property("GENERAL.TYPE") != Some("wifi") || device == CAMERA_DEVICE {
                return None;
            }
            Some(WifiAdapter {
                device: device.into(),
                usb: is_usb(device),
                supports_2ghz: property("WIFI-PROPERTIES.2GHZ") == Some("yes"),
                supports_5ghz: property("WIFI-PROPERTIES.5GHZ") == Some("yes"),
            })
        })
        .collect();
    adapters.sort_by(|a, b| a.usb.cmp(&b.usb).then_with(|| a.device.cmp(&b.device)));
    adapters
}

fn scan_on(device: &str, stopping: Option<&AtomicBool>) -> Result<String, String> {
    run_command(
        Command::new("nmcli").args(&[
            "-t",
            "-f",
            "IN-USE,SSID,SIGNAL,SECURITY,FREQ",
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
    )
}

/// After a Bluetooth enable command or band change, the AP can take time to appear.
fn wait_for_ssid(
    device: &str,
    ssid: &str,
    timeout: Duration,
    band: Option<WifiBand>,
    stopping: Option<&AtomicBool>,
) -> bool {
    let deadline = Instant::now() + timeout;
    while !is_stopping(stopping) {
        if scan_on(device, stopping).is_ok_and(|scan| {
            scan.lines().any(|line| {
                let fields = split_terse(line);
                fields.get(1).is_some_and(|name| name == ssid)
                    && band.map_or(true, |band| {
                        fields.get(4).is_some_and(|frequency| {
                            frequency
                                .split_whitespace()
                                .next()
                                .and_then(|mhz| mhz.parse::<u16>().ok())
                                .is_some_and(|mhz| match band {
                                    WifiBand::Ghz2 => (2400..2500).contains(&mhz),
                                    WifiBand::Ghz5 => (4900..5925).contains(&mhz),
                                })
                        })
                    })
            })
        }) {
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
    device: String,
    virtual_device: bool,
    exclusive: bool,
    previous_profile: Option<String>,
    reenable_autoconnect: bool,
    // The abstract socket is released even if the process is killed. Holding
    // it keeps another app instance from removing an interface in active use.
    _lock: UnixListener,
}

impl CameraWifi {
    fn create(
        parent: &str,
        exclusive: bool,
        stopping: &AtomicBool,
    ) -> Result<Self, CameraWifiError> {
        let addr = SocketAddr::from_abstract_name(b"zerogopro.camera-wifi")
            .map_err(|error| error.to_string())?;
        let lock = UnixListener::bind_addr(&addr)
            .map_err(|error| format!("Cannot reserve the camera Wi-Fi interface: {error}"))?;

        Self::delete_profile();
        let camera = Path::new("/sys/class/net").join(CAMERA_DEVICE);
        if camera.exists() {
            if !camera.join("phy80211").exists() {
                return Err(format!("Interface {CAMERA_DEVICE} is already in use").into());
            }
            // Reclaim the dedicated interface if an earlier app was killed.
            run_iw(&["dev", CAMERA_DEVICE, "del"])?;
        }
        let state = device_state(parent)?;
        let virtual_device = !exclusive && state.busy;
        if !virtual_device {
            return Ok(Self {
                device: parent.into(),
                virtual_device,
                exclusive,
                previous_profile: None,
                reenable_autoconnect: false,
                _lock: lock,
            });
        }
        run_iw(&[
            "dev",
            parent,
            "interface",
            "add",
            CAMERA_DEVICE,
            "type",
            "managed",
        ])
        .map_err(|error| match error {
            CameraWifiError::PermissionRequired => error,
            CameraWifiError::Other(message) => {
                format!("{message}. Try EXCLUSIVE or another adapter").into()
            }
        })?;
        let camera = Self {
            device: CAMERA_DEVICE.into(),
            virtual_device,
            exclusive,
            previous_profile: None,
            reenable_autoconnect: false,
            _lock: lock,
        };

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
                Err(error) if Instant::now() >= deadline => return Err(error.into()),
                Err(_) => std::thread::sleep(Duration::from_millis(200)),
            }
        }
    }

    fn join(
        &mut self,
        ssid: &str,
        password: Option<&str>,
        band: WifiBand,
        stopping: &AtomicBool,
    ) -> Result<(), String> {
        if !wait_for_ssid(
            &self.device,
            ssid,
            Duration::from_secs(45),
            Some(band),
            Some(stopping),
        ) {
            return Err(format!(
                "Camera Wi-Fi '{ssid}' not found on {} ({})",
                self.device,
                band.label()
            ));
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
            &self.device,
            "con-name",
            "ZeroGoPro Camera",
            "connection.uuid",
            CAMERA_PROFILE,
            "connection.autoconnect",
            "no",
            "ssid",
            ssid,
            "802-11-wireless.band",
            match band {
                WifiBand::Ghz2 => "bg",
                WifiBand::Ghz5 => "a",
            },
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
        run_nmcli(&args, Duration::from_secs(5))?;
        if !self.virtual_device {
            let state = device_state(&self.device)?;
            if self.exclusive {
                self.previous_profile = state.profile;
            } else {
                // An idle adapter might start autoconnecting during the scan.
                // Prevent a new association until our explicit activation.
                if state.autoconnect {
                    run_nmcli(
                        &["device", "set", &self.device, "autoconnect", "no"],
                        Duration::from_secs(3),
                    )?;
                    self.reenable_autoconnect = true;
                }
                if state.busy || device_state(&self.device)?.busy {
                    return Err(format!(
                        "{} is now in use. Retry to keep its connection or select EXCLUSIVE.",
                        self.device
                    ));
                }
            }
        }
        let result = run_command(
            Command::new("nmcli").args([
                "--wait",
                "30",
                "connection",
                "up",
                "uuid",
                CAMERA_PROFILE,
                "ifname",
                &self.device,
            ]),
            Duration::from_secs(35),
            Some(stopping),
        );
        self.restore_autoconnect();
        result.map(|_| ())
    }

    fn delete_profile() {
        let _ = run_nmcli(
            &["connection", "delete", "uuid", CAMERA_PROFILE],
            Duration::from_secs(3),
        );
    }

    fn restore_autoconnect(&mut self) {
        if self.reenable_autoconnect
            && run_nmcli(
                &["device", "set", &self.device, "autoconnect", "yes"],
                Duration::from_secs(3),
            )
            .is_ok()
        {
            self.reenable_autoconnect = false;
        }
    }
}

impl Drop for CameraWifi {
    fn drop(&mut self) {
        Self::delete_profile();
        if self.virtual_device {
            if Path::new("/sys/class/net").join(&self.device).exists() {
                if let Err(error) = run_iw(&["dev", &self.device, "del"]) {
                    crate::worker::trace(|| {
                        format!("Cannot remove camera Wi-Fi interface: {error}")
                    });
                }
            }
        } else {
            self.restore_autoconnect();
            if let Some(previous) = &self.previous_profile {
                let result = run_nmcli(
                    &[
                        "--wait",
                        "0",
                        "connection",
                        "up",
                        "uuid",
                        previous,
                        "ifname",
                        &self.device,
                    ],
                    Duration::from_secs(5),
                );
                if let Err(error) = result {
                    crate::worker::trace(|| {
                        format!("Cannot restore Wi-Fi on {}: {error}", self.device)
                    });
                }
            }
        }
    }
}

struct DeviceState {
    profile: Option<String>,
    autoconnect: bool,
    busy: bool,
}

fn device_state(device: &str) -> Result<DeviceState, String> {
    let output = run_nmcli(
        &[
            "-t",
            "-f",
            "GENERAL.CON-UUID,GENERAL.AUTOCONNECT,GENERAL.STATE",
            "device",
            "show",
            device,
        ],
        Duration::from_secs(5),
    )?;
    let property = |key| {
        output
            .lines()
            .filter_map(|line| line.split_once(':'))
            .find_map(|(name, value)| (name == key).then_some(value))
    };
    let profile = property("GENERAL.CON-UUID")
        .filter(|value| !value.is_empty() && *value != "--")
        .map(str::to_string);
    let state: Option<u16> =
        property("GENERAL.STATE").and_then(|value| value.split_whitespace().next()?.parse().ok());
    Ok(DeviceState {
        busy: profile.is_some() || !matches!(state, Some(30 | 120)),
        profile,
        autoconnect: property("GENERAL.AUTOCONNECT") == Some("yes"),
    })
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

fn run_iw(args: &[&str]) -> Result<(), CameraWifiError> {
    // Keep the command path and arguments within the Wi-Fi setup rule.
    let mut command = Command::new("/usr/bin/sudo");
    command.args(["-k", "-n", "/usr/sbin/iw"]).args(args);
    run_command(&mut command, Duration::from_secs(5), None)
        .map(|_| ())
        .map_err(|error| {
            if error.contains("a password is required") {
                CameraWifiError::PermissionRequired
            } else {
                format!("Cannot configure secondary Wi-Fi with iw: {error}").into()
            }
        })
}

fn run_command(
    command: &mut Command,
    timeout: Duration,
    stopping: Option<&AtomicBool>,
) -> Result<String, String> {
    run_command_with_password(command, timeout, stopping, None)
}

fn run_command_with_password(
    command: &mut Command,
    timeout: Duration,
    stopping: Option<&AtomicBool>,
    password: Option<SudoPassword>,
) -> Result<String, String> {
    if is_stopping(stopping) {
        return Err("Wi-Fi connection cancelled".into());
    }
    let program = command.get_program().to_string_lossy().into_owned();
    let mut child = command
        .env("LC_ALL", "C")
        .stdin(if password.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("run {program}: {e}"))?;
    if let Some(password) = password {
        if let Some(mut stdin) = child.stdin.take() {
            // A rejected invocation can close its pipe early. Read sudo's
            // exit status and diagnostic in that case as well.
            let _ = stdin
                .write_all(&password.0)
                .and_then(|_| stdin.write_all(b"\n"));
        }
    }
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
    fn sudo_password_is_masked_and_only_supplied_on_stdin() {
        let mut password = SudoPassword::default();
        for ch in " test ż!".chars() {
            password.push(ch);
        }
        password.pop();
        password.push('\n');
        assert_eq!(password.masked(), "*******");
        assert_eq!(format!("{password:?}"), "SudoPassword(..)");

        let mut command = Command::new("/bin/sh");
        command.args([
            "-c",
            r#"IFS= read -r line && [ "$line" = ' test ż' ] && [ "$#" -eq 0 ] && ! IFS= read -r extra"#,
        ]);
        assert_eq!(
            run_command_with_password(&mut command, Duration::from_secs(2), None, Some(password)),
            Ok(String::new())
        );
    }

    #[test]
    fn lists_physical_adapters_with_the_built_in_radio_first() {
        let output = "GENERAL.DEVICE:wlan1\nGENERAL.TYPE:wifi\nWIFI-PROPERTIES.2GHZ:no\nWIFI-PROPERTIES.5GHZ:yes\n\n\
                      GENERAL.DEVICE:zerogopro-wifi\nGENERAL.TYPE:wifi\nWIFI-PROPERTIES.5GHZ:no\n\n\
                      GENERAL.DEVICE:p2p-dev-wlan0\nGENERAL.TYPE:wifi-p2p\n\n\
                      GENERAL.DEVICE:wlan0\nGENERAL.TYPE:wifi\nWIFI-PROPERTIES.2GHZ:yes\nWIFI-PROPERTIES.5GHZ:no\n";
        assert_eq!(
            parse_adapters(output, |name| name == "wlan1"),
            vec![
                WifiAdapter {
                    device: "wlan0".into(),
                    usb: false,
                    supports_2ghz: true,
                    supports_5ghz: false
                },
                WifiAdapter {
                    device: "wlan1".into(),
                    usb: true,
                    supports_2ghz: false,
                    supports_5ghz: true
                },
            ],
        );
    }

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
