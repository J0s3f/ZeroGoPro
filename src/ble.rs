// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright © 2026 Josef H.B. Schneider <git@netpage.dk>
//! GoPro BLE control through BlueZ's D-Bus API.
//!
//! The camera must be in pairing mode the first time:
//! **Preferences → Connections → Connect Device → GoPro Quik App**.
//! After it has been paired in BlueZ (for example with `bluetoothctl pair`),
//! reconnecting works without pairing mode.
//!
//! This module uses `zbus` (pure Rust D-Bus) rather than the C `libdbus`
//! bindings, so the aarch64 binary cross-builds without a target sysroot.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use zbus::blocking::{Connection, MessageIterator, Proxy};
use zbus::message::Type as MessageType;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};
use zbus::MatchRule;

use crate::config::{CameraWifiConfig, WifiBand};
use crate::model::WifiAdapter;

type ManagedObjects = HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedValue>>>;

const ADAPTER_SERVICE: &str = "org.bluez";
const ADAPTER_IFACE: &str = "org.bluez.Adapter1";
const DEVICE_IFACE: &str = "org.bluez.Device1";
const CHAR_IFACE: &str = "org.bluez.GattCharacteristic1";
const PROP_IFACE: &str = "org.freedesktop.DBus.Properties";
const GOPRO_ADVERT_UUID: &str = "0000fea6-0000-1000-8000-00805f9b34fb";

const WAP_SSID: &str = "0002";
const WAP_PASSWORD: &str = "0003";
const WAP_POWER: &str = "0004";
const CQ_COMMAND: &str = "0072";
const CQ_COMMAND_RESP: &str = "0073";
const CQ_SETTINGS: &str = "0074";
const CQ_SETTINGS_RESP: &str = "0075";
const CQ_QUERY: &str = "0076";
const CQ_QUERY_RESP: &str = "0077";

const CMD_SHUTTER: u8 = 0x01;
const CMD_GET_SETTINGS: u8 = 0x12;
const CMD_GET_STATUSES: u8 = 0x13;
const CMD_GET_SETTING_CAPABILITIES: u8 = 0x32;
const CMD_ENABLE_WIFI: u8 = 0x17;
const CMD_GET_HW_INFO: u8 = 0x3C;
const CMD_LOAD_GROUP: u8 = 0x3E;
const CMD_LOAD_PRESET: u8 = 0x40;
const CMD_PAIRING_COMPLETE: u8 = 0x03;

const SETTING_LED: u8 = 91;
const LED_KEEP_ALIVE: u8 = 66;
const SETTING_WIRELESS_BAND: u8 = 178;
const STATUS_WIRELESS_BAND: u8 = 76;
const STATUS_5GHZ_AVAILABLE: u8 = 81;

pub use crate::model::BleDevice;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BleInfo {
    pub model: Option<String>,
    pub firmware: Option<String>,
    pub serial: Option<String>,
    pub ssid: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BleWifi {
    pub ssid: String,
    pub password: String,
}

#[derive(Debug, Clone, Default)]
pub struct BleStatus {
    pub available: bool,
    pub adapter: Option<String>,
    pub error: Option<String>,
}

/// Packetization used by the GoPro GATT protocol.
pub fn encode_packets(payload: &[u8]) -> Vec<Vec<u8>> {
    if payload.is_empty() {
        return vec![vec![0x00]];
    }
    let mut packets = Vec::new();
    let len = payload.len();
    let first_header = [0x20 | ((len >> 8) as u8 & 0x1F), (len & 0xFF) as u8];
    let first_payload = len.min(18);
    let mut packet = Vec::with_capacity(2 + first_payload);
    packet.extend_from_slice(&first_header);
    packet.extend_from_slice(&payload[..first_payload]);
    packets.push(packet);
    let mut offset = first_payload;
    let mut counter = 0u8;
    while offset < len {
        let chunk = (len - offset).min(19);
        let mut packet = Vec::with_capacity(1 + chunk);
        packet.push(0x80 | (counter & 0x0F));
        packet.extend_from_slice(&payload[offset..offset + chunk]);
        packets.push(packet);
        offset += chunk;
        counter = counter.wrapping_add(1) & 0x0F;
    }
    packets
}

/// Incremental depacketizer for one characteristic.
#[derive(Default)]
pub struct PacketAccumulator {
    expected: usize,
    buf: Vec<u8>,
    started: bool,
}

impl PacketAccumulator {
    pub fn push(&mut self, packet: &[u8]) -> Option<Vec<u8>> {
        if packet.is_empty() {
            return None;
        }
        if packet[0] & 0x80 != 0 {
            if !self.started {
                return None;
            }
            self.buf.extend_from_slice(&packet[1..]);
        } else {
            self.buf.clear();
            self.started = true;
            let mode = (packet[0] & 0x60) >> 5;
            let body = match mode {
                0 => {
                    self.expected = (packet[0] & 0x1F) as usize;
                    &packet[1..]
                }
                1 => {
                    if packet.len() < 2 {
                        self.started = false;
                        return None;
                    }
                    self.expected = (((packet[0] & 0x1F) as usize) << 8) | packet[1] as usize;
                    &packet[2..]
                }
                2 => {
                    if packet.len() < 3 {
                        self.started = false;
                        return None;
                    }
                    self.expected = ((packet[1] as usize) << 8) | packet[2] as usize;
                    &packet[3..]
                }
                _ => {
                    self.started = false;
                    return None;
                }
            };
            self.buf.extend_from_slice(body);
        }
        if self.started && self.buf.len() >= self.expected {
            let message = self.buf[..self.expected].to_vec();
            self.buf.clear();
            self.started = false;
            return Some(message);
        }
        None
    }
}

#[derive(Default)]
struct Inbox {
    queue: Mutex<VecDeque<(String, Vec<u8>)>>,
    cv: Condvar,
}

impl Inbox {
    fn push(&self, role: String, value: Vec<u8>) {
        if let Ok(mut queue) = self.queue.lock() {
            queue.push_back((role, value));
            if queue.len() > 64 {
                queue.pop_front();
            }
            self.cv.notify_all();
        }
    }

    fn take(&self, role: &str, timeout: Duration) -> Option<Vec<u8>> {
        let deadline = Instant::now() + timeout;
        let mut queue = self.queue.lock().ok()?;
        loop {
            if let Some(index) = queue.iter().position(|(item_role, _)| item_role == role) {
                return queue.remove(index).map(|(_, value)| value);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            let (guard, _) = self.cv.wait_timeout(queue, left).ok()?;
            queue = guard;
        }
    }
}

pub struct BleSession {
    conn: Connection,
    device_path: OwnedObjectPath,
    chars: HashMap<String, OwnedObjectPath>,
    inbox: Arc<Inbox>,
    address: String,
    name: String,
    notifier: Option<std::thread::JoinHandle<()>>,
}

impl BleSession {
    pub fn address(&self) -> &str {
        &self.address
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn read_wifi(&self) -> Result<BleWifi, String> {
        let ssid = self.read_text(WAP_SSID)?;
        let password = self.read_text(WAP_PASSWORD)?;
        Ok(BleWifi { ssid, password })
    }

    pub fn wifi_power(&self, enable: bool) -> Result<(), String> {
        // The WAP_POWER characteristic is a direct write of 0/1.
        let path = self
            .chars
            .get(WAP_POWER)
            .ok_or("camera has no Wi-Fi power characteristic")?;
        self.write_char(path, &[u8::from(enable)])?;
        Ok(())
    }

    pub fn enable_wifi(&self) -> Result<(), String> {
        self.command(CMD_ENABLE_WIFI, &[1])
    }

    pub fn wifi_state(&self) -> Result<Vec<u8>, String> {
        self.read_char("0005")
    }

    pub fn shutter_start(&self) -> Result<(), String> {
        self.command(CMD_SHUTTER, &[1])
    }

    pub fn shutter_stop(&self) -> Result<(), String> {
        self.command(CMD_SHUTTER, &[0])
    }

    pub fn load_group(&self, group: i64) -> Result<(), String> {
        self.command(CMD_LOAD_GROUP, &(group as u16).to_be_bytes())
    }

    pub fn load_preset(&self, preset: i64) -> Result<(), String> {
        self.command(CMD_LOAD_PRESET, &(preset as u32).to_be_bytes())
    }

    pub fn pairing_complete(&self) -> Result<(), String> {
        self.command(CMD_PAIRING_COMPLETE, &[])
    }

    /// Write an 8-bit camera setting.
    pub fn set_setting(&self, id: u8, value: u8) -> Result<(), String> {
        let path = self
            .chars
            .get(CQ_SETTINGS)
            .ok_or("camera has no settings characteristic")?;
        self.write_packetized(path, &[id, 1, value])?;
        let response = self
            .inbox
            .take(CQ_SETTINGS_RESP, Duration::from_secs(3))
            .ok_or_else(|| format!("timeout setting {id}"))?;
        if response.first().copied() != Some(id) || response.get(1).copied().unwrap_or(1) != 0 {
            return Err(format!("camera rejected setting {id}={value}"));
        }
        Ok(())
    }

    pub fn set_wireless_band_2g(&self) -> Result<(), String> {
        self.set_wireless_band(WifiBand::Ghz2)
    }

    pub fn set_wireless_band(&self, band: WifiBand) -> Result<(), String> {
        self.set_setting(
            SETTING_WIRELESS_BAND,
            match band {
                WifiBand::Ghz2 => 0,
                WifiBand::Ghz5 => 1,
            },
        )
    }

    pub fn configure_wireless_band(
        &self,
        config: &CameraWifiConfig,
        adapter: &WifiAdapter,
    ) -> Result<WifiBand, String> {
        let mut available = self
            .query_elements(
                CMD_GET_SETTING_CAPABILITIES,
                &[SETTING_WIRELESS_BAND],
                CQ_QUERY_RESP,
            )
            .ok()
            .and_then(|response| wireless_band_capabilities(&response));
        let status = self
            .query_elements(
                CMD_GET_STATUSES,
                &[STATUS_WIRELESS_BAND, STATUS_5GHZ_AVAILABLE],
                CQ_QUERY_RESP,
            )
            .and_then(|response| tlv_response_to_json(&response, "status"))
            .ok();
        let current = status
            .as_ref()
            .and_then(|value| match value["status"]["76"].as_u64() {
                Some(0) => Some(WifiBand::Ghz2),
                Some(1) => Some(WifiBand::Ghz5),
                _ => None,
            });
        if status
            .as_ref()
            .is_some_and(|value| value["status"]["81"].as_u64() == Some(0))
        {
            available
                .get_or_insert_with(|| vec![WifiBand::Ghz2])
                .retain(|band| *band != WifiBand::Ghz5);
        }
        crate::worker::trace(|| {
            format!("GoPro Wi-Fi band capabilities: {available:?}; current: {current:?}")
        });
        let candidates = config.common_bands(adapter, available.as_deref());
        if candidates.is_empty() {
            return Err("GoPro and adapter share no Wi-Fi band".into());
        }
        for &band in &candidates {
            match self.set_wireless_band(band) {
                Ok(()) => return Ok(band),
                Err(error) => {
                    crate::worker::trace(|| format!("GoPro Wi-Fi band {}: {error}", band.label()));
                    // Some cameras reject a write while already on the band.
                    if Some(band) == current {
                        return Ok(band);
                    }
                }
            }
        }
        if let Some(band) = current.filter(|band| !candidates.contains(band)) {
            return Err(format!(
                "GoPro is on {}. Adapter cannot use it",
                band.label()
            ));
        }
        Err("GoPro refused the supported Wi-Fi bands".into())
    }

    pub fn reboot(&self) -> Result<(), String> {
        self.command(0x11, &[])
    }

    pub fn keep_alive(&self) -> Result<(), String> {
        // LED setting 91, special value 66: keep alive without changing LED.
        let path = self
            .chars
            .get(CQ_SETTINGS)
            .ok_or("camera has no settings characteristic")?;
        self.write_packetized(path, &[SETTING_LED, 1, LED_KEEP_ALIVE])?;
        let _ = self
            .inbox
            .take(CQ_SETTINGS_RESP, Duration::from_millis(800));
        Ok(())
    }

    pub fn status_json(&self) -> Result<serde_json::Value, String> {
        let response = self.query(CMD_GET_STATUSES, CQ_QUERY_RESP)?;
        tlv_response_to_json(&response, "status")
    }

    pub fn settings_json(&self) -> Result<serde_json::Value, String> {
        // Settings are queried on the Query characteristic but answered on the
        // Settings Response characteristic.
        let path = self
            .chars
            .get(CQ_QUERY)
            .ok_or("camera has no query characteristic")?;
        self.write_packetized(path, &[CMD_GET_SETTINGS])?;
        let response = self
            .inbox
            .take(CQ_QUERY_RESP, Duration::from_secs(4))
            .ok_or("timeout waiting for settings")?;
        tlv_response_to_json(&response, "settings")
    }

    pub fn info(&self) -> Result<BleInfo, String> {
        let response = self.command_response(CMD_GET_HW_INFO, &[])?;
        if response.first().copied() != Some(CMD_GET_HW_INFO) {
            return Err("unexpected hardware info response".into());
        }
        if response.get(1).copied().unwrap_or(1) != 0 {
            return Err("camera hardware info not ready".into());
        }
        parse_hw_info(&response[2..])
    }

    pub fn is_ready(&self) -> bool {
        self.info().is_ok()
    }

    pub fn disconnect(mut self) {
        if let Some(notifier) = self.notifier.take() {
            // The notification iterator blocks in D-Bus; dropping the process
            // or closing the bus unblocks it. Do not join here.
            drop(notifier);
        }
        let proxy = Proxy::new(
            &self.conn,
            ADAPTER_SERVICE,
            self.device_path.clone(),
            DEVICE_IFACE,
        );
        if let Ok(proxy) = proxy {
            let _: Result<(), _> = proxy.call("Disconnect", &());
        }
    }

    fn command(&self, id: u8, params: &[u8]) -> Result<(), String> {
        let response = self.command_response(id, params)?;
        if response.len() < 2 {
            return Err("short command response".into());
        }
        if response[1] != 0 {
            return Err(format!(
                "camera command 0x{id:02x} failed (status {})",
                response[1]
            ));
        }
        Ok(())
    }

    fn command_response(&self, id: u8, params: &[u8]) -> Result<Vec<u8>, String> {
        let path = self
            .chars
            .get(CQ_COMMAND)
            .ok_or("camera has no command characteristic")?;
        let mut payload = vec![id];
        if !params.is_empty() {
            payload.push(params.len() as u8);
            payload.extend_from_slice(params);
        }
        self.write_packetized(path, &payload)?;
        let response = self
            .inbox
            .take(CQ_COMMAND_RESP, Duration::from_secs(5))
            .ok_or_else(|| format!("timeout waiting for command 0x{id:02x}"))?;
        if response.first().copied() != Some(id) {
            return Err(format!(
                "unexpected command response 0x{:02x} for 0x{id:02x}",
                response.first().copied().unwrap_or(0)
            ));
        }
        Ok(response)
    }

    fn query(&self, id: u8, response_role: &str) -> Result<Vec<u8>, String> {
        self.query_elements(id, &[], response_role)
    }

    fn query_elements(&self, id: u8, ids: &[u8], response_role: &str) -> Result<Vec<u8>, String> {
        let path = self
            .chars
            .get(CQ_QUERY)
            .ok_or("camera has no query characteristic")?;
        let mut payload = vec![id];
        payload.extend_from_slice(ids);
        self.write_packetized(path, &payload)?;
        let response = self
            .inbox
            .take(response_role, Duration::from_secs(4))
            .ok_or_else(|| format!("timeout waiting for query 0x{id:02x}"))?;
        if response.first().copied() != Some(id) {
            return Err(format!("unexpected query response for 0x{id:02x}"));
        }
        Ok(response)
    }

    fn read_text(&self, short: &str) -> Result<String, String> {
        let bytes = self.read_char(short)?;
        Ok(String::from_utf8_lossy(&bytes).trim().to_string())
    }

    fn read_char(&self, short: &str) -> Result<Vec<u8>, String> {
        let path = self
            .chars
            .get(short)
            .ok_or_else(|| format!("camera has no characteristic {short}"))?;
        let proxy = self.char_proxy(path)?;
        let options: HashMap<String, OwnedValue> = HashMap::new();
        proxy
            .call("ReadValue", &(options,))
            .map_err(|e| format!("read {short}: {e}"))
    }

    fn write_char(&self, path: &OwnedObjectPath, value: &[u8]) -> Result<(), String> {
        let proxy = self.char_proxy(path)?;
        let options: HashMap<String, OwnedValue> = HashMap::new();
        proxy
            .call::<_, _, ()>("WriteValue", &(value.to_vec(), options))
            .map_err(|e| format!("write GATT: {e}"))
    }

    fn write_packetized(&self, path: &OwnedObjectPath, payload: &[u8]) -> Result<(), String> {
        for packet in encode_packets(payload) {
            self.write_char(path, &packet)?;
        }
        Ok(())
    }

    fn char_proxy(&self, path: &OwnedObjectPath) -> Result<Proxy<'static>, String> {
        Proxy::new_owned(
            self.conn.clone(),
            ADAPTER_SERVICE.to_string(),
            path.clone(),
            CHAR_IFACE.to_string(),
        )
        .map_err(|e| format!("GATT proxy: {e}"))
    }
}

impl Drop for BleSession {
    fn drop(&mut self) {
        if let Some(notifier) = self.notifier.take() {
            drop(notifier);
        }
    }
}

pub fn ble_status() -> BleStatus {
    match Connection::system() {
        Ok(conn) => match find_adapter(&conn) {
            Ok((path, _proxy)) => BleStatus {
                available: true,
                adapter: Some(path.to_string()),
                error: None,
            },
            Err(error) => BleStatus {
                available: false,
                adapter: None,
                error: Some(error),
            },
        },
        Err(error) => BleStatus {
            available: false,
            adapter: None,
            error: Some(format!("system D-Bus: {error}")),
        },
    }
}

/// Scan for advertising GoPro cameras. Returns devices whose name starts with
/// "GoPro" or whose advertisement carries service 0xFEA6.
pub fn scan(duration: Duration) -> Result<Vec<BleDevice>, String> {
    let conn = Connection::system().map_err(|e| format!("system D-Bus: {e}"))?;
    let (adapter_path, adapter) = find_adapter(&conn)?;
    let _: () = adapter
        .call("SetDiscoveryFilter", &(discovery_filter(),))
        .unwrap_or(());
    let _: () = adapter
        .call("StartDiscovery", &())
        .map_err(|e| format!("start discovery: {e}"))?;
    let deadline = Instant::now() + duration;
    let mut found: HashMap<String, BleDevice> = HashMap::new();
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(400));
        let objects = managed_objects(&conn)?;
        for (_, interfaces) in objects {
            if let Some(device) = interfaces.get(DEVICE_IFACE) {
                if let Some(info) = device_from_props(device) {
                    let entry = found
                        .entry(info.address.clone())
                        .or_insert_with(|| info.clone());
                    if info.rssi.is_some() {
                        *entry = info;
                    }
                }
            }
        }
    }
    let _: () = adapter.call("StopDiscovery", &()).unwrap_or(());
    let _ = adapter_path;
    let mut devices: Vec<_> = found.into_values().collect();
    devices.sort_by(|a, b| b.rssi.cmp(&a.rssi));
    Ok(devices)
}

/// Pair using BlueZ's own agent through `bluetoothctl`.
///
/// This is the user-facing path: it registers a NoInputNoOutput agent,
/// pairs, and trusts the camera so reconnects do not need pairing mode.
pub fn pair_with_agent(address: &str) -> Result<(), String> {
    use std::process::Command;

    if is_paired(address).unwrap_or(false) {
        let _ = Command::new("bluetoothctl")
            .args(["trust", address])
            .status();
        return Ok(());
    }
    let output = Command::new("bluetoothctl")
        .args([
            "--agent",
            "NoInputNoOutput",
            "--timeout",
            "45",
            "pair",
            address,
        ])
        .output()
        .map_err(|e| format!("run bluetoothctl: {e}"))?;
    if !is_paired(address).unwrap_or(false) {
        let text = String::from_utf8_lossy(&output.stdout);
        let error = String::from_utf8_lossy(&output.stderr);
        let detail = format!("{text}\n{error}");
        return Err(if detail.contains("Failed to pair") {
            "pairing failed. Put the camera in pairing mode: Preferences > Connections > Connect Device > GoPro Quik App, and confirm on the camera".into()
        } else {
            format!(
                "pairing failed: {}",
                detail.trim().chars().take(200).collect::<String>()
            )
        });
    }
    let _ = Command::new("bluetoothctl")
        .args(["trust", address])
        .status();
    Ok(())
}

pub fn is_paired(address: &str) -> Result<bool, String> {
    let conn = Connection::system().map_err(|e| format!("system D-Bus: {e}"))?;
    let (path, _) = find_device(&conn, address)?;
    let objects = managed_objects(&conn)?;
    let props = objects
        .get(&path)
        .and_then(|interfaces| interfaces.get(DEVICE_IFACE))
        .ok_or("device properties missing")?;
    Ok(prop_bool(props, "Paired").unwrap_or(false))
}

/// Pair a camera with BlueZ. The camera must be in pairing mode.
pub fn pair(address: &str) -> Result<(), String> {
    let conn = Connection::system().map_err(|e| format!("system D-Bus: {e}"))?;
    let (path, _) = find_device(&conn, address)?;
    let device = Proxy::new(&conn, ADAPTER_SERVICE, path, DEVICE_IFACE)
        .map_err(|e| format!("device proxy: {e}"))?;
    let _: () = device
        .call("Pair", &())
        .map_err(|e| format!("pair {address}: {e} (camera in pairing mode?)"))?;
    Ok(())
}

/// Reset the adapter power. Some controllers abort a LE connection once after
/// idle; a power cycle clears that state without losing bonds.
pub fn power_cycle_adapter() -> Result<(), String> {
    let conn = Connection::system().map_err(|e| format!("system D-Bus: {e}"))?;
    let (_, adapter) = find_adapter(&conn)?;
    let _: Result<(), _> = adapter.set_property("Powered", false);
    std::thread::sleep(Duration::from_millis(800));
    let _: Result<(), _> = adapter.set_property("Powered", true);
    std::thread::sleep(Duration::from_millis(800));
    Ok(())
}

/// Connect with a wake fallback. A sleeping GoPro can reject the first zbus
/// Connect with `le-connection-abort-by-local`; `bluetoothctl connect` reliably
/// wakes it, after which the session can be built.
pub fn connect_with_retry(address: &str) -> Result<BleSession, String> {
    match connect(address) {
        Ok(session) => return Ok(session),
        Err(first) => {
            let _ = std::process::Command::new("bluetoothctl")
                .args(["--timeout", "20", "connect", address])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
            std::thread::sleep(Duration::from_millis(700));
            match connect(address) {
                Ok(session) => Ok(session),
                Err(second) => {
                    let _ = power_cycle_adapter();
                    std::thread::sleep(Duration::from_millis(700));
                    connect(address)
                        .map_err(|third| format!("{first}; wake: {second}; retry: {third}"))
                }
            }
        }
    }
}

/// Connect to a paired camera and enumerate its GATT characteristics.
pub fn connect(address: &str) -> Result<BleSession, String> {
    let conn = Connection::system().map_err(|e| format!("system D-Bus: {e}"))?;
    let (device_path, device_proxy) = find_device(&conn, address)?;
    let connected: bool = device_proxy
        .get_property("Connected")
        .map_err(|e| format!("device Connected: {e}"))?;
    if !connected {
        let _: () = device_proxy
            .call("Connect", &())
            .map_err(|e| format!("connect {address}: {e} (pair the camera first?)"))?;
    }
    let deadline = Instant::now() + Duration::from_secs(12);
    let mut objects = managed_objects(&conn)?;
    loop {
        let interfaces = objects
            .get(&device_path)
            .ok_or_else(|| "device disappeared".to_string())?;
        let props = interfaces
            .get(DEVICE_IFACE)
            .ok_or_else(|| "device properties missing".to_string())?;
        let connected = prop_bool(props, "Connected").unwrap_or(false);
        let resolved = prop_bool(props, "ServicesResolved").unwrap_or(false);
        if connected && resolved {
            break;
        }
        if Instant::now() >= deadline {
            return Err("timed out waiting for GATT services".into());
        }
        std::thread::sleep(Duration::from_millis(300));
        objects = managed_objects(&conn)?;
    }

    let name = prop_string(
        objects
            .get(&device_path)
            .and_then(|i| i.get(DEVICE_IFACE))
            .unwrap_or(&HashMap::new()),
        "Name",
    )
    .unwrap_or_else(|| address.to_string());

    let mut chars = HashMap::new();
    for (path, interfaces) in &objects {
        let Some(char_props) = interfaces.get(CHAR_IFACE) else {
            continue;
        };
        let Some(uuid) = prop_string(char_props, "UUID") else {
            continue;
        };
        let short = short_uuid(&uuid);
        if let Some(short) = short {
            chars.insert(short, path.clone());
        }
    }
    if !chars.contains_key(CQ_COMMAND)
        || !chars.contains_key(CQ_COMMAND_RESP)
        || !chars.contains_key(CQ_QUERY)
    {
        return Err("camera GATT service is incomplete (not a GoPro?)".into());
    }

    // Subscribe to every notifiable Control/Query characteristic. The camera
    // does not cache subscriptions, so this must happen on every connection.
    for short in [CQ_COMMAND_RESP, CQ_SETTINGS_RESP, CQ_QUERY_RESP] {
        if let Some(path) = chars.get(short) {
            if let Ok(proxy) = Proxy::new_owned(
                conn.clone(),
                ADAPTER_SERVICE.to_string(),
                path.clone(),
                CHAR_IFACE.to_string(),
            ) {
                let _: Result<(), _> = proxy.call("StartNotify", &());
            }
        }
    }

    let inbox = Arc::new(Inbox::default());
    let notifier = start_notifier(conn.clone(), chars.clone(), inbox.clone())?;
    let session = BleSession {
        conn,
        device_path,
        chars,
        inbox,
        address: address.to_string(),
        name,
        notifier: Some(notifier),
    };

    // BLE takes a few seconds to become ready. Poll Get Hardware Info.
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        if session.is_ready() {
            let _ = session.pairing_complete();
            return Ok(session);
        }
        if Instant::now() >= deadline {
            return Err("camera connected but BLE is not ready".into());
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

fn start_notifier(
    conn: Connection,
    chars: HashMap<String, OwnedObjectPath>,
    inbox: Arc<Inbox>,
) -> Result<std::thread::JoinHandle<()>, String> {
    let path_to_short: HashMap<String, String> = chars
        .iter()
        .map(|(short, path)| (path.to_string(), short.clone()))
        .collect();
    let rule = MatchRule::builder()
        .msg_type(MessageType::Signal)
        .interface(PROP_IFACE)
        .map_err(|e| format!("match rule: {e}"))?
        .member("PropertiesChanged")
        .map_err(|e| format!("match rule: {e}"))?
        .build();
    let mut iterator = MessageIterator::for_match_rule(rule, &conn, Some(256))
        .map_err(|e| format!("notification stream: {e}"))?;
    std::thread::Builder::new()
        .name("zerogopro-ble-rx".into())
        .spawn(move || {
            let mut accumulators: HashMap<String, PacketAccumulator> = HashMap::new();
            while let Some(message) = iterator.next() {
                let Ok(message) = message else { continue };
                let Some(path) = message.header().path().map(|p| p.to_string()) else {
                    continue;
                };
                let Some(short) = path_to_short.get(&path) else {
                    continue;
                };
                let body = message.body();
                let Ok((iface, changed, _invalidated)) =
                    body.deserialize::<(String, HashMap<String, OwnedValue>, Vec<String>)>()
                else {
                    continue;
                };
                if iface != CHAR_IFACE {
                    continue;
                }
                let Some(value) = changed.get("Value") else {
                    continue;
                };
                let Ok(bytes) = Vec::<u8>::try_from(value.clone()) else {
                    continue;
                };
                let accumulator = accumulators.entry(short.clone()).or_default();
                if let Some(message) = accumulator.push(&bytes) {
                    inbox.push(short.clone(), message);
                }
            }
        })
        .map_err(|e| format!("notification thread: {e}"))
}

fn find_adapter(conn: &Connection) -> Result<(OwnedObjectPath, Proxy<'static>), String> {
    let objects = managed_objects(conn)?;
    let (path, _) = objects
        .iter()
        .find_map(|(path, interfaces)| {
            interfaces
                .contains_key(ADAPTER_IFACE)
                .then_some((path.clone(), ()))
        })
        .ok_or("no Bluetooth adapter (is bluetoothd running?)")?;
    let proxy = Proxy::new_owned(
        conn.clone(),
        ADAPTER_SERVICE.to_string(),
        path.clone(),
        ADAPTER_IFACE.to_string(),
    )
    .map_err(|e| format!("adapter proxy: {e}"))?;
    let _: () = proxy
        .call("SetDiscoveryFilter", &(discovery_filter(),))
        .unwrap_or(());
    let _: Result<(), _> = proxy.set_property("Powered", true);
    Ok((path, proxy))
}

fn managed_objects(conn: &Connection) -> Result<ManagedObjects, String> {
    let om = Proxy::new(
        conn,
        ADAPTER_SERVICE,
        "/",
        "org.freedesktop.DBus.ObjectManager",
    )
    .map_err(|e| format!("object manager: {e}"))?;
    om.call("GetManagedObjects", &())
        .map_err(|e| format!("GetManagedObjects: {e}"))
}

fn find_device(
    conn: &Connection,
    address: &str,
) -> Result<(OwnedObjectPath, Proxy<'static>), String> {
    let objects = managed_objects(conn)?;
    let (path, _) = objects
        .iter()
        .find_map(|(path, interfaces)| {
            let props = interfaces.get(DEVICE_IFACE)?;
            let addr = prop_string(props, "Address")?;
            (addr.eq_ignore_ascii_case(address)).then_some((path.clone(), ()))
        })
        .ok_or_else(|| format!("device {address} is not known to BlueZ (scan/pair first)"))?;
    let proxy = Proxy::new_owned(
        conn.clone(),
        ADAPTER_SERVICE.to_string(),
        path.clone(),
        DEVICE_IFACE.to_string(),
    )
    .map_err(|e| format!("device proxy: {e}"))?;
    Ok((path, proxy))
}

fn discovery_filter() -> HashMap<String, OwnedValue> {
    // Keep discovery broad; we filter on 0xFEA6/name in device_from_props.
    HashMap::new()
}

fn device_from_props(props: &HashMap<String, OwnedValue>) -> Option<BleDevice> {
    let address = prop_string(props, "Address")?;
    let name = prop_string(props, "Name").unwrap_or_else(|| address.clone());
    let uuids = props
        .get("UUIDs")
        .and_then(|v| Vec::<String>::try_from(v.clone()).ok());
    let advertised = uuids
        .map(|uuids| {
            uuids
                .iter()
                .any(|uuid| uuid.eq_ignore_ascii_case(GOPRO_ADVERT_UUID))
        })
        .unwrap_or(false);
    let named =
        name.to_ascii_lowercase().contains("gopro") || name.to_ascii_lowercase().contains("hero");
    let service_data = props
        .get("ServiceData")
        .and_then(|v| HashMap::<String, OwnedValue>::try_from(v.clone()).ok())
        .map(|map| {
            map.keys()
                .any(|key| key.eq_ignore_ascii_case(GOPRO_ADVERT_UUID))
        })
        .unwrap_or(false);
    let manufacturer = props
        .get("ManufacturerData")
        .and_then(|v| HashMap::<u16, OwnedValue>::try_from(v.clone()).ok())
        .map(|map| map.contains_key(&0x02F2))
        .unwrap_or(false);
    if !(advertised || named || service_data || manufacturer) {
        return None;
    }
    let rssi = props
        .get("RSSI")
        .and_then(|v| i16::try_from(v.clone()).ok());
    let paired = prop_bool(props, "Paired").unwrap_or(false);
    let connected = prop_bool(props, "Connected").unwrap_or(false);
    let pairing = manufacturer_data_pairing(props).unwrap_or(false);
    Some(BleDevice {
        address,
        name,
        paired,
        connected,
        rssi,
        pairing,
    })
}

fn manufacturer_data_pairing(props: &HashMap<String, OwnedValue>) -> Option<bool> {
    let map = props
        .get("ManufacturerData")
        .and_then(|v| HashMap::<u16, OwnedValue>::try_from(v.clone()).ok())?;
    let data = Vec::<u8>::try_from(map.get(&0x02F2)?.clone()).ok()?;
    // schema byte, camera status byte; bit 2 is pairing state.
    let status = data.get(1)?;
    Some(status & 0x04 != 0)
}

fn prop_string(props: &HashMap<String, OwnedValue>, key: &str) -> Option<String> {
    props
        .get(key)
        .and_then(|v| String::try_from(v.clone()).ok())
}

fn prop_bool(props: &HashMap<String, OwnedValue>, key: &str) -> Option<bool> {
    props.get(key).and_then(|v| bool::try_from(v.clone()).ok())
}

fn short_uuid(uuid: &str) -> Option<String> {
    let uuid = uuid.to_ascii_lowercase();
    let prefix = uuid.strip_prefix("b5f9")?;
    Some(prefix[..4].to_string())
}

fn wireless_band_capabilities(response: &[u8]) -> Option<Vec<WifiBand>> {
    let [CMD_GET_SETTING_CAPABILITIES, 0, entries @ ..] = response else {
        return None;
    };
    let mut entries = entries;
    let mut bands = Vec::new();
    while let [id, len, values @ ..] = entries {
        let (value, rest) = values.split_at_checked(*len as usize)?;
        if *id == SETTING_WIRELESS_BAND {
            // Capability replies can repeat the setting ID for each option.
            bands.extend(value.iter().filter_map(|option| match option {
                0 => Some(WifiBand::Ghz2),
                1 => Some(WifiBand::Ghz5),
                _ => None,
            }));
        }
        entries = rest;
    }
    (!bands.is_empty()).then_some(bands)
}

fn tlv_response_to_json(response: &[u8], kind: &str) -> Result<serde_json::Value, String> {
    if response.len() < 2 {
        return Err("short TLV response".into());
    }
    let status = response[1];
    if status != 0 {
        return Err(format!("camera TLV query failed (status {status})"));
    }
    let mut map = serde_json::Map::new();
    let mut offset = 2;
    while offset + 2 <= response.len() {
        let id = response[offset] as u32;
        let len = response[offset + 1] as usize;
        offset += 2;
        if offset + len > response.len() {
            break;
        }
        let value = &response[offset..offset + len];
        offset += len;
        let json_value = if matches!(id, 26 | 28 | 29 | 30 | 122) {
            serde_json::Value::from(
                String::from_utf8_lossy(value)
                    .trim_end_matches('\0')
                    .to_string(),
            )
        } else if len == 1 {
            serde_json::Value::from(value[0])
        } else if len <= 8 {
            let mut number: u64 = 0;
            for byte in value {
                number = (number << 8) | u64::from(*byte);
            }
            serde_json::Value::from(number)
        } else if let Ok(text) = std::str::from_utf8(value) {
            serde_json::Value::from(text.trim_end_matches('\0'))
        } else {
            continue;
        };
        map.insert(id.to_string(), json_value);
    }
    Ok(serde_json::json!({ kind: map }))
}

fn parse_hw_info(data: &[u8]) -> Result<BleInfo, String> {
    // The hardware info response is a packed structure with length-prefixed
    // strings. Only the useful fields are decoded here.
    if data.len() < 5 {
        return Err("short hardware info".into());
    }
    let mut offset = 0;
    offset += 1; // padding
    offset += 4; // model number
    let model = read_lp_string(data, &mut offset);
    offset += 1; // padding
    offset += 4; // board type
    let firmware = read_lp_string(data, &mut offset);
    let serial = read_lp_string(data, &mut offset);
    let ssid = read_lp_string(data, &mut offset);
    Ok(BleInfo {
        model,
        firmware,
        serial,
        ssid,
    })
}

fn read_lp_string(data: &[u8], offset: &mut usize) -> Option<String> {
    let len = *data.get(*offset)? as usize;
    *offset += 1;
    let end = *offset + len;
    let text = data.get(*offset..end)?;
    *offset = end;
    Some(
        String::from_utf8_lossy(text)
            .trim_end_matches('\0')
            .to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn camera_band_capabilities_decode_repeated_values_and_ignore_unavailable_queries() {
        assert_eq!(
            wireless_band_capabilities(&[0x32, 0, 178, 1, 0, 178, 1, 1]),
            Some(vec![WifiBand::Ghz2, WifiBand::Ghz5])
        );
        assert_eq!(
            wireless_band_capabilities(&[0x32, 0, 178, 1, 1]),
            Some(vec![WifiBand::Ghz5])
        );
        assert_eq!(wireless_band_capabilities(&[0x32, 0, 178, 0]), None);
        assert_eq!(wireless_band_capabilities(&[0x32, 1]), None);
        assert_eq!(wireless_band_capabilities(&[0x32, 0, 178, 2, 1]), None);
    }

    #[test]
    fn packetizes_small_and_large_messages() {
        let small = encode_packets(&[0x01, 0x01, 0x01]);
        assert_eq!(small, vec![vec![0x20, 0x03, 0x01, 0x01, 0x01]]);
        let payload: Vec<u8> = (0..40).collect();
        let packets = encode_packets(&payload);
        assert_eq!(packets.len(), 3);
        let mut acc = PacketAccumulator::default();
        let mut out = None;
        for packet in packets {
            out = acc.push(&packet);
        }
        assert_eq!(out, Some(payload));
    }

    #[test]
    fn parses_tlv_response() {
        let response = [0x13, 0x00, 70, 1, 87, 96, 2, 0x03, 0xE8];
        let value = tlv_response_to_json(&response, "status").unwrap();
        assert_eq!(value["status"]["70"], 87);
        assert_eq!(value["status"]["96"], 1000);
    }

    #[test]
    fn parses_hardware_info() {
        let mut data = vec![0, 0, 0, 0, 1];
        data.push(3);
        data.extend_from_slice(b"HER");
        data.push(0);
        data.extend_from_slice(&[0, 0, 0, 1]);
        data.push(5);
        data.extend_from_slice(b"v2.30");
        data.push(4);
        data.extend_from_slice(b"1234");
        data.push(10);
        data.extend_from_slice(b"GoPro 1234");
        data.push(0);
        let info = parse_hw_info(&data).unwrap();
        assert_eq!(info.model.as_deref(), Some("HER"));
        assert_eq!(info.firmware.as_deref(), Some("v2.30"));
        assert_eq!(info.serial.as_deref(), Some("1234"));
        assert_eq!(info.ssid.as_deref(), Some("GoPro 1234"));
    }
}
