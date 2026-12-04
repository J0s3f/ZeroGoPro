// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright © 2026 Josef H.B. Schneider <git@netpage.dk>
//! CLI, options and the offscreen renderer.
//!
//! The Linux runtime lives in `runtime.rs`; keeping argument parsing and the
//! demo renderer here lets `--render` work on a development laptop without a
//! framebuffer or camera.

use std::fmt;
use std::path::{Path, PathBuf};

use serde_json::json;

use crate::config::{Config, PreviewSource, UiMode};
use crate::http::HttpClient;
use crate::model::{
    CameraState, MediaItem, MediaList, Preset, PresetGroup, Presets, WifiAdapter, WifiNetwork,
    WifiStatus, GROUP_PHOTO, GROUP_TIMELAPSE, GROUP_VIDEO,
};
use crate::ui::{demo_view, render, Page, SetupRow};

#[derive(Debug)]
pub struct AppError(pub String);

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for AppError {}

impl From<String> for AppError {
    fn from(value: String) -> Self {
        AppError(value)
    }
}

#[derive(Debug, Clone)]
pub struct Options {
    pub camera: Option<String>,
    pub config: Option<PathBuf>,
    pub framebuffer: Option<PathBuf>,
    pub keyboard: Option<PathBuf>,
    pub ui_mode: Option<UiMode>,
    pub page: Option<Page>,
    pub demo: bool,
    pub demo_state: DemoState,
    pub render: Option<PathBuf>,
    pub screenshot: Option<PathBuf>,
    pub no_input: bool,
    pub exit_after_ms: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DemoState {
    Connected,
    Recording,
    Photo,
    Offline,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            camera: None,
            config: None,
            framebuffer: None,
            keyboard: None,
            ui_mode: None,
            page: None,
            demo: false,
            demo_state: DemoState::Connected,
            render: None,
            screenshot: None,
            no_input: false,
            exit_after_ms: None,
        }
    }
}

pub fn parse_args(args: &[String]) -> Result<Option<Options>, AppError> {
    let mut options = Options::default();
    let mut index = 1;
    while index < args.len() {
        let arg = args[index].as_str();
        let mut value = |name: &str| -> Result<String, AppError> {
            index += 1;
            args.get(index)
                .cloned()
                .ok_or_else(|| AppError(format!("{name} needs a value")))
        };
        match arg {
            "-h" | "--help" => {
                print!("{HELP}");
                return Ok(None);
            }
            "-V" | "--version" => {
                println!("ZeroGoPro {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            "--camera" => options.camera = Some(value("--camera")?),
            "--config" => options.config = Some(PathBuf::from(value("--config")?)),
            "--fb" => options.framebuffer = Some(PathBuf::from(value("--fb")?)),
            "--kbd" | "--keyboard" => options.keyboard = Some(PathBuf::from(value("--kbd")?)),
            "--ui" => {
                let mode = value("--ui")?;
                options.ui_mode = Some(
                    UiMode::parse(&mode)
                        .ok_or_else(|| AppError("--ui must be basic or advanced".into()))?,
                );
            }
            "--page" => {
                let page = value("--page")?;
                options.page = Some(parse_page(&page)?);
            }
            "--demo-state" => {
                let state = value("--demo-state")?;
                options.demo_state = match state.as_str() {
                    "connected" | "idle" => DemoState::Connected,
                    "recording" | "rec" => DemoState::Recording,
                    "photo" => DemoState::Photo,
                    "offline" => DemoState::Offline,
                    _ => {
                        return Err(AppError(
                            "--demo-state must be connected, recording, photo or offline".into(),
                        ))
                    }
                };
            }
            "--render" => options.render = Some(PathBuf::from(value("--render")?)),
            "--screenshot" => options.screenshot = Some(PathBuf::from(value("--screenshot")?)),
            "--demo" => options.demo = true,
            "--no-input" => options.no_input = true,
            "--exit-after-ms" => {
                let ms = value("--exit-after-ms")?;
                options.exit_after_ms = Some(
                    ms.parse()
                        .map_err(|_| AppError("--exit-after-ms needs a number".into()))?,
                );
            }
            other => return Err(AppError(format!("unknown option: {other} (try --help)"))),
        }
        index += 1;
    }
    Ok(Some(options))
}

fn parse_page(value: &str) -> Result<Page, AppError> {
    match value.to_ascii_lowercase().as_str() {
        "live" | "1" => Ok(Page::Live),
        "presets" | "preset" | "2" => Ok(Page::Presets),
        "media" | "3" => Ok(Page::Media),
        "wifi" | "wi-fi" | "4" => Ok(Page::Wifi),
        "setup" | "settings" | "5" => Ok(Page::Setup),
        _ => Err(AppError(
            "--page must be live, presets, media, wifi or setup".into(),
        )),
    }
}

pub fn run(args: Vec<String>) -> Result<(), AppError> {
    let Some(options) = parse_args(&args)? else {
        return Ok(());
    };
    if let Some(camera) = &options.camera {
        HttpClient::new(camera).map_err(|error| AppError(format!("--camera: {error}")))?;
    }
    if let Some(path) = &options.render {
        return render_demo(&options, path);
    }
    #[cfg(target_os = "linux")]
    {
        return crate::runtime::run(options);
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = options;
        Err(AppError(
            "the framebuffer/keyboard runtime is Linux-only; use --render PATH on this host".into(),
        ))
    }
}

pub fn load_config(options: &Options) -> Config {
    let path = options.config.clone().unwrap_or_else(Config::path);
    let mut config = Config::load(&path);
    if let Some(camera) = &options.camera {
        config.camera_url = camera.clone();
    }
    if let Some(ui) = options.ui_mode {
        config.ui_mode = ui;
    }
    config
}

pub fn config_path(options: &Options) -> PathBuf {
    options.config.clone().unwrap_or_else(Config::path)
}

pub fn demo_material(state: DemoState) -> (CameraState, Presets, MediaList, Vec<WifiNetwork>) {
    let mut status = json!({
        "1": 1, "2": 3, "6": 0, "8": 0, "10": 0, "13": 0,
        "17": 1, "31": 0, "33": 0, "34": 1420, "35": 6120,
        "38": 412, "39": 87, "54": 26_214_400, "56": 3,
        "70": 86, "82": 1, "93": 65536, "94": 131072, "95": 196608,
        "96": 1000, "97": 65536, "117": 62_914_560, "122": "HERO12 Black"
    });
    if state == DemoState::Recording {
        status["10"] = json!(1);
        status["13"] = json!(3725);
    }
    if state == DemoState::Photo {
        status["96"] = json!(GROUP_PHOTO);
        status["97"] = json!(131072);
    }
    let camera = CameraState::parse(&json!({
        "status": status,
        "settings": {"2": 9, "3": 5, "128": 0}
    }));
    let presets = Presets {
        groups: vec![
            PresetGroup {
                id: GROUP_VIDEO,
                presets: vec![
                    Preset {
                        id: 65536,
                        title_id: 1,
                        title_number: 0,
                        custom_name: String::new(),
                        visible: true,
                        icon: 0,
                    },
                    Preset {
                        id: 65537,
                        title_id: 2,
                        title_number: 0,
                        custom_name: String::new(),
                        visible: true,
                        icon: 2,
                    },
                    Preset {
                        id: 131072,
                        title_id: 18,
                        title_number: 1,
                        custom_name: "Vlog Setup".into(),
                        visible: true,
                        icon: 1,
                    },
                ],
            },
            PresetGroup {
                id: GROUP_PHOTO,
                presets: vec![
                    Preset {
                        id: 131072,
                        title_id: 3,
                        title_number: 0,
                        custom_name: String::new(),
                        visible: true,
                        icon: 3,
                    },
                    Preset {
                        id: 131073,
                        title_id: 14,
                        title_number: 0,
                        custom_name: String::new(),
                        visible: true,
                        icon: 14,
                    },
                ],
            },
            PresetGroup {
                id: GROUP_TIMELAPSE,
                presets: vec![Preset {
                    id: 196608,
                    title_id: 8,
                    title_number: 0,
                    custom_name: String::new(),
                    visible: true,
                    icon: 8,
                }],
            },
        ],
    };
    let media = MediaList {
        items: (0..12)
            .map(|index| MediaItem {
                dir: "100GOPRO".into(),
                name: if index % 3 == 0 {
                    format!("GOPR{:04}.JPG", 40 - index)
                } else {
                    format!("GOPR{:04}.MP4", 40 - index)
                },
                size: 4_200_000 + index as u64 * 1_700_000,
                created: 1_700_000_000 - index as u64 * 3600,
                grouped: false,
                group_count: 0,
            })
            .collect(),
    };
    let networks = vec![
        WifiNetwork {
            ssid: "GoPro 1234".into(),
            signal: 91,
            security: "WPA2".into(),
            active: true,
            gopro: true,
        },
        WifiNetwork {
            ssid: "HERO12 Black".into(),
            signal: 72,
            security: "WPA2".into(),
            active: false,
            gopro: true,
        },
        WifiNetwork {
            ssid: "HomeNet".into(),
            signal: 64,
            security: "WPA2".into(),
            active: false,
            gopro: false,
        },
        WifiNetwork {
            ssid: "Studio-5G".into(),
            signal: 41,
            security: "WPA2".into(),
            active: false,
            gopro: false,
        },
        WifiNetwork {
            ssid: "Guest".into(),
            signal: 28,
            security: String::new(),
            active: false,
            gopro: false,
        },
    ];
    (camera, presets, media, networks)
}

fn render_demo(options: &Options, path: &Path) -> Result<(), AppError> {
    let config = load_config(options);
    let (camera, presets, media, networks) = demo_material(options.demo_state);
    let wifi_status = WifiStatus {
        available: true,
        device: "wlan0".into(),
        current: Some("GoPro 1234".into()),
        ip: Some("10.5.5.2".into()),
        error: None,
    };
    let rows = setup_rows(&config, &[], false);
    let mut view = demo_view(
        options.ui_mode.unwrap_or(config.ui_mode),
        options.page.unwrap_or(Page::Live),
        &camera,
        &presets.groups,
        &media.items,
        &networks,
        &wifi_status,
        &rows,
    );
    view.status_line = config.camera_url.clone();
    view.camera_name = "HERO12 Black".into();
    view.firmware = "v2.30".into();
    view.preset_label = presets
        .preset_name(camera.group, camera.preset_id)
        .unwrap_or_else(|| "NO PRESET".into());
    if let Some(index) = presets.group_index(camera.group) {
        view.group_index = index;
        if let Some(preset_id) = camera.preset_id {
            if let Some(index) = presets
                .visible_presets(camera.group)
                .iter()
                .position(|preset| preset.id == preset_id)
            {
                view.preset_index = index;
            }
        }
    }
    if options.demo_state == DemoState::Offline {
        view.connected = false;
        view.connecting = false;
        view.battery = None;
        view.wifi_bars = None;
        view.card_line = "NO CAMERA".into();
        view.detail_line.clear();
        view.preset_label = "NO CAMERA".into();
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| AppError(format!("create {}: {e}", parent.display())))?;
    }
    let canvas = render(&view);
    canvas
        .save_png(path)
        .map_err(|e| AppError(format!("write {}: {e}", path.display())))?;
    println!("rendered {}", path.display());
    Ok(())
}

pub const BASE_SETUP_ROWS: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CameraWifiOption {
    Mode,
    Adapter,
    Band,
    Permissions,
}

pub fn camera_wifi_options(
    config: &Config,
    adapters: &[WifiAdapter],
) -> impl Iterator<Item = CameraWifiOption> {
    let adapter = adapters.get(config.camera_wifi.adapter_index(adapters));
    [
        Some(CameraWifiOption::Mode),
        (adapters.len() > 1).then_some(CameraWifiOption::Adapter),
        adapter
            .is_some_and(|adapter| adapter.supports_2ghz && adapter.supports_5ghz)
            .then_some(CameraWifiOption::Band),
        Some(CameraWifiOption::Permissions),
    ]
    .into_iter()
    .flatten()
}

pub fn setup_rows(
    config: &Config,
    adapters: &[WifiAdapter],
    permissions_enabled: bool,
) -> Vec<SetupRow> {
    let mode = match config.ui_mode {
        UiMode::Basic => "BASIC",
        UiMode::Advanced => "ADVANCED",
    };
    let mut rows = vec![
        SetupRow {
            label: "CAMERA URL",
            value: config.camera_url.clone(),
        },
        SetupRow {
            label: "INTERFACE",
            value: mode.into(),
        },
        SetupRow {
            label: "BLE CAMERA",
            value: match (&config.ble_name, &config.ble_address) {
                (Some(name), _) => name.clone(),
                (_, Some(address)) => address.clone(),
                _ => "NOT PAIRED".into(),
            },
        },
        SetupRow {
            label: "AUTO WI-FI",
            value: if config.auto_wifi { "ON" } else { "OFF" }.into(),
        },
        SetupRow {
            label: "PREVIEW",
            value: match config.preview_source {
                PreviewSource::Webcam => "WEBCAM H.264",
                PreviewSource::Stream => "NORMAL STREAM",
            }
            .into(),
        },
        SetupRow {
            label: "POLL",
            value: format!("{} ms", config.poll_ms),
        },
        SetupRow {
            label: "KEEP ALIVE",
            value: if config.keep_alive { "ON" } else { "OFF" }.into(),
        },
        SetupRow {
            label: "RESTORE WI-FI",
            value: if config.restore_wifi_on_exit {
                "ON EXIT"
            } else {
                "OFF"
            }
            .into(),
        },
        SetupRow {
            label: "CAMERA WI-FI",
            value: config.wifi_ssid.clone().unwrap_or_else(|| "NOT SET".into()),
        },
        SetupRow {
            label: "SAVED PASSWORD",
            value: if config.wifi_password.is_some() {
                "SET  ENTER TO CLEAR"
            } else {
                "NONE"
            }
            .into(),
        },
    ];
    let adapter = adapters.get(config.camera_wifi.adapter_index(adapters));
    rows.extend(camera_wifi_options(config, adapters).map(|option| {
        match option {
            CameraWifiOption::Mode => SetupRow {
                label: "WI-FI MODE",
                value: if config.camera_wifi.exclusive {
                    "EXCLUSIVE"
                } else {
                    "ADDITIONAL"
                }
                .into(),
            },
            CameraWifiOption::Adapter => {
                let adapter = adapter.expect("an adapter is needed for this option");
                let kind = if adapter.usb { "USB" } else { "BUILT-IN" };
                SetupRow {
                    label: "WI-FI ADAPTER",
                    value: format!("{kind} ({})", adapter.device),
                }
            }
            CameraWifiOption::Band => SetupRow {
                label: "WI-FI BAND",
                value: config.camera_wifi.band.label().into(),
            },
            CameraWifiOption::Permissions => SetupRow {
                label: "WI-FI RIGHTS",
                value: if permissions_enabled { "ON" } else { "OFF" }.into(),
            },
        }
    }));
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::WifiBand;

    #[test]
    fn setup_shows_only_supported_wifi_choices() {
        let mut config = Config::default();
        let adapters = [
            WifiAdapter {
                device: "wlan0".into(),
                usb: false,
                supports_2ghz: true,
                supports_5ghz: false,
            },
            WifiAdapter {
                device: "wlan1".into(),
                usb: true,
                supports_2ghz: true,
                supports_5ghz: true,
            },
        ];
        let choices = |config: &Config, adapters: &[WifiAdapter]| {
            setup_rows(config, adapters, false)
                .into_iter()
                .skip(BASE_SETUP_ROWS)
                .map(|row| (row.label, row.value))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            choices(&config, &adapters[..1]),
            vec![
                ("WI-FI MODE", "ADDITIONAL".into()),
                ("WI-FI RIGHTS", "OFF".into())
            ]
        );
        assert_eq!(
            choices(&config, &adapters),
            vec![
                ("WI-FI MODE", "ADDITIONAL".into()),
                ("WI-FI ADAPTER", "BUILT-IN (wlan0)".into()),
                ("WI-FI RIGHTS", "OFF".into()),
            ]
        );
        assert_eq!(
            config.camera_wifi.common_bands(&adapters[0], None),
            vec![WifiBand::Ghz2]
        );
        config.camera_wifi.adapter = Some(adapters[1].device.clone());
        assert_eq!(
            choices(&config, &adapters)[2],
            ("WI-FI BAND", "5 GHz".into())
        );
        config.camera_wifi.band = WifiBand::Ghz2;
        config.camera_wifi.exclusive = true;
        let loaded = Config::parse(&config.to_ini());
        assert_eq!(loaded.camera_wifi, config.camera_wifi);
        assert_eq!(
            choices(&loaded, &adapters)[2],
            ("WI-FI BAND", "2.4 GHz".into())
        );
        assert_eq!(
            choices(&loaded, &adapters[..1]),
            vec![
                ("WI-FI MODE", "EXCLUSIVE".into()),
                ("WI-FI RIGHTS", "OFF".into())
            ]
        );
    }
}

pub const HELP: &str = "\
ZeroGoPro — keyboard-driven GoPro remote for the Cardputer Zero

Usage: zerogopro [options]

  --camera URL          GoPro base URL (default http://10.5.5.9:8080)
  --config PATH         configuration file (default ~/.config/zerogopro/config.ini)
  --fb PATH             framebuffer (default /dev/fb_lcd, then /dev/fb0)
  --kbd PATH            evdev keyboard (default auto-detect TCA8418)
  --ui basic|advanced   start in the requested interface
  --page PAGE           live | presets | media | wifi | setup
  --demo                use a canned camera for UI work
  --demo-state STATE    connected | recording | photo | offline
  --render PATH         render a demo frame to PNG and exit
  --screenshot PATH     save a screenshot of the first frame
  --no-input            do not open the keyboard (headless testing)
  --exit-after-ms N     quit automatically after N milliseconds
  -h, --help            show this help
  -V, --version         print the version

Keys: Space shutter, 1-5 pages, Tab next page, V interface, W Wi-Fi,
      L locate, R refresh, G preset group, H help, hold Esc to exit.
";
