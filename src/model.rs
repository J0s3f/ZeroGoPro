// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright © 2026 Josef H.B. Schneider <git@netpage.dk>
//! Camera-facing data model.
//!
//! The GoPro HTTP API mostly speaks in numeric IDs: status 70 is battery
//! percentage, status 96 is the active preset group, settings 2/3 are
//! resolution and frame rate. This module turns a `/gopro/camera/state`
//! document into a small typed snapshot the UI can render without knowing the
//! protocol.

use serde_json::{Map, Value};

pub const GROUP_VIDEO: i64 = 1000;
pub const GROUP_PHOTO: i64 = 1001;
pub const GROUP_TIMELAPSE: i64 = 1002;
pub const GROUP_GENERAL: i64 = 2000;

pub fn group_name(id: i64) -> &'static str {
    match id {
        GROUP_VIDEO => "VIDEO",
        GROUP_PHOTO => "PHOTO",
        GROUP_TIMELAPSE => "TIME LAPSE",
        GROUP_GENERAL => "GENERAL",
        _ => "MODE",
    }
}

pub fn group_short(id: i64) -> &'static str {
    match id {
        GROUP_VIDEO => "VIDEO",
        GROUP_PHOTO => "PHOTO",
        GROUP_TIMELAPSE => "LAPSE",
        GROUP_GENERAL => "OTHER",
        _ => "MODE",
    }
}

/// Human-readable preset title. The IDs come from GoPro's `EnumPresetTitle`;
/// unknown IDs are handled by the caller.
pub fn preset_title(id: i64) -> Option<&'static str> {
    Some(match id {
        0 => "Activity",
        1 => "Standard",
        2 => "Cinematic",
        3 => "Photo",
        4 => "Live Burst",
        5 => "Burst",
        6 => "Night",
        7 => "Time Warp",
        8 => "Time Lapse",
        9 => "Night Lapse",
        10 => "Video",
        11 => "Slo-Mo",
        13 => "Photo 2",
        14 => "Panorama",
        16 => "Time Warp 2",
        18 => "Custom",
        19 => "Air",
        20 => "Bike",
        21 => "Epic",
        22 => "Indoor",
        23 => "Motor",
        24 => "Mounted",
        25 => "Outdoor",
        26 => "POV",
        27 => "Selfie",
        28 => "Skate",
        29 => "Snow",
        30 => "Trail",
        31 => "Travel",
        32 => "Water",
        33 => "Looping",
        34 => "Stars",
        35 => "Action",
        36 => "Follow Cam",
        37 => "Surf",
        38 => "City",
        39 => "Shaky",
        40 => "Chesty",
        41 => "Helmet",
        42 => "Bite",
        43 => "Custom Cinematic",
        44 => "Vlog",
        45 => "FPV",
        46 => "HDR",
        47 => "Landscape",
        48 => "Log",
        49 => "Custom Slo-Mo",
        50 => "Tripod",
        58 => "Basic",
        59 => "Ultra Slo-Mo",
        60 => "Standard Endurance",
        61 => "Activity Endurance",
        62 => "Cinematic Endurance",
        63 => "Slo-Mo Endurance",
        64 => "Stationary 1",
        65 => "Stationary 2",
        66 => "Stationary 3",
        67 => "Stationary 4",
        68 => "Simple Video",
        69 => "Simple Time Warp",
        70 => "Simple Super Photo",
        71 => "Simple Night Photo",
        72 => "Simple Endurance",
        73 => "Highest Quality",
        74 => "Extended Battery",
        75 => "Longest Battery",
        76 => "Star Trail",
        77 => "Light Painting",
        78 => "Light Trail",
        79 => "Full Frame",
        82 => "Standard Quality",
        83 => "Basic Quality",
        93 => "Highest Quality Video",
        94 => "Custom",
        99 => "Standard",
        100 => "HDR",
        106 => "Burst Slo-Mo",
        125 => "4:3 Video",
        126 => "16:9 Video",
        127 => "16:9 Slo-Mo",
        131 => "Time Lapse Video",
        132 => "Time Lapse Photo",
        133 => "Night Lapse Video",
        134 => "Night Lapse Photo",
        143 => "Superview",
        _ => return None,
    })
}

fn as_i64(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => number.as_i64(),
        Value::String(text) => text.trim().parse().ok(),
        Value::Bool(flag) => Some(i64::from(*flag)),
        _ => None,
    }
}

fn as_bool(value: &Value) -> Option<bool> {
    match value {
        Value::Bool(flag) => Some(*flag),
        Value::Number(number) => number.as_i64().map(|n| n != 0),
        Value::String(text) => match text.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "on" | "yes" => Some(true),
            "0" | "false" | "off" | "no" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

fn status_value(state: &Value, id: u32) -> Option<i64> {
    let status = state.get("status")?.as_object()?;
    as_i64(status.get(id.to_string().as_str())?)
}

fn status_text(state: &Value, id: u32) -> Option<String> {
    let status = state.get("status")?.as_object()?;
    match status.get(id.to_string().as_str())? {
        Value::String(text) => Some(text.clone()),
        value => as_i64(value).map(|n| n.to_string()),
    }
}

fn setting_value(state: &Value, id: u32) -> Option<i64> {
    let settings = state.get("settings")?.as_object()?;
    as_i64(settings.get(id.to_string().as_str())?)
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CameraState {
    pub battery_percent: Option<u8>,
    pub battery_bars: Option<u8>,
    pub charging: bool,
    pub encoding: bool,
    pub busy: bool,
    pub ready: bool,
    pub overheating: bool,
    pub encoding_seconds: u64,
    pub group: i64,
    pub preset_id: Option<i64>,
    pub preset_name: Option<String>,
    pub remaining_video_seconds: Option<u64>,
    pub remaining_photos: Option<u64>,
    pub sd_free_kb: Option<u64>,
    pub sd_capacity_kb: Option<u64>,
    pub storage: Option<i64>,
    pub wifi_bars: Option<u8>,
    pub video_count: u32,
    pub photo_count: u32,
    pub resolution: Option<i64>,
    pub fps: Option<i64>,
    pub camera_name: Option<String>,
    pub raw_setting_128: Option<i64>,
}

impl CameraState {
    pub fn parse(state: &Value) -> Self {
        let mut out = Self::default();
        out.battery_percent = status_value(state, 70)
            .and_then(|n| u8::try_from(n).ok())
            .filter(|n| *n <= 100);
        out.battery_bars = status_value(state, 2).and_then(|n| u8::try_from(n).ok());
        out.charging = out.battery_bars == Some(4);
        out.encoding = status_value(state, 10).map(|n| n != 0).unwrap_or(false);
        out.busy = status_value(state, 8).map(|n| n != 0).unwrap_or(false);
        out.ready = status_value(state, 82).map(|n| n != 0).unwrap_or(true);
        out.overheating = status_value(state, 6).map(|n| n != 0).unwrap_or(false);
        out.encoding_seconds = status_value(state, 13)
            .and_then(|n| u64::try_from(n).ok())
            .unwrap_or(0);
        out.group = status_value(state, 96).unwrap_or(GROUP_VIDEO);
        out.preset_id = status_value(state, 97)
            .filter(|id| *id > 0)
            .or_else(|| match out.group {
                GROUP_PHOTO => status_value(state, 94),
                GROUP_TIMELAPSE => status_value(state, 95),
                _ => status_value(state, 93),
            });
        out.remaining_video_seconds = status_value(state, 35).and_then(|n| u64::try_from(n).ok());
        out.remaining_photos = status_value(state, 34).and_then(|n| u64::try_from(n).ok());
        out.sd_free_kb = status_value(state, 54).and_then(|n| u64::try_from(n).ok());
        out.sd_capacity_kb = status_value(state, 117).and_then(|n| u64::try_from(n).ok());
        out.storage = status_value(state, 33);
        out.wifi_bars = status_value(state, 56).and_then(|n| u8::try_from(n).ok());
        out.video_count = status_value(state, 39)
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(0);
        out.photo_count = status_value(state, 38)
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(0);
        out.resolution = setting_value(state, 2);
        out.fps = setting_value(state, 3);
        out.raw_setting_128 = setting_value(state, 128);
        out.camera_name = status_text(state, 122).filter(|name| !name.is_empty());
        out
    }

    pub fn is_recording(&self) -> bool {
        // In photo mode the camera may report an encoding/write in progress
        // while saving the photo; that is not a video recording.
        self.encoding && self.group != GROUP_PHOTO
    }

    pub fn battery_percent_or_bars(&self) -> Option<u8> {
        if let Some(percent) = self.battery_percent {
            return Some(percent);
        }
        match self.battery_bars {
            Some(0) => Some(5),
            Some(1) => Some(25),
            Some(2) => Some(50),
            Some(3) => Some(75),
            Some(4) => Some(100),
            _ => None,
        }
    }

    pub fn mode_label(&self) -> &'static str {
        group_name(self.group)
    }

    pub fn storage_label(&self) -> Option<&'static str> {
        match self.storage? {
            -1 => Some("UNKNOWN"),
            0 => None,
            1 => Some("SD CARD FULL"),
            2 => Some("NO SD CARD"),
            3 => Some("SD FORMAT ERROR"),
            4 => Some("SD CARD BUSY"),
            8 => Some("SD CARD SWAPPED"),
            _ => Some("SD CARD ERROR"),
        }
    }

    pub fn resolution_label(&self) -> String {
        let Some(id) = self.resolution else {
            return String::new();
        };
        let name = match id {
            1 => "4K",
            4 => "2.7K",
            6 => "2.7K 4:3",
            7 => "1440p",
            9 => "1080p",
            12 => "720p",
            18 => "4K 4:3",
            21 => "5.6K",
            24 => "5K",
            25 => "5K 4:3",
            26 => "5.3K 8:7",
            27 => "5.3K 4:3",
            28 => "4K 8:7",
            31 => "8K",
            35 => "5.3K 21:9",
            36 => "4K 21:9",
            37 => "4K 1:1",
            38 => "900p",
            39 => "4K SPH",
            100 => "5.3K",
            107 => "5.3K 8:7",
            108 => "4K 8:7",
            109 => "4K 9:16",
            110 => "1080p 9:16",
            111 => "2.7K 4:3",
            112 => "4K 4:3",
            113 => "5.3K 4:3",
            _ => return format!("MODE {id}"),
        };
        match self.fps.and_then(fps_label) {
            Some(fps) => format!("{name} {fps}"),
            None => name.to_string(),
        }
    }

    pub fn card_line(&self) -> String {
        if let Some(error) = self.storage_label() {
            return error.to_string();
        }
        match (self.sd_free_kb, self.remaining_video_seconds) {
            (Some(free), Some(seconds)) => format!(
                "{} free  {} video",
                format_size(free.saturating_mul(1024)),
                format_clock_short(seconds)
            ),
            (Some(free), None) => format!("{} free", format_size(free.saturating_mul(1024))),
            (None, Some(seconds)) => format!("{} video left", format_clock_short(seconds)),
            _ => "SD CARD READY".to_string(),
        }
    }

    pub fn battery_text(&self) -> String {
        match self.battery_percent_or_bars() {
            Some(percent) => format!("{percent}%"),
            None => "--".to_string(),
        }
    }

    /// The action labelled on the primary key. The GoPro shutter endpoint is
    /// start/stop for video and "start" fires one photo in photo mode.
    pub fn primary_action(&self) -> PrimaryAction {
        if self.group == GROUP_PHOTO {
            PrimaryAction::TakePhoto
        } else if self.encoding {
            PrimaryAction::StopRecording
        } else {
            PrimaryAction::StartRecording
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrimaryAction {
    StartRecording,
    StopRecording,
    TakePhoto,
}

impl PrimaryAction {
    pub fn label(self) -> &'static str {
        match self {
            PrimaryAction::StartRecording => "START RECORDING",
            PrimaryAction::StopRecording => "STOP RECORDING",
            PrimaryAction::TakePhoto => "TAKE PHOTO",
        }
    }

    pub fn key_label(self) -> &'static str {
        "SPACE"
    }
}

fn fps_label(id: i64) -> Option<&'static str> {
    Some(match id {
        0 => "240",
        1 => "120",
        2 => "100",
        3 => "90",
        5 => "60",
        6 => "50",
        8 => "30",
        9 => "25",
        10 => "24",
        13 => "200",
        15 => "400",
        16 => "360",
        17 => "300",
        _ => return None,
    })
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CameraInfo {
    pub model: Option<String>,
    pub firmware: Option<String>,
    pub serial: Option<String>,
    pub ssid: Option<String>,
}

impl CameraInfo {
    pub fn parse(value: &Value) -> Self {
        let info = value.get("info").unwrap_or(value);
        let string = |name: &str| {
            info.get(name)
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
                .map(str::to_string)
        };
        Self {
            model: string("model_name").or_else(|| string("modelName")),
            firmware: string("firmware_version").or_else(|| string("firmwareVersion")),
            serial: string("serial_number").or_else(|| string("serialNumber")),
            ssid: string("ssid"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preset {
    pub id: i64,
    pub title_id: i64,
    pub title_number: i64,
    pub custom_name: String,
    pub visible: bool,
    pub icon: i64,
}

impl Preset {
    pub fn display_name(&self) -> String {
        if !self.custom_name.trim().is_empty() {
            return self.custom_name.trim().to_string();
        }
        let title = preset_title(self.title_id).unwrap_or("Preset");
        if matches!(self.title_id, 18 | 43 | 49 | 94) && self.title_number > 0 {
            format!("{title} {}", self.title_number)
        } else {
            title.to_string()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresetGroup {
    pub id: i64,
    pub presets: Vec<Preset>,
}

impl PresetGroup {
    pub fn name(&self) -> &'static str {
        group_name(self.id)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Presets {
    pub groups: Vec<PresetGroup>,
}

impl Presets {
    pub fn parse(value: &Value) -> Self {
        let array = value
            .get("presetGroupArray")
            .or_else(|| value.get("preset_group_array"))
            .or_else(|| value.get("presetGroup"))
            .and_then(Value::as_array);
        let mut groups = Vec::new();
        if let Some(array) = array {
            for group in array {
                let id = group.get("id").and_then(as_i64).unwrap_or_default();
                let mut presets = Vec::new();
                let preset_array = group
                    .get("presetArray")
                    .or_else(|| group.get("preset_array"))
                    .and_then(Value::as_array);
                if let Some(preset_array) = preset_array {
                    for preset in preset_array {
                        let id = preset.get("id").and_then(as_i64);
                        let Some(id) = id else { continue };
                        let title_id = preset
                            .get("titleId")
                            .or_else(|| preset.get("title_id"))
                            .and_then(as_i64)
                            .unwrap_or(-1);
                        let title_number = preset
                            .get("titleNumber")
                            .or_else(|| preset.get("title_number"))
                            .and_then(as_i64)
                            .unwrap_or(0);
                        let custom_name = preset
                            .get("customName")
                            .or_else(|| preset.get("custom_name"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let visible = preset
                            .get("isVisible")
                            .or_else(|| preset.get("is_visible"))
                            .and_then(as_bool)
                            .unwrap_or(true);
                        let icon = preset.get("icon").and_then(as_i64).unwrap_or(-1);
                        presets.push(Preset {
                            id,
                            title_id,
                            title_number,
                            custom_name,
                            visible,
                            icon,
                        });
                    }
                }
                if !presets.is_empty() || id != 0 {
                    groups.push(PresetGroup { id, presets });
                }
            }
        }
        groups.sort_by_key(|group| group.id);
        Self { groups }
    }

    pub fn group(&self, id: i64) -> Option<&PresetGroup> {
        self.groups.iter().find(|group| group.id == id)
    }

    pub fn group_index(&self, id: i64) -> Option<usize> {
        self.groups.iter().position(|group| group.id == id)
    }

    pub fn preset_name(&self, group: i64, preset: Option<i64>) -> Option<String> {
        let preset = preset?;
        self.group(group)?
            .presets
            .iter()
            .find(|candidate| candidate.id == preset)
            .map(Preset::display_name)
    }

    pub fn visible_presets(&self, group: i64) -> Vec<&Preset> {
        self.group(group)
            .map(|item| item.presets.iter().filter(|p| p.visible).collect())
            .unwrap_or_default()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaItem {
    pub dir: String,
    pub name: String,
    pub size: u64,
    pub created: u64,
    pub grouped: bool,
    pub group_count: u32,
}

impl MediaItem {
    pub fn path(&self) -> String {
        format!("/videos/DCIM/{}/{}", self.dir, self.name)
    }

    pub fn is_video(&self) -> bool {
        let upper = self.name.to_ascii_uppercase();
        upper.ends_with(".MP4")
            || upper.ends_with(".LRV")
            || upper.ends_with(".360")
            || upper.ends_with(".MOV")
    }

    pub fn is_photo(&self) -> bool {
        let upper = self.name.to_ascii_uppercase();
        upper.ends_with(".JPG")
            || upper.ends_with(".JPEG")
            || upper.ends_with(".GPR")
            || upper.ends_with(".PNG")
    }

    pub fn kind(&self) -> &'static str {
        if self.grouped {
            "GROUP"
        } else if self.is_video() {
            "VID"
        } else if self.is_photo() {
            "PHOTO"
        } else {
            "FILE"
        }
    }

    pub fn size_label(&self) -> String {
        if self.grouped {
            format!("{} files", self.group_count)
        } else {
            format_size(self.size)
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MediaList {
    pub items: Vec<MediaItem>,
}

impl MediaList {
    pub fn parse(value: &Value) -> Self {
        let mut items = Vec::new();
        if let Some(media) = value.get("media").and_then(Value::as_array) {
            for directory in media {
                let dir = directory
                    .get("d")
                    .and_then(Value::as_str)
                    .unwrap_or("100GOPRO")
                    .to_string();
                let Some(files) = directory.get("fs").and_then(Value::as_array) else {
                    continue;
                };
                for file in files {
                    let Some(name) = file.get("n").and_then(Value::as_str) else {
                        continue;
                    };
                    let size = file.get("s").and_then(as_i64).unwrap_or(0).max(0) as u64;
                    let created = file.get("cre").and_then(as_i64).unwrap_or(0).max(0) as u64;
                    let grouped = file.get("g").is_some();
                    let group_count = file.get("s").and_then(as_i64).unwrap_or(0).max(0) as u32;
                    items.push(MediaItem {
                        dir: dir.clone(),
                        name: name.to_string(),
                        size,
                        created,
                        grouped,
                        group_count,
                    });
                }
            }
        }
        items.sort_by(|a, b| b.created.cmp(&a.created).then_with(|| b.name.cmp(&a.name)));
        Self { items }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WifiAdapter {
    pub device: String,
    pub usb: bool,
    pub supports_2ghz: bool,
    pub supports_5ghz: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WifiNetwork {
    pub ssid: String,
    pub signal: u8,
    pub security: String,
    pub active: bool,
    pub gopro: bool,
}

impl WifiNetwork {
    pub fn is_open(&self) -> bool {
        self.security.trim().is_empty() || self.security == "--"
    }

    pub fn label(&self) -> String {
        let lock = if self.is_open() { "" } else { "*" };
        format!("{}{lock}", self.ssid)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BleDevice {
    pub address: String,
    pub name: String,
    pub paired: bool,
    pub connected: bool,
    pub rssi: Option<i16>,
    pub pairing: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LinkState {
    pub ble: bool,
    pub usb: bool,
    pub wifi: bool,
}

impl LinkState {
    pub fn label(self) -> &'static str {
        // The transport that carries camera HTTP wins the display name; BLE
        // is a control channel, not a reason to hide a working USB link.
        if self.usb {
            if self.wifi {
                "USB+WIFI"
            } else {
                "USB"
            }
        } else if self.wifi {
            if self.ble {
                "BLE+WIFI"
            } else {
                "WIFI"
            }
        } else if self.ble {
            "BLE"
        } else {
            "OFFLINE"
        }
    }

    pub fn short_label(self) -> &'static str {
        match (self.label(), "USB+WIFI") {
            ("USB+WIFI", _) => "U+W",
            ("BLE+WIFI", _) => "B+W",
            ("USB", _) => "USB",
            ("WIFI", _) => "WIFI",
            ("BLE", _) => "BLE",
            _ => "OFF",
        }
    }

    pub fn any(self) -> bool {
        self.ble || self.usb || self.wifi
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WifiStatus {
    pub available: bool,
    pub device: String,
    pub current: Option<String>,
    pub ip: Option<String>,
    pub error: Option<String>,
}

pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut size = bytes as f64;
    let mut unit = 0;
    while size >= 1024.0 && unit < UNITS.len() - 1 {
        size /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else if size >= 100.0 {
        format!("{size:.0} {}", UNITS[unit])
    } else if size >= 10.0 {
        format!("{size:.1} {}", UNITS[unit])
    } else {
        format!("{size:.2} {}", UNITS[unit])
    }
}

pub fn format_clock_short(seconds: u64) -> String {
    let hours = seconds / 3600;
    let minutes = (seconds % 3600) / 60;
    if hours > 0 {
        format!("{hours}h{minutes:02}m")
    } else {
        format!("{minutes}m")
    }
}

pub fn format_duration(seconds: u64) -> String {
    let hours = seconds / 3600;
    let minutes = (seconds % 3600) / 60;
    let secs = seconds % 60;
    format!("{hours:02}:{minutes:02}:{secs:02}")
}

pub fn format_date(epoch: u64) -> String {
    if epoch == 0 {
        return "--".into();
    }
    let days = (epoch / 86_400) as i64;
    let secs = epoch % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}",
        secs / 3600,
        (secs % 3600) / 60
    )
}

/// Howard Hinnant's civil-from-days algorithm (proleptic Gregorian, UTC).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    (y + i64::from(m <= 2), m as u32, d as u32)
}

pub fn parse_status_map(value: &Value) -> Option<&Map<String, Value>> {
    value.get("status")?.as_object()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_camera_state() {
        let value = json!({
            "status": {
                "1": 1, "2": 3, "6": 0, "8": 0, "10": 1, "13": 42,
                "33": 0, "34": 1234, "35": 321, "38": 8, "39": 12,
                "54": 4194304, "56": 3, "70": 87, "82": 1,
                "93": 65536, "96": 1000, "97": 65536, "122": "HERO12 Black"
            },
            "settings": { "2": 9, "3": 5, "128": 0 }
        });
        let state = CameraState::parse(&value);
        assert_eq!(state.battery_percent, Some(87));
        assert!(state.encoding);
        assert_eq!(state.encoding_seconds, 42);
        assert_eq!(state.remaining_photos, Some(1234));
        assert_eq!(state.remaining_video_seconds, Some(321));
        assert_eq!(state.sd_free_kb, Some(4_194_304));
        assert_eq!(state.group, GROUP_VIDEO);
        assert_eq!(state.preset_id, Some(65536));
        assert_eq!(state.video_count, 12);
        assert_eq!(state.camera_name.as_deref(), Some("HERO12 Black"));
        assert_eq!(state.resolution_label(), "1080p 60");
        assert!(state.is_recording());
        assert_eq!(state.primary_action(), PrimaryAction::StopRecording);
    }

    #[test]
    fn photo_group_uses_photo_preset_when_preset_is_missing() {
        let state = CameraState::parse(&json!({
            "status": { "96": 1001, "94": 1234, "97": 0 }
        }));
        assert_eq!(state.preset_id, Some(1234));
        assert_eq!(state.primary_action(), PrimaryAction::TakePhoto);
    }

    #[test]
    fn parses_presets_and_names() {
        let value = json!({
            "presetGroupArray": [
                {"id": 1000, "presetArray": [
                    {"id": 65536, "titleId": 1, "titleNumber": 0, "isVisible": 1, "icon": 0},
                    {"id": 131072, "titleId": 18, "titleNumber": 2, "isVisible": 1,
                     "customName": "My Vlog", "icon": 1}
                ]}
            ]
        });
        let presets = Presets::parse(&value);
        assert_eq!(presets.groups.len(), 1);
        assert_eq!(presets.groups[0].presets.len(), 2);
        assert_eq!(
            presets.preset_name(1000, Some(65536)).as_deref(),
            Some("Standard")
        );
        assert_eq!(
            presets.preset_name(1000, Some(131072)).as_deref(),
            Some("My Vlog")
        );
        assert_eq!(presets.visible_presets(1000).len(), 2);
    }

    #[test]
    fn parses_media_list_and_sorts() {
        let value = json!({
            "id": "1",
            "media": [{"d": "100GOPRO", "fs": [
                {"n": "GOPR0001.JPG", "s": "1234", "cre": "100"},
                {"n": "GOPR0002.MP4", "s": "9999", "cre": "200"},
                {"n": "G0010001.MP4", "g": "1", "s": "5", "cre": "300", "t": "b"}
            ]}]
        });
        let list = MediaList::parse(&value);
        assert_eq!(list.items.len(), 3);
        assert_eq!(list.items[0].name, "G0010001.MP4");
        assert!(list.items[0].grouped);
        assert_eq!(list.items[0].size_label(), "5 files");
        assert_eq!(list.items[1].size, 9999);
        assert_eq!(list.items[1].path(), "/videos/DCIM/100GOPRO/GOPR0002.MP4");
    }

    #[test]
    fn link_labels() {
        assert_eq!(
            LinkState {
                ble: true,
                usb: false,
                wifi: false
            }
            .label(),
            "BLE"
        );
        assert_eq!(
            LinkState {
                ble: true,
                usb: false,
                wifi: true
            }
            .label(),
            "BLE+WIFI"
        );
        assert_eq!(
            LinkState {
                ble: false,
                usb: true,
                wifi: true
            }
            .label(),
            "USB+WIFI"
        );
        assert_eq!(
            LinkState {
                ble: true,
                usb: true,
                wifi: false
            }
            .label(),
            "USB"
        );
        assert_eq!(LinkState::default().label(), "OFFLINE");
        assert_eq!(
            LinkState {
                ble: true,
                usb: false,
                wifi: true
            }
            .short_label(),
            "B+W"
        );
    }

    #[test]
    fn formats_helpers() {
        assert_eq!(format_size(1536), "1.50 KB");
        assert_eq!(format_clock_short(3725), "1h02m");
        assert_eq!(format_duration(3725), "01:02:05");
        assert_eq!(format_date(0), "--");
        assert_eq!(format_date(1_700_000_000), "2023-11-14 22:13");
    }
}
