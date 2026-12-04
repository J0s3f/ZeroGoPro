// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright © 2026 Josef H.B. Schneider <git@netpage.dk>
//! Persistent configuration.
//!
//! A deliberately small `key=value` file keeps the binary dependency-free and
//! lets the user edit it over SSH. It contains a Wi-Fi password, so it is
//! written with mode 0600 on Unix.

use std::fs;
#[cfg(unix)]
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::model::WifiAdapter;

pub const DEFAULT_CAMERA_URL: &str = "http://10.5.5.9:8080";
pub const DEFAULT_POLL_MS: u64 = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiMode {
    Basic,
    Advanced,
}

impl UiMode {
    pub fn as_str(self) -> &'static str {
        match self {
            UiMode::Basic => "basic",
            UiMode::Advanced => "advanced",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "basic" | "simple" => Some(UiMode::Basic),
            "advanced" | "full" => Some(UiMode::Advanced),
            _ => None,
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            UiMode::Basic => UiMode::Advanced,
            UiMode::Advanced => UiMode::Basic,
        }
    }
}

/// Which stream the live preview asks the camera for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewSource {
    /// The camera's webcam mode: 720p H.264, decodable by the Pi's hardware
    /// decoder. The default.
    Webcam,
    /// The camera's normal preview stream: 1080p HEVC on a HERO13, which can
    /// only be decoded in software.
    Stream,
}

impl PreviewSource {
    pub fn as_str(self) -> &'static str {
        match self {
            PreviewSource::Webcam => "webcam",
            PreviewSource::Stream => "stream",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "webcam" | "h264" => Some(PreviewSource::Webcam),
            "stream" | "normal" | "preview" => Some(PreviewSource::Stream),
            _ => None,
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            PreviewSource::Webcam => PreviewSource::Stream,
            PreviewSource::Stream => PreviewSource::Webcam,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WifiBand {
    Ghz2,
    Ghz5,
}

impl WifiBand {
    pub fn label(self) -> &'static str {
        match self {
            Self::Ghz2 => "2.4 GHz",
            Self::Ghz5 => "5 GHz",
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            Self::Ghz2 => Self::Ghz5,
            Self::Ghz5 => Self::Ghz2,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CameraWifiConfig {
    /// An unset adapter follows the built-in adapter as devices come and go.
    pub adapter: Option<String>,
    pub exclusive: bool,
    pub band: WifiBand,
}

impl Default for CameraWifiConfig {
    fn default() -> Self {
        Self {
            adapter: None,
            exclusive: false,
            band: WifiBand::Ghz5,
        }
    }
}

impl CameraWifiConfig {
    pub fn adapter_index(&self, adapters: &[WifiAdapter]) -> usize {
        adapters
            .iter()
            .position(|adapter| Some(adapter.device.as_str()) == self.adapter.as_deref())
            .unwrap_or(0)
    }

    pub fn common_bands(
        &self,
        adapter: &WifiAdapter,
        camera_bands: Option<&[WifiBand]>,
    ) -> Vec<WifiBand> {
        [self.band, self.band.toggle()]
            .into_iter()
            .filter(|band| match band {
                WifiBand::Ghz2 => adapter.supports_2ghz,
                WifiBand::Ghz5 => adapter.supports_5ghz,
            })
            .filter(|band| camera_bands.map_or(true, |available| available.contains(band)))
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub camera_url: String,
    pub ui_mode: UiMode,
    pub wifi_ssid: Option<String>,
    pub wifi_password: Option<String>,
    pub previous_ssid: Option<String>,
    pub ble_address: Option<String>,
    pub ble_name: Option<String>,
    pub auto_wifi: bool,
    pub ask_wifi_permissions: bool,
    pub camera_wifi: CameraWifiConfig,
    pub preview_source: PreviewSource,
    pub poll_ms: u64,
    pub keep_alive: bool,
    pub restore_wifi_on_exit: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            camera_url: DEFAULT_CAMERA_URL.to_string(),
            ui_mode: UiMode::Basic,
            wifi_ssid: None,
            wifi_password: None,
            previous_ssid: None,
            ble_address: None,
            ble_name: None,
            auto_wifi: true,
            ask_wifi_permissions: true,
            camera_wifi: CameraWifiConfig::default(),
            preview_source: PreviewSource::Webcam,
            poll_ms: DEFAULT_POLL_MS,
            keep_alive: true,
            restore_wifi_on_exit: true,
        }
    }
}

impl Config {
    pub fn path() -> PathBuf {
        if let Ok(path) = std::env::var("ZEROGOPRO_CONFIG") {
            if !path.trim().is_empty() {
                return PathBuf::from(path);
            }
        }
        let base = std::env::var("XDG_CONFIG_HOME")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .map(PathBuf::from)
            .or_else(|| home_dir().map(|home| home.join(".config")))
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("zerogopro").join("config.ini")
    }

    pub fn load(path: &Path) -> Self {
        match fs::read_to_string(path) {
            Ok(text) => Self::parse(&text),
            Err(_) => Self::default(),
        }
    }

    pub fn parse(text: &str) -> Self {
        let mut config = Self::default();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim().to_ascii_lowercase();
            let value = unquote(value.trim());
            match key.as_str() {
                "camera_url" => {
                    if value.starts_with("http://") {
                        config.camera_url = value.to_string();
                    }
                }
                "ui_mode" => {
                    if let Some(mode) = UiMode::parse(value) {
                        config.ui_mode = mode;
                    }
                }
                "wifi_ssid" => config.wifi_ssid = non_empty(value),
                "wifi_password" => config.wifi_password = non_empty(value),
                "previous_ssid" => config.previous_ssid = non_empty(value),
                "ble_address" => config.ble_address = non_empty(value),
                "ble_name" => config.ble_name = non_empty(value),
                "auto_wifi" => config.auto_wifi = parse_bool(value).unwrap_or(true),
                "ask_wifi_permissions" => {
                    config.ask_wifi_permissions = parse_bool(value).unwrap_or(true)
                }
                "camera_wifi_adapter" => config.camera_wifi.adapter = non_empty(value),
                "camera_wifi_exclusive" => {
                    config.camera_wifi.exclusive = parse_bool(value).unwrap_or(false)
                }
                "camera_wifi_band" => match value {
                    "2.4" => config.camera_wifi.band = WifiBand::Ghz2,
                    "5" => config.camera_wifi.band = WifiBand::Ghz5,
                    _ => {}
                },
                "preview_source" => {
                    if let Some(source) = PreviewSource::parse(value) {
                        config.preview_source = source;
                    }
                }
                "poll_ms" => {
                    if let Ok(ms) = value.parse::<u64>() {
                        config.poll_ms = ms.clamp(250, 10_000);
                    }
                }
                "keep_alive" => config.keep_alive = parse_bool(value).unwrap_or(true),
                "restore_wifi_on_exit" => {
                    config.restore_wifi_on_exit = parse_bool(value).unwrap_or(false)
                }
                _ => {}
            }
        }
        config
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("create config directory {}: {e}", parent.display()))?;
        }
        let text = self.to_ini();
        let temp = path.with_extension("tmp");
        write_private(&temp, text.as_bytes())
            .map_err(|e| format!("write {}: {e}", temp.display()))?;
        fs::rename(&temp, path).map_err(|e| format!("replace {}: {e}", path.display()))?;
        Ok(())
    }

    pub fn to_ini(&self) -> String {
        let mut out = String::new();
        out.push_str("# ZeroGoPro configuration\n");
        out.push_str(
            "# Kept on the device. Mode 0600 because it can contain a Wi-Fi password.\n\n",
        );
        out.push_str(&format!("camera_url={}\n", self.camera_url));
        out.push_str(&format!("ui_mode={}\n", self.ui_mode.as_str()));
        out.push_str(&format!("poll_ms={}\n", self.poll_ms));
        out.push_str(&format!("keep_alive={}\n", self.keep_alive));
        out.push_str(&format!(
            "restore_wifi_on_exit={}\n",
            self.restore_wifi_on_exit
        ));
        if let Some(ssid) = &self.wifi_ssid {
            out.push_str(&format!("wifi_ssid={}\n", quote_if_needed(ssid)));
        }
        if let Some(password) = &self.wifi_password {
            out.push_str(&format!("wifi_password={}\n", quote_if_needed(password)));
        }
        if let Some(ssid) = &self.previous_ssid {
            out.push_str(&format!("previous_ssid={}\n", quote_if_needed(ssid)));
        }
        if let Some(address) = &self.ble_address {
            out.push_str(&format!("ble_address={address}\n"));
        }
        if let Some(name) = &self.ble_name {
            out.push_str(&format!("ble_name={}\n", quote_if_needed(name)));
        }
        out.push_str(&format!("auto_wifi={}\n", self.auto_wifi));
        out.push_str(&format!(
            "ask_wifi_permissions={}\n",
            self.ask_wifi_permissions
        ));
        if let Some(adapter) = &self.camera_wifi.adapter {
            out.push_str(&format!(
                "camera_wifi_adapter={}\n",
                quote_if_needed(adapter)
            ));
        }
        out.push_str(&format!(
            "camera_wifi_exclusive={}\n",
            self.camera_wifi.exclusive
        ));
        let band = match self.camera_wifi.band {
            WifiBand::Ghz2 => "2.4",
            WifiBand::Ghz5 => "5",
        };
        out.push_str(&format!("camera_wifi_band={band}\n"));
        out.push_str(&format!(
            "preview_source={}\n",
            self.preview_source.as_str()
        ));
        out
    }

    pub fn remember_ble(&mut self, address: &str, name: &str) {
        self.ble_address = non_empty(address);
        self.ble_name = non_empty(name);
    }

    pub fn remember_wifi(&mut self, ssid: &str, password: Option<&str>) {
        self.wifi_ssid = non_empty(ssid);
        if let Some(password) = password {
            self.wifi_password = non_empty(password);
        }
    }

    pub fn forget_wifi_password(&mut self) {
        self.wifi_password = None;
    }
}

fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?;
        file.write_all(bytes)?;
        file.flush()?;
        // Existing files keep their old mode; force the private mode too.
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        fs::write(path, bytes)
    }
}

fn non_empty(value: &str) -> Option<String> {
    let value = value.trim().to_string();
    if value.is_empty() {
        None
    } else {
        Some(value)
    }
}

fn parse_bool(value: &str) -> Option<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

fn unquote(value: &str) -> &str {
    let value = value.trim();
    if value.len() >= 2 {
        let first = value.as_bytes()[0] as char;
        let last = value.as_bytes()[value.len() - 1] as char;
        if (first == '"' && last == '"') || (first == '\'' && last == '\'') {
            return &value[1..value.len() - 1];
        }
    }
    value
}

fn quote_if_needed(value: &str) -> String {
    if value.contains('#')
        || value.contains(';')
        || value.trim() != value
        || value.starts_with('"')
        || value.starts_with('\'')
    {
        format!("\"{}\"", value.replace('"', ""))
    } else {
        value.to_string()
    }
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("USERPROFILE").map(PathBuf::from))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declined_wifi_permission_request_stays_disabled_after_reload() {
        assert!(Config::parse("auto_wifi=true\n").ask_wifi_permissions);
        let config = Config::parse("ask_wifi_permissions=false\n");
        assert!(!Config::parse(&config.to_ini()).ask_wifi_permissions);
    }

    #[test]
    fn camera_wifi_bands_fall_back_only_to_a_shared_band() {
        let mut adapter = WifiAdapter {
            device: "wlan1".into(),
            usb: true,
            supports_2ghz: true,
            supports_5ghz: true,
        };
        let mut config = CameraWifiConfig::default();
        assert_eq!(
            config.common_bands(&adapter, Some(&[WifiBand::Ghz2, WifiBand::Ghz5])),
            [WifiBand::Ghz5, WifiBand::Ghz2]
        );
        assert_eq!(
            config.common_bands(&adapter, Some(&[WifiBand::Ghz2])),
            [WifiBand::Ghz2]
        );
        config.band = WifiBand::Ghz2;
        assert_eq!(
            config.common_bands(&adapter, Some(&[WifiBand::Ghz5])),
            [WifiBand::Ghz5]
        );
        adapter.supports_5ghz = false;
        assert!(config
            .common_bands(&adapter, Some(&[WifiBand::Ghz5]))
            .is_empty());
        adapter.supports_2ghz = false;
        adapter.supports_5ghz = true;
        assert!(config
            .common_bands(&adapter, Some(&[WifiBand::Ghz2]))
            .is_empty());
        assert_eq!(config.common_bands(&adapter, None), [WifiBand::Ghz5]);
    }

    #[test]
    fn parses_comments_and_values() {
        let config = Config::parse(
            "# comment\n\
             camera_url=http://192.168.1.50:8080\n\
             ui_mode=advanced\n\
             poll_ms=120\n\
             keep_alive=no\n\
             wifi_ssid=\"GoPro 1234\"\n\
             wifi_password='secret #1'\n\
             previous_ssid=HomeNet\n",
        );
        assert_eq!(config.camera_url, "http://192.168.1.50:8080");
        assert_eq!(config.ui_mode, UiMode::Advanced);
        assert_eq!(config.poll_ms, 250);
        assert!(!config.keep_alive);
        assert_eq!(config.wifi_ssid.as_deref(), Some("GoPro 1234"));
        assert_eq!(config.wifi_password.as_deref(), Some("secret #1"));
        assert_eq!(config.previous_ssid.as_deref(), Some("HomeNet"));
    }

    #[test]
    fn round_trips() {
        let mut config = Config {
            ui_mode: UiMode::Advanced,
            ..Config::default()
        };
        config.remember_wifi("GoPro 1234", Some("hunter2"));
        config.previous_ssid = Some("HomeNet".into());
        config.remember_ble("AA:BB:CC:DD:EE:FF", "GoPro 1234");
        config.auto_wifi = false;
        config.preview_source = PreviewSource::Stream;
        let parsed = Config::parse(&config.to_ini());
        assert_eq!(parsed, config);
    }

    #[test]
    fn preview_source_defaults_to_webcam_and_ignores_junk() {
        assert_eq!(Config::default().preview_source, PreviewSource::Webcam);
        assert_eq!(
            Config::parse("preview_source=normal").preview_source,
            PreviewSource::Stream
        );
        assert_eq!(
            Config::parse("preview_source=banana").preview_source,
            PreviewSource::Webcam
        );
    }

    #[test]
    fn rejects_bad_urls() {
        let config = Config::parse("camera_url=ftp://x");
        assert_eq!(config.camera_url, DEFAULT_CAMERA_URL);
    }

    #[test]
    fn saves_private_file() {
        let dir = std::env::temp_dir().join(format!(
            "zerogopro-config-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = dir.join("config.ini");
        let mut config = Config::default();
        config.remember_wifi("GoPro 1234", Some("pw"));
        config.save(&path).unwrap();
        assert_eq!(Config::load(&path), config);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        let _ = fs::remove_dir_all(dir);
    }
}
