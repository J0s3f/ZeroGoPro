// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright © 2026 Josef H.B. Schneider <git@netpage.dk>
//! Background camera worker.
//!
//! The UI thread never performs network, BLE, USB or `nmcli` calls. This worker
//! owns the preferred link (BLE by default), HTTP over Wi-Fi/USB for rich
//! features, keep-alives, commands and downloads.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::api::GoProClient;
use crate::ble::{self, BleDevice, BleSession, BleStatus};
use crate::config::{CameraWifiConfig, Config, WifiBand};
use crate::model::{
    CameraInfo, CameraState, LinkState, MediaItem, MediaList, Presets, WifiAdapter, WifiNetwork,
    WifiStatus,
};
use crate::platform::lan;
use crate::platform::usb;
use crate::platform::wifi::{
    change_wifi_permissions, is_gopro_ssid, wifi_permissions_enabled, CameraWifiError,
    SudoPassword, WifiManager, WifiPermissionAction,
};

const DEFAULT_CAMERA_URL: &str = "http://10.5.5.9:8080";

/// Timestamped trace on stderr, enabled with `ZEROGOPRO_TRACE=1`.
pub fn trace(message: impl FnOnce() -> String) {
    use std::sync::OnceLock;
    static START: OnceLock<(bool, std::time::Instant)> = OnceLock::new();
    let (enabled, start) = START.get_or_init(|| {
        (
            std::env::var_os("ZEROGOPRO_TRACE").is_some(),
            std::time::Instant::now(),
        )
    });
    if *enabled {
        eprintln!("[{:7.2}] {}", start.elapsed().as_secs_f32(), message());
    }
}

#[derive(Debug)]
pub enum Cmd {
    Refresh,
    StartRecording,
    StopRecording,
    TakePhoto,
    LoadPreset(i64),
    SetGroup(i64),
    Locate,
    RefreshPresets,
    RefreshMedia,
    Download(MediaItem),
    BleScan,
    BlePair(String),
    BleConnect(String),
    BleForget,
    BleUpgradeWifi,
    UsbRefresh,
    WifiScan,
    WifiConnect {
        ssid: String,
        password: String,
        open: bool,
        remember: bool,
    },
    WifiRestore(String),
    ChangeWifiPermissions {
        action: WifiPermissionAction,
        password: SudoPassword,
    },
    CancelWifiPermissionRequest,
    Shutdown,
}

#[derive(Debug)]
pub enum Event {
    Connected(bool),
    Link(LinkState),
    BleStatus(BleStatus),
    BleScanning(bool),
    BleDevices(Vec<BleDevice>),
    BleConnected {
        address: String,
        name: String,
    },
    BleDisconnected,
    WifiUpgraded {
        ssid: String,
        password: String,
    },
    HttpUrl(String),
    State(Box<CameraState>),
    Info(CameraInfo),
    Presets(Presets),
    Media(MediaList),
    WifiStatus(WifiStatus),
    WifiAdapters(Vec<WifiAdapter>),
    WifiNetworks(Vec<WifiNetwork>),
    WifiPermissionRequired,
    WifiPermissionsChanged {
        action: WifiPermissionAction,
        result: Result<(), String>,
    },
    WifiConnected {
        ssid: String,
        password: Option<String>,
        previous: Option<String>,
    },
    Toast(String),
    Error(String),
    DownloadStarted {
        name: String,
        total: Option<u64>,
    },
    DownloadProgress {
        done: u64,
        total: Option<u64>,
    },
    DownloadDone {
        path: PathBuf,
        bytes: u64,
    },
    DownloadCancelled,
    DownloadFailed(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HttpKind {
    Wifi,
    Usb,
}

struct Worker {
    config: Arc<Mutex<Config>>,
    wifi: WifiManager,
    tx: Sender<Event>,
    cancel: Arc<AtomicBool>,
    stopping: Arc<AtomicBool>,
    camera_wifi_started: Arc<AtomicBool>,
    wifi_permission_retry: Option<Cmd>,
    http: GoProClient,
    configured_url: String,
    camera_wifi_config: CameraWifiConfig,
    last_wifi_probe: Instant,
    http_kind: Option<HttpKind>,
    http_connected: bool,
    usb_url: Option<String>,
    ble: Option<BleSession>,
    ble_devices: Vec<BleDevice>,
    link: LinkState,
    presets_loaded: bool,
    ble_serial: Option<String>,
    serial_usb_tried: bool,
    last_http_poll: Instant,
    last_ble_poll: Instant,
    last_http_keep_alive: Instant,
    last_ble_keep_alive: Instant,
    last_error: Option<String>,
    download: Option<thread::JoinHandle<()>>,
}

pub struct WorkerHandle {
    tx: Sender<Cmd>,
    rx: Receiver<Event>,
    join: Option<thread::JoinHandle<()>>,
    cancel: Arc<AtomicBool>,
    stopping: Arc<AtomicBool>,
    camera_wifi_started: Arc<AtomicBool>,
    pub config: Arc<Mutex<Config>>,
}

impl WorkerHandle {
    pub fn start(config: Config) -> Self {
        let config = Arc::new(Mutex::new(config));
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let stopping = Arc::new(AtomicBool::new(false));
        let camera_wifi_started = Arc::new(AtomicBool::new(false));
        let shared = config.clone();
        let event_tx2 = event_tx.clone();
        let cancel2 = cancel.clone();
        let stopping2 = stopping.clone();
        let camera_wifi_started2 = camera_wifi_started.clone();
        let join = thread::Builder::new()
            .name("zerogopro-camera".into())
            .spawn(move || {
                let initial = shared.lock().map(|cfg| cfg.clone()).unwrap_or_default();
                let mut worker = Worker {
                    config: shared,
                    wifi: WifiManager::detect(),
                    tx: event_tx2,
                    cancel: cancel2,
                    stopping: stopping2,
                    camera_wifi_started: camera_wifi_started2,
                    wifi_permission_retry: None,
                    http: make_client_from(&initial.camera_url),
                    configured_url: initial.camera_url,
                    camera_wifi_config: initial.camera_wifi,
                    last_wifi_probe: Instant::now(),
                    http_kind: None,
                    http_connected: false,
                    usb_url: None,
                    ble: None,
                    ble_devices: Vec::new(),
                    link: LinkState::default(),
                    presets_loaded: false,
                    ble_serial: None,
                    serial_usb_tried: false,
                    last_http_poll: Instant::now() - Duration::from_secs(60),
                    last_ble_poll: Instant::now() - Duration::from_secs(60),
                    last_http_keep_alive: Instant::now() - Duration::from_secs(60),
                    last_ble_keep_alive: Instant::now() - Duration::from_secs(60),
                    last_error: None,
                    download: None,
                };
                worker.initialize();
                worker.run(cmd_rx);
            })
            .ok();
        Self {
            tx: cmd_tx,
            rx: event_rx,
            join,
            cancel,
            stopping,
            camera_wifi_started,
            config,
        }
    }

    pub fn send(&self, cmd: Cmd) {
        trace(|| match &cmd {
            // Never log credentials.
            Cmd::WifiConnect { ssid, .. } => format!("cmd WifiConnect ssid={ssid}"),
            Cmd::ChangeWifiPermissions { action, .. } => {
                format!("cmd ChangeWifiPermissions {action:?}")
            }
            other => format!("cmd {other:?}"),
        });
        let _ = self.tx.send(cmd);
    }

    pub fn try_recv(&self) -> Option<Event> {
        self.rx.try_recv().ok()
    }

    pub fn cancel_download(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    pub fn stop(&mut self) {
        self.stopping.store(true, Ordering::SeqCst);
        self.cancel_download();
        let _ = self.tx.send(Cmd::Shutdown);
        if let Some(join) = self.join.take() {
            if self.camera_wifi_started.load(Ordering::SeqCst) || join.is_finished() {
                let _ = join.join();
            }
        }
    }
}

impl Drop for WorkerHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Worker {
    fn cfg(&self) -> Config {
        self.config.lock().unwrap().clone()
    }

    fn initialize(&mut self) {
        let _ = self.tx.send(Event::BleStatus(ble::ble_status()));
        let _ = self.tx.send(Event::WifiStatus(self.wifi.status()));
        let _ = self
            .tx
            .send(Event::WifiAdapters(self.wifi.adapters().to_vec()));

        if let Some(url) = usb::detect() {
            self.usb_url = Some(url.clone());
            self.http = make_client_from(&url);
            self.http_kind = Some(HttpKind::Usb);
            let _ = self.http.enable_wired_usb();
            self.poll_http();
        } else if self.http.ping().is_ok() {
            // Camera already on the current LAN (COHN or a network camera):
            // keep the main Wi-Fi/Ethernet connected.
            self.http_kind = Some(HttpKind::Wifi);
            self.http_connected = true;
            self.emit_link();
            self.poll_http();
        } else if let Some(url) = lan::discover() {
            self.http = make_client_from(&url);
            self.http_kind = Some(HttpKind::Wifi);
            self.http_connected = true;
            self.emit_link();
            self.poll_http();
        }

        if !ble::ble_status().available {
            return;
        }
        let cfg = self.cfg();
        let mut connected = false;
        if let Some(address) = cfg.ble_address.clone() {
            connected = self.connect_ble(&address);
        }
        if !connected {
            self.scan_and_maybe_connect();
        }
    }

    fn run(&mut self, rx: Receiver<Cmd>) {
        'worker: while !self.stopping.load(Ordering::Relaxed) {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(Cmd::Shutdown) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Ok(command) => self.handle(command),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            while let Ok(command) = rx.try_recv() {
                if matches!(command, Cmd::Shutdown) || self.stopping.load(Ordering::Relaxed) {
                    break 'worker;
                }
                self.handle(command);
            }
            self.tick();
        }
        self.wifi.disconnect_camera_ap();
        if let Some(ble) = self.ble.take() {
            ble.disconnect();
        }
    }

    fn tick(&mut self) {
        let cfg = self.cfg();
        if self.last_wifi_probe.elapsed() >= Duration::from_secs(3) {
            self.refresh_wifi_adapters();
        }
        if self.camera_wifi_config != cfg.camera_wifi {
            self.camera_wifi_config.clone_from(&cfg.camera_wifi);
            if self.wifi.has_camera_ap() {
                self.wifi.disconnect_camera_ap();
                if self.http_kind == Some(HttpKind::Wifi) {
                    self.http_connected = false;
                    self.http_kind = None;
                    self.emit_link();
                }
                let _ = self.tx.send(Event::WifiStatus(self.wifi.status()));
            }
        }
        if self.http_kind != Some(HttpKind::Usb) && self.configured_url != cfg.camera_url {
            self.configured_url.clone_from(&cfg.camera_url);
            if !self.http.same_endpoint(&cfg.camera_url) {
                self.wifi.disconnect_camera_ap();
                self.http = make_client_from(&cfg.camera_url);
                self.http_connected = false;
                self.http_kind = None;
                self.presets_loaded = false;
                if self.http.ping().is_ok() {
                    self.http_kind = Some(HttpKind::Wifi);
                    self.http_connected = true;
                    self.emit_link();
                    self.poll_http();
                } else {
                    self.emit_link();
                }
            }
        }
        let http_active = self.http_kind.is_some();
        if http_active
            && self.last_http_poll.elapsed() >= Duration::from_millis(cfg.poll_ms.max(500))
        {
            self.last_http_poll = Instant::now();
            self.poll_http();
        }
        if self.ble.is_some() {
            let period = if self.http_connected {
                Duration::from_secs(5)
            } else {
                Duration::from_millis(cfg.poll_ms.max(1500))
            };
            if self.last_ble_poll.elapsed() >= period {
                self.last_ble_poll = Instant::now();
                self.poll_ble();
            }
            if cfg.keep_alive && self.last_ble_keep_alive.elapsed() >= Duration::from_secs(3) {
                self.last_ble_keep_alive = Instant::now();
                if let Some(ble) = &self.ble {
                    let _ = ble.keep_alive();
                }
            }
        } else if self.http_connected
            && cfg.keep_alive
            && self.last_http_keep_alive.elapsed() >= Duration::from_secs(3)
        {
            self.last_http_keep_alive = Instant::now();
            let _ = self.http.keep_alive();
        }
    }

    fn handle(&mut self, command: Cmd) {
        match command {
            Cmd::Shutdown => {}
            Cmd::Refresh => {
                if self.http_connected {
                    self.poll_http();
                }
                if self.ble.is_some() {
                    self.poll_ble();
                }
            }
            Cmd::StartRecording => self.shutter(true),
            Cmd::StopRecording => self.shutter(false),
            Cmd::TakePhoto => self.shutter(true),
            Cmd::LoadPreset(id) => {
                if let Some(ble) = &self.ble {
                    match ble.load_preset(id) {
                        Ok(()) => {
                            let _ = self.tx.send(Event::Toast("Preset loaded".into()));
                            self.poll_ble();
                        }
                        Err(error) => {
                            let _ = self.tx.send(Event::Error(error));
                        }
                    }
                } else if self.http_connected {
                    match self.http.load_preset(id) {
                        Ok(()) => {
                            let _ = self.tx.send(Event::Toast("Preset loaded".into()));
                        }
                        Err(error) => {
                            let _ = self.tx.send(Event::Error(error.0));
                        }
                    }
                } else {
                    self.no_link("preset");
                }
            }
            Cmd::SetGroup(id) => {
                if let Some(ble) = &self.ble {
                    match load_group_retry(ble, id) {
                        Ok(()) => {
                            let _ = self.tx.send(Event::Toast("Mode changed".into()));
                            self.poll_ble();
                        }
                        Err(error) => {
                            let _ = self.tx.send(Event::Error(error));
                        }
                    }
                } else if self.http_connected {
                    match self.http.set_group(id) {
                        Ok(()) => {
                            let _ = self.tx.send(Event::Toast("Mode changed".into()));
                        }
                        Err(error) => {
                            let _ = self.tx.send(Event::Error(error.0));
                        }
                    }
                } else {
                    self.no_link("mode");
                }
            }
            Cmd::Locate => {
                if self.http_connected {
                    match self.http.locate() {
                        Ok(()) => {
                            let _ = self.tx.send(Event::Toast("Camera is beeping".into()));
                        }
                        Err(error) => {
                            let _ = self.tx.send(Event::Error(error.0));
                        }
                    }
                } else {
                    let _ = self.tx.send(Event::Error(
                        "Locate needs a Wi-Fi/USB link on this camera".into(),
                    ));
                }
            }
            Cmd::RefreshPresets => {
                if self.http_connected {
                    match self.http.presets() {
                        Ok(presets) => {
                            let _ = self.tx.send(Event::Presets(presets));
                        }
                        Err(error) => {
                            let _ = self.tx.send(Event::Error(format!("Presets: {}", error.0)));
                        }
                    }
                } else {
                    let _ = self.tx.send(Event::Error(
                        "Presets need Wi-Fi/USB; press F to auto-upgrade".into(),
                    ));
                }
            }
            Cmd::RefreshMedia => {
                if self.http_connected {
                    match self.http.media_list() {
                        Ok(media) => {
                            let _ = self.tx.send(Event::Media(media));
                        }
                        Err(error) => {
                            let _ = self.tx.send(Event::Error(format!("Media: {}", error.0)));
                        }
                    }
                } else {
                    let _ = self.tx.send(Event::Error(
                        "Media needs Wi-Fi/USB; press F to auto-upgrade".into(),
                    ));
                }
            }
            Cmd::Download(ref item) => {
                if !self.http_connected {
                    let _ = self.tx.send(Event::Error(
                        "Downloading needs Wi-Fi/USB; press F to auto-upgrade".into(),
                    ));
                    return;
                }
                if self
                    .download
                    .as_ref()
                    .map(|handle| !handle.is_finished())
                    .unwrap_or(false)
                {
                    let _ = self
                        .tx
                        .send(Event::Error("A download is already running".into()));
                    return;
                }
                self.cancel.store(false, Ordering::SeqCst);
                let item = item.clone();
                let client = self.http.clone();
                let tx = self.tx.clone();
                let cancel = self.cancel.clone();
                self.download = thread::Builder::new()
                    .name("zerogopro-download".into())
                    .spawn(move || download_thread(client, item, tx, cancel))
                    .ok();
            }
            Cmd::BleScan => {
                let _ = self.tx.send(Event::BleScanning(true));
                match ble::scan(Duration::from_secs(7)) {
                    Ok(devices) => {
                        self.ble_devices = devices.clone();
                        let _ = self.tx.send(Event::BleDevices(devices));
                    }
                    Err(error) => {
                        let _ = self.tx.send(Event::Error(format!("BLE scan: {error}")));
                    }
                }
                let _ = self.tx.send(Event::BleScanning(false));
            }
            Cmd::BlePair(address) => {
                let _ = self
                    .tx
                    .send(Event::Toast("Pairing. Confirm on the camera.".into()));
                match ble::pair_with_agent(&address) {
                    Ok(()) => {
                        self.connect_ble(&address);
                    }
                    Err(error) => {
                        let _ = self.tx.send(Event::Error(error));
                    }
                }
            }
            Cmd::BleConnect(address) => {
                self.connect_ble(&address);
            }
            Cmd::BleForget => {
                if let Some(ble) = self.ble.take() {
                    ble.disconnect();
                }
                self.emit_link();
                let _ = self.tx.send(Event::BleDisconnected);
            }
            Cmd::BleUpgradeWifi => {
                if self.ble.is_some()
                    && !self.http_connected
                    && self.wifi_permission_retry.is_none()
                {
                    self.upgrade_to_wifi();
                }
            }
            Cmd::UsbRefresh => {
                if let Some(url) = usb::detect() {
                    self.usb_url = Some(url.clone());
                    self.http = make_client_from(&url);
                    self.http_kind = Some(HttpKind::Usb);
                    self.poll_http();
                    let _ = self.tx.send(Event::Toast("USB camera found".into()));
                } else {
                    let _ = self.tx.send(Event::Toast("No USB camera found".into()));
                }
            }
            Cmd::WifiScan => match self.wifi.scan(&self.cfg().camera_wifi) {
                Ok(networks) => {
                    let _ = self.tx.send(Event::WifiNetworks(networks));
                }
                Err(error) => {
                    let _ = self.tx.send(Event::Error(format!("Wi-Fi scan: {error}")));
                }
            },
            Cmd::WifiConnect {
                ref ssid,
                ref password,
                open,
                remember,
            } => {
                let camera = is_gopro_ssid(ssid);
                if !camera {
                    self.wifi.disconnect_camera_ap();
                }
                let previous = (!camera).then(|| self.wifi.status().current).flatten();
                let result = if camera {
                    let config = self.cfg().camera_wifi;
                    self.refresh_wifi_adapters();
                    self.wifi
                        .camera_adapter(&config)
                        .cloned()
                        .map_err(CameraWifiError::from)
                        .and_then(|adapter| {
                            let band = config
                                .common_bands(&adapter, None)
                                .into_iter()
                                .next()
                                .ok_or("Adapter has no usable Wi-Fi band")?;
                            self.connect_camera_ap(
                                &adapter,
                                &config,
                                band,
                                ssid,
                                (!open).then_some(password.as_str()),
                            )
                        })
                } else {
                    self.wifi
                        .connect(ssid, Some(password), open)
                        .map_err(CameraWifiError::from)
                };
                match result {
                    Ok(()) => {
                        let _ = self.tx.send(Event::WifiStatus(self.wifi.status()));
                        let _ = self.tx.send(Event::WifiConnected {
                            ssid: ssid.clone(),
                            password: if remember {
                                Some(password.clone())
                            } else {
                                None
                            },
                            previous,
                        });
                        self.use_wifi_camera(camera);
                    }
                    Err(CameraWifiError::PermissionRequired) => {
                        self.request_wifi_permissions(Cmd::WifiConnect {
                            ssid: ssid.clone(),
                            password: password.clone(),
                            open,
                            remember,
                        });
                    }
                    Err(error) => {
                        let _ = self.tx.send(Event::Error(format!("Wi-Fi: {error}")));
                        let _ = self.tx.send(Event::WifiStatus(self.wifi.status()));
                    }
                }
            }
            Cmd::WifiRestore(ref ssid) => match self.wifi.restore(ssid) {
                Ok(()) => {
                    let _ = self.tx.send(Event::Toast(format!("Restored {ssid}")));
                    let _ = self.tx.send(Event::WifiStatus(self.wifi.status()));
                }
                Err(error) => {
                    let _ = self
                        .tx
                        .send(Event::Error(format!("Wi-Fi restore: {error}")));
                }
            },
            Cmd::ChangeWifiPermissions { action, password } => {
                self.update_wifi_permissions(action, password);
            }
            Cmd::CancelWifiPermissionRequest => self.wifi_permission_retry = None,
        }
    }

    fn shutter(&mut self, start: bool) {
        if let Some(ble) = &self.ble {
            let result = if start {
                ble.shutter_start()
            } else {
                ble.shutter_stop()
            };
            match result {
                Ok(()) => {
                    let _ = self.tx.send(Event::Toast(
                        if start {
                            "Shutter started"
                        } else {
                            "Shutter stopped"
                        }
                        .into(),
                    ));
                    thread::sleep(Duration::from_millis(350));
                    self.poll_ble();
                }
                Err(error) => {
                    let _ = self.tx.send(Event::Error(error));
                }
            }
            return;
        }
        if self.http_connected {
            let result = if start {
                self.http.shutter_start()
            } else {
                self.http.shutter_stop()
            };
            match result {
                Ok(()) => {
                    let _ = self.tx.send(Event::Toast(
                        if start {
                            "Shutter started"
                        } else {
                            "Shutter stopped"
                        }
                        .into(),
                    ));
                }
                Err(error) => {
                    let _ = self.tx.send(Event::Error(error.0));
                }
            }
            return;
        }
        self.no_link("shutter");
    }

    fn no_link(&self, what: &str) {
        let _ = self.tx.send(Event::Error(format!(
            "No camera link for {what}. Pair over BLE or connect Wi-Fi."
        )));
    }

    fn connect_ble(&mut self, address: &str) -> bool {
        let _ = self
            .tx
            .send(Event::Toast(format!("Connecting BLE {address}")));
        let mut result = ble::connect_with_retry(address);
        if result.is_err() {
            let _ = self
                .tx
                .send(Event::Toast("BLE retry after adapter reset".into()));
            let _ = ble::power_cycle_adapter();
            std::thread::sleep(Duration::from_millis(700));
            result = ble::connect(address);
        }
        match result {
            Ok(session) => {
                let name = session.name().to_string();
                self.ble = Some(session);
                let _ = self.tx.send(Event::BleConnected {
                    address: address.to_string(),
                    name,
                });
                self.emit_link();
                self.poll_ble();
                true
            }
            Err(error) => {
                let _ = self.tx.send(Event::Error(format!("BLE: {error}")));
                self.emit_link();
                false
            }
        }
    }

    fn scan_and_maybe_connect(&mut self) {
        let _ = self.tx.send(Event::BleScanning(true));
        match ble::scan(Duration::from_secs(6)) {
            Ok(devices) => {
                self.ble_devices = devices.clone();
                let _ = self.tx.send(Event::BleDevices(devices.clone()));
                let paired = devices
                    .iter()
                    .find(|device| device.paired)
                    .map(|d| d.address.clone());
                if let Some(address) = paired {
                    self.connect_ble(&address);
                }
            }
            Err(error) => {
                let _ = self.tx.send(Event::Error(format!("BLE scan: {error}")));
            }
        }
        let _ = self.tx.send(Event::BleScanning(false));
    }

    fn poll_ble(&mut self) {
        let Some(ble) = &self.ble else { return };
        let status = match ble.status_json() {
            Ok(status) => status,
            Err(error) => {
                let _ = self.tx.send(Event::Error(format!("BLE status: {error}")));
                return;
            }
        };
        let settings = ble.settings_json().ok();
        let mut merged = status;
        if let (Some(merged), Some(settings)) = (merged.as_object_mut(), settings) {
            if let Some(settings) = settings.get("settings") {
                merged.insert("settings".into(), settings.clone());
            }
        }
        let state = CameraState::parse(&merged);
        if let Ok(info) = ble.info() {
            self.ble_serial = info.serial.clone();
            let _ = self.tx.send(Event::Info(CameraInfo {
                model: info.model,
                firmware: info.firmware,
                serial: info.serial,
                ssid: info.ssid,
            }));
            if self.usb_url.is_none() && self.http_kind.is_none() && !self.serial_usb_tried {
                self.serial_usb_tried = true;
                if let Some(url) = self.ble_serial.as_deref().and_then(usb::url_for_serial) {
                    if let Ok(client) = GoProClient::new(&url) {
                        let client = client.with_timeouts(
                            Duration::from_millis(300),
                            Duration::from_millis(700),
                            Duration::from_secs(2),
                        );
                        if client.ping().is_ok() {
                            self.usb_url = Some(url.clone());
                            self.http = client;
                            self.http_kind = Some(HttpKind::Usb);
                            let _ = self.http.enable_wired_usb();
                            self.poll_http();
                        }
                    }
                }
            }
        }
        if !self.http_connected {
            let _ = self.tx.send(Event::State(Box::new(state)));
        }
        self.last_error = None;
    }

    fn poll_http(&mut self) {
        let Some(kind) = self.http_kind else { return };
        match self.http.state() {
            Ok(state) => {
                if !self.http_connected {
                    self.http_connected = true;
                    let _ = self.tx.send(Event::HttpUrl(self.http.base_url()));
                    self.emit_link();
                    if let Ok(info) = self.http.info() {
                        let _ = self.tx.send(Event::Info(info));
                    }
                }
                if !self.presets_loaded {
                    if let Ok(presets) = self.http.presets() {
                        self.presets_loaded = true;
                        let _ = self.tx.send(Event::Presets(presets));
                    }
                }
                let _ = self.tx.send(Event::State(Box::new(state)));
                let _ = kind;
                self.last_error = None;
            }
            Err(error) => {
                if self.http_connected {
                    self.http_connected = false;
                    self.http_kind = None;
                    self.emit_link();
                }
                let message = error.0;
                if self.ble.is_none() && self.last_error.as_deref() != Some(message.as_str()) {
                    self.last_error = Some(message.clone());
                    let _ = self.tx.send(Event::Error(message));
                }
            }
        }
    }

    fn emit_link(&mut self) {
        let link = LinkState {
            ble: self.ble.is_some(),
            usb: self.http_connected && self.http_kind == Some(HttpKind::Usb),
            wifi: self.http_connected && self.http_kind == Some(HttpKind::Wifi),
        };
        if link != self.link {
            self.link = link;
            let _ = self.tx.send(Event::Link(link));
            let _ = self.tx.send(Event::Connected(link.any()));
        }
    }

    fn upgrade_to_wifi(&mut self) {
        if self.http_connected {
            return;
        }
        // Keep the existing network if the camera is reachable on it.
        if self.http.ping().is_ok() {
            self.http_kind = Some(HttpKind::Wifi);
            self.http_connected = true;
            self.emit_link();
            self.poll_http();
            let _ = self
                .tx
                .send(Event::Toast("Camera found on the current network".into()));
            return;
        }
        if self.usb_url.is_some() {
            return;
        }
        if let Some(url) = lan::discover() {
            self.http = make_client_from(&url);
            self.http_kind = Some(HttpKind::Wifi);
            self.http_connected = true;
            let _ = self.tx.send(Event::HttpUrl(url));
            self.emit_link();
            self.poll_http();
            let _ = self
                .tx
                .send(Event::Toast("Camera found on the current network".into()));
            return;
        }
        let config = self.cfg().camera_wifi;
        self.refresh_wifi_adapters();
        let adapter = match self.wifi.camera_adapter(&config) {
            Ok(adapter) => adapter.clone(),
            Err(error) => {
                let _ = self.tx.send(Event::Error(error));
                return;
            }
        };
        let Some(ble) = &self.ble else { return };
        let credentials = match ble.read_wifi() {
            Ok(credentials) if !credentials.ssid.is_empty() => credentials,
            Ok(_) => {
                let _ = self
                    .tx
                    .send(Event::Error("Camera has no Wi-Fi AP credentials".into()));
                return;
            }
            Err(error) => {
                let _ = self.tx.send(Event::Error(format!("BLE Wi-Fi: {error}")));
                return;
            }
        };
        let band = match ble.configure_wireless_band(&config, &adapter) {
            Ok(band) => band,
            Err(warning) => {
                let _ = self.tx.send(Event::Error(warning));
                return;
            }
        };
        if self.stopping.load(Ordering::Relaxed) {
            return;
        }
        let _ = ble.enable_wifi();
        let _ = self.tx.send(Event::Toast(format!(
            "Camera Wi-Fi on {} ({})",
            adapter.device,
            band.label()
        )));
        match self.connect_camera_ap(
            &adapter,
            &config,
            band,
            &credentials.ssid,
            Some(&credentials.password),
        ) {
            Ok(()) => {
                let _ = self.tx.send(Event::WifiStatus(self.wifi.status()));
                let _ = self.tx.send(Event::WifiUpgraded {
                    ssid: credentials.ssid,
                    password: credentials.password,
                });
                self.use_wifi_camera(true);
                if self.http_connected {
                    let _ = self.tx.send(Event::Toast("Wi-Fi camera link ready".into()));
                }
            }
            Err(CameraWifiError::PermissionRequired) => {
                self.request_wifi_permissions(Cmd::BleUpgradeWifi);
            }
            Err(error) => {
                let _ = self
                    .tx
                    .send(Event::Error(format!("Camera Wi-Fi failed: {error}")));
            }
        }
    }

    fn request_wifi_permissions(&mut self, retry: Cmd) {
        if self.cfg().ask_wifi_permissions && !wifi_permissions_enabled() {
            if self.wifi_permission_retry.is_none() {
                self.wifi_permission_retry = Some(retry);
                let _ = self.tx.send(Event::WifiPermissionRequired);
            }
        } else {
            let _ = self
                .tx
                .send(Event::Error("Enable Wi-Fi rights in Setup".into()));
        }
    }

    fn update_wifi_permissions(&mut self, action: WifiPermissionAction, password: SudoPassword) {
        self.camera_wifi_started.store(true, Ordering::SeqCst);
        if self.stopping.load(Ordering::SeqCst) {
            return;
        }
        let result = change_wifi_permissions(action, password, &self.stopping);
        if result.is_ok()
            && action == WifiPermissionAction::Remove
            && self.wifi.has_virtual_camera_ap()
        {
            self.wifi.disconnect_camera_ap();
            if self.http_kind == Some(HttpKind::Wifi) {
                self.http_connected = false;
                self.http_kind = None;
                self.emit_link();
            }
        }
        let resume = result.is_ok() && action == WifiPermissionAction::Enable;
        let _ = self
            .tx
            .send(Event::WifiPermissionsChanged { action, result });
        if resume && !self.stopping.load(Ordering::Relaxed) {
            if let Some(retry) = self.wifi_permission_retry.take() {
                self.handle(retry);
            }
        }
    }

    fn refresh_wifi_adapters(&mut self) {
        self.last_wifi_probe = Instant::now();
        if self.wifi.refresh_adapters() {
            let _ = self
                .tx
                .send(Event::WifiAdapters(self.wifi.adapters().to_vec()));
            let _ = self.tx.send(Event::WifiStatus(self.wifi.status()));
        }
    }

    fn connect_camera_ap(
        &mut self,
        adapter: &WifiAdapter,
        config: &CameraWifiConfig,
        band: WifiBand,
        ssid: &str,
        password: Option<&str>,
    ) -> Result<(), CameraWifiError> {
        // Pair this with stop(): if shutdown does not wait for this worker,
        // this check prevents the worker from creating the interface afterward.
        self.camera_wifi_started.store(true, Ordering::SeqCst);
        if self.stopping.load(Ordering::SeqCst) {
            return Err("Wi-Fi connection cancelled".into());
        }
        self.camera_wifi_config.clone_from(config);
        self.wifi
            .connect_camera_ap(adapter, config, band, ssid, password, &self.stopping)
    }

    fn use_wifi_camera(&mut self, prefer_default: bool) {
        let cfg = self.cfg();
        let url = if prefer_default || cfg.camera_url.trim().is_empty() {
            DEFAULT_CAMERA_URL.to_string()
        } else {
            cfg.camera_url.clone()
        };
        self.http = make_client_from(&url);
        self.http_kind = Some(HttpKind::Wifi);
        self.http_connected = false;
        self.presets_loaded = false;
        self.wait_for_http();
        if !self.http_connected && prefer_default {
            self.wifi.disconnect_camera_ap();
        }
    }

    fn wait_for_http(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline && !self.stopping.load(Ordering::Relaxed) {
            if self.http.ping().is_ok() {
                let _ = self.tx.send(Event::HttpUrl(self.http.base_url()));
                self.http_connected = true;
                self.emit_link();
                self.poll_http();
                return;
            }
            thread::sleep(Duration::from_millis(700));
        }
        self.http_kind = None;
        self.emit_link();
        let _ = self.tx.send(Event::Error(
            "Wi-Fi is joined but the camera API did not answer".into(),
        ));
    }
}

fn load_group_retry(ble: &BleSession, group: i64) -> Result<(), String> {
    let mut last = String::new();
    for attempt in 0..8 {
        match ble.load_group(group) {
            Ok(()) => return Ok(()),
            Err(error) => {
                last = error;
                // Night photos and SD writes can keep the camera busy.
                thread::sleep(Duration::from_millis(700 + attempt * 350));
            }
        }
    }
    Err(format!("load group {group}: {last}"))
}

fn make_client_from(url: &str) -> GoProClient {
    GoProClient::new(url).unwrap_or_else(|_| GoProClient::new(DEFAULT_CAMERA_URL).unwrap())
}

fn download_thread(
    client: GoProClient,
    item: MediaItem,
    tx: Sender<Event>,
    cancel: Arc<AtomicBool>,
) {
    let dir = download_dir();
    if let Err(error) = std::fs::create_dir_all(&dir) {
        let _ = tx.send(Event::DownloadFailed(format!(
            "create {}: {error}",
            dir.display()
        )));
        return;
    }
    let path = unique_path(&dir, &item.name);
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_string();
    let temp = path.with_file_name(format!(
        "{}.part",
        path.file_name().unwrap_or_default().to_string_lossy()
    ));
    let _ = tx.send(Event::DownloadStarted { name, total: None });
    let mut last_update = Instant::now() - Duration::from_secs(1);
    let result = client.download_to_file(&item, &temp, &cancel, |done, total| {
        if done == 0 || last_update.elapsed() >= Duration::from_millis(150) {
            last_update = Instant::now();
            let _ = tx.send(Event::DownloadProgress { done, total });
        }
    });
    if cancel.load(Ordering::SeqCst) {
        let _ = std::fs::remove_file(&temp);
        let _ = tx.send(Event::DownloadCancelled);
        return;
    }
    match result {
        Ok(bytes) => match std::fs::rename(&temp, &path) {
            Ok(()) => {
                let _ = tx.send(Event::DownloadDone { path, bytes });
            }
            Err(error) => {
                let _ = std::fs::remove_file(&temp);
                let _ = tx.send(Event::DownloadFailed(format!(
                    "finish {}: {error}",
                    path.display()
                )));
            }
        },
        Err(error) => {
            let _ = std::fs::remove_file(&temp);
            let _ = tx.send(Event::DownloadFailed(error.0));
        }
    }
}

fn download_dir() -> PathBuf {
    if let Some(home) = std::env::var_os("HOME") {
        PathBuf::from(home).join("Downloads").join("ZeroGoPro")
    } else {
        PathBuf::from("/tmp/ZeroGoPro")
    }
}

fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let safe: String = name
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    let safe = if safe.is_empty() {
        "download".to_string()
    } else {
        safe
    };
    let mut path = dir.join(&safe);
    if !path.exists() {
        return path;
    }
    let stem = Path::new(&safe)
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .to_string();
    let ext = Path::new(&safe)
        .extension()
        .map(|ext| format!(".{}", ext.to_string_lossy()))
        .unwrap_or_default();
    for index in 1..1000 {
        path = dir.join(format!("{stem}-{index}{ext}"));
        if !path.exists() {
            return path;
        }
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unique_names_do_not_collide() {
        let dir = std::env::temp_dir().join(format!("zerogopro-dl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let first = unique_path(&dir, "GOPR0001.JPG");
        assert_eq!(first.file_name().unwrap(), "GOPR0001.JPG");
        std::fs::write(&first, b"x").unwrap();
        let second = unique_path(&dir, "GOPR0001.JPG");
        assert_eq!(second.file_name().unwrap(), "GOPR0001-1.JPG");
        assert_eq!(unique_path(&dir, "../evil").file_name().unwrap(), ".._evil");
        let _ = std::fs::remove_dir_all(dir);
    }
}
