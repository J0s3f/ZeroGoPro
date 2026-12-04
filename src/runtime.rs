// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright © 2026 Josef H.B. Schneider <git@netpage.dk>
//! Linux UI runtime: framebuffer, evdev, worker events and all key handling.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::app::{
    camera_wifi_options, config_path, demo_material, load_config, setup_rows, AppError,
    CameraWifiOption, DemoState, Options, BASE_SETUP_ROWS,
};
use crate::ble::BleStatus;
use crate::config::{Config, PreviewSource, UiMode};
use crate::http::HttpClient;
use crate::model::{
    BleDevice, CameraInfo, CameraState, LinkState, MediaItem, Presets, PrimaryAction, WifiAdapter,
    WifiNetwork, WifiStatus, GROUP_PHOTO, GROUP_TIMELAPSE, GROUP_VIDEO,
};
use crate::platform::battery;
use crate::platform::fb::Framebuffer;
use crate::platform::input::Keyboard;
use crate::platform::wifi::{
    restore_detached, wifi_permissions_enabled, SudoPassword, WifiPermissionAction,
};
use crate::preview::PreviewSession;
use crate::ui::{render, Canvas, DialogView, DownloadView, Page, SetupRow, View, HEIGHT, WIDTH};
use crate::worker::{Cmd, Event, WorkerHandle};

static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_: libc::c_int) {
    STOP.store(true, Ordering::SeqCst);
}

pub fn run(options: Options) -> Result<(), AppError> {
    STOP.store(false, Ordering::SeqCst);
    unsafe {
        libc::signal(libc::SIGINT, on_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGTERM, on_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGHUP, on_signal as *const () as libc::sighandler_t);
    }
    let mut app = App::new(options)?;
    app.run()
}

struct App {
    options: Options,
    config: Config,
    config_file: PathBuf,
    framebuffer: Framebuffer,
    keyboard: Option<Keyboard>,
    worker: Option<WorkerHandle>,
    demo: bool,

    ui_mode: UiMode,
    page: Page,
    connected: bool,
    connecting: bool,
    link: LinkState,
    ble_status: BleStatus,
    ble_devices: Vec<BleDevice>,
    ble_index: usize,
    ble_scanning: bool,
    show_ble: bool,
    ble_dismissed: bool,
    http_url: Option<String>,
    preview: Option<PreviewSession>,
    preview_rx: Option<mpsc::Receiver<Result<PreviewSession, String>>>,
    preview_frame: Option<Vec<u8>>,
    preview_status: String,
    pending_preview: bool,
    device_battery: Option<u8>,
    device_charging: bool,
    last_battery_poll: Instant,
    camera: Option<CameraState>,
    /// Mode change sent to the camera and not yet confirmed by its status.
    pending_group: Option<(i64, Instant)>,
    /// Network to restore after a manual switch on the primary interface.
    previous_wifi: Option<String>,
    /// Optimistic record state while the camera status catches up.
    shutter_guard: Option<(bool, Instant)>,
    info: CameraInfo,
    presets: Presets,
    media: Vec<MediaItem>,
    wifi_status: WifiStatus,
    wifi_adapters: Vec<WifiAdapter>,
    networks: Vec<WifiNetwork>,

    group_index: usize,
    preset_index: usize,
    media_index: usize,
    wifi_index: usize,
    setup_index: usize,
    group_touched: bool,
    preset_touched: bool,

    help: bool,
    dialog: Option<Dialog>,
    wifi_permission_in_progress: bool,
    download: Option<Download>,
    toast: Option<(String, Instant)>,
    busy: Option<String>,
    pending_screenshot: Option<PathBuf>,

    esc_pressed: Option<Instant>,
    started: Instant,
    last_render: Instant,
    dirty: bool,
    exit: bool,
}

struct Dialog {
    kind: DialogKind,
    title: String,
    lines: Vec<String>,
    input: String,
    mask: bool,
    hint: String,
}

enum DialogKind {
    WifiPassword {
        ssid: String,
        open: bool,
    },
    CameraUrl,
    WifiPermissionOffer,
    SudoPassword {
        action: WifiPermissionAction,
        password: SudoPassword,
    },
}

struct Download {
    name: String,
    done: u64,
    total: Option<u64>,
}

impl App {
    fn new(options: Options) -> Result<Self, AppError> {
        let config_file = config_path(&options);
        let config = load_config(&options);
        let framebuffer = Framebuffer::open(options.framebuffer.as_deref())
            .map_err(|e| AppError(format!("framebuffer: {e}")))?;
        if framebuffer.width != WIDTH || framebuffer.height != HEIGHT {
            return Err(AppError(format!(
                "the UI is 320x170, but {} is {}x{}",
                framebuffer.device().display(),
                framebuffer.width,
                framebuffer.height
            )));
        }
        let keyboard = if options.no_input {
            None
        } else {
            Some(
                Keyboard::open(options.keyboard.as_deref())
                    .map_err(|e| AppError(format!("keyboard: {e}")))?,
            )
        };
        eprintln!(
            "ZeroGoPro {}: framebuffer {} {}x{}",
            env!("CARGO_PKG_VERSION"),
            framebuffer.device().display(),
            framebuffer.width,
            framebuffer.height
        );
        if let Some(keyboard) = &keyboard {
            eprintln!(
                "keyboard: {} ({})",
                keyboard.path().display(),
                if keyboard.is_cardputer() {
                    "Cardputer Zero TCA8418"
                } else {
                    "standard"
                }
            );
        }

        let demo = options.demo;
        let mut app = Self {
            options,
            config,
            config_file,
            framebuffer,
            keyboard,
            worker: None,
            demo,
            ui_mode: UiMode::Basic,
            page: Page::Live,
            connected: false,
            connecting: !demo,
            link: LinkState::default(),
            ble_status: BleStatus::default(),
            ble_devices: Vec::new(),
            ble_index: 0,
            ble_scanning: false,
            show_ble: false,
            ble_dismissed: false,
            http_url: None,
            preview: None,
            preview_rx: None,
            preview_frame: None,
            preview_status: String::new(),
            pending_preview: false,
            device_battery: None,
            device_charging: false,
            last_battery_poll: Instant::now() - Duration::from_secs(60),
            camera: None,
            pending_group: None,
            previous_wifi: None,
            shutter_guard: None,
            info: CameraInfo::default(),
            presets: Presets::default(),
            media: Vec::new(),
            wifi_status: WifiStatus::default(),
            wifi_adapters: Vec::new(),
            networks: Vec::new(),
            group_index: 0,
            preset_index: 0,
            media_index: 0,
            wifi_index: 0,
            setup_index: 0,
            group_touched: false,
            preset_touched: false,
            help: false,
            dialog: None,
            wifi_permission_in_progress: false,
            download: None,
            toast: None,
            busy: None,
            pending_screenshot: None,
            esc_pressed: None,
            started: Instant::now(),
            last_render: Instant::now() - Duration::from_secs(1),
            dirty: true,
            exit: false,
        };
        app.ui_mode = app.config.ui_mode;
        if let Some(page) = app.options.page {
            app.page = page;
        }
        if demo {
            app.load_demo();
        } else {
            app.worker = Some(WorkerHandle::start(app.config.clone()));
        }
        app.pending_screenshot = app.options.screenshot.clone();
        app.enter_page();
        app.draw()?;
        Ok(app)
    }

    fn load_demo(&mut self) {
        let state = self.options.demo_state;
        let (camera, presets, media, networks) = demo_material(state);
        self.presets = presets;
        self.media = media.items;
        self.networks = networks;
        self.wifi_status = WifiStatus {
            available: true,
            device: "wlan0".into(),
            current: Some("GoPro 1234".into()),
            ip: Some("10.5.5.2".into()),
            error: None,
        };
        self.connected = state != DemoState::Offline;
        self.connecting = false;
        self.link = if self.connected {
            LinkState {
                ble: true,
                usb: false,
                wifi: false,
            }
        } else {
            LinkState::default()
        };
        self.ble_status = BleStatus {
            available: true,
            adapter: Some("hci0".into()),
            error: None,
        };
        self.device_battery = Some(82);
        self.device_charging = false;
        self.camera = Some(camera);
        self.info = CameraInfo {
            model: Some("HERO12 Black".into()),
            firmware: Some("v2.30".into()),
            serial: Some("C3441325001234".into()),
            ssid: Some("GoPro 1234".into()),
        };
        self.sync_selection();
    }

    fn run(&mut self) -> Result<(), AppError> {
        loop {
            self.poll_worker();
            self.poll_keyboard();
            self.poll_preview();
            self.poll_battery();
            self.tick();
            if self.exit || STOP.load(Ordering::SeqCst) {
                break;
            }
            let now = Instant::now();
            if self.dirty || now.duration_since(self.last_render) >= Duration::from_millis(120) {
                self.draw()?;
                self.dirty = false;
                self.last_render = now;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        self.shutdown();
        Ok(())
    }

    fn shutdown(&mut self) {
        self.stop_preview();
        if let Some(download) = &self.download {
            let _ = download;
            if let Some(worker) = &self.worker {
                worker.cancel_download();
            }
        }
        if let Some(worker) = &mut self.worker {
            worker.stop();
        }
        if self.config.restore_wifi_on_exit {
            if let Some(ssid) = self.previous_wifi.take() {
                restore_detached(&ssid);
            }
        }
    }

    fn poll_worker(&mut self) {
        let mut events = Vec::new();
        if let Some(worker) = &self.worker {
            while let Some(event) = worker.try_recv() {
                events.push(event);
            }
        }
        for event in events {
            self.on_event(event);
        }
    }

    fn on_event(&mut self, event: Event) {
        crate::worker::trace(|| match &event {
            Event::State(state) => format!(
                "event state group={} encoding={} busy={} secs={}",
                state.group, state.encoding, state.busy, state.encoding_seconds
            ),
            // Never log credentials.
            Event::WifiUpgraded { ssid, .. } => format!("event WifiUpgraded ssid={ssid}"),
            Event::WifiConnected { ssid, .. } => format!("event WifiConnected ssid={ssid}"),
            other => format!("event {other:?}"),
        });
        match event {
            Event::Link(link) => {
                self.link = link;
                self.connected = link.any();
                if link.any() {
                    self.connecting = false;
                    self.busy = None;
                }
                if !link.wifi && !link.usb {
                    self.stop_preview();
                } else if self.pending_preview
                    && self.preview.is_none()
                    && self.preview_rx.is_none()
                {
                    self.begin_preview();
                }
                self.dirty = true;
            }
            Event::HttpUrl(url) => {
                self.http_url = Some(url.clone());
                if self.link.wifi && self.config.camera_url != url {
                    self.config.camera_url = url;
                    self.save_config_no_toast();
                }
                self.dirty = true;
            }
            Event::BleStatus(status) => {
                self.ble_status = status;
                if !self.ble_status.available {
                    if let Some(error) = &self.ble_status.error {
                        self.set_toast(format!("BLE unavailable: {error}"), true);
                    }
                }
                self.dirty = true;
            }
            Event::BleScanning(scanning) => {
                self.ble_scanning = scanning;
                if scanning {
                    self.busy = Some("Scanning BLE".into());
                } else if self.busy.as_deref() == Some("Scanning BLE") {
                    self.busy = None;
                }
                self.dirty = true;
            }
            Event::BleDevices(devices) => {
                self.ble_devices = devices;
                self.ble_index = self
                    .ble_devices
                    .iter()
                    .position(|device| device.pairing)
                    .or_else(|| self.ble_devices.iter().position(|device| device.paired))
                    .unwrap_or(0);
                if !self.ble_dismissed && !self.link.any() {
                    self.show_ble = true;
                }
                self.dirty = true;
            }
            Event::BleConnected { address, name } => {
                self.config.remember_ble(&address, &name);
                self.save_config_no_toast();
                self.show_ble = false;
                self.ble_dismissed = true;
                self.connected = true;
                self.connecting = false;
                self.busy = None;
                self.set_toast(format!("BLE connected: {name}"), false);
                self.dirty = true;
            }
            Event::BleDisconnected => {
                self.connected = self.link.any();
                self.dirty = true;
            }
            Event::WifiUpgraded { ssid, password } => {
                self.config.remember_wifi(&ssid, Some(&password));
                self.save_config_no_toast();
                self.set_toast(format!("Wi-Fi link: {ssid}"), false);
                self.busy = None;
                self.dirty = true;
            }
            Event::Connected(connected) => {
                self.connected = connected || self.link.any();
                self.connecting = false;
                if connected {
                    self.sync_selection();
                }
                self.dirty = true;
            }
            Event::State(state) => {
                let mut state = *state;
                if let Some((desired, until)) = self.shutter_guard {
                    if state.encoding == desired || Instant::now() >= until {
                        self.shutter_guard = None;
                    } else {
                        state.encoding = desired;
                    }
                }
                if let Some((group, _)) = self.pending_group {
                    if state.group == group {
                        self.pending_group = None;
                    }
                }
                self.camera = Some(state);
                self.connected = true;
                self.connecting = false;
                self.busy = None;
                self.sync_selection();
                self.dirty = true;
            }
            Event::Info(info) => {
                self.info = info;
                self.dirty = true;
            }
            Event::Presets(presets) => {
                self.presets = presets;
                self.clamp_selection();
                self.sync_selection();
                self.dirty = true;
            }
            Event::Media(media) => {
                self.media = media.items;
                self.media_index = self.media_index.min(self.media.len().saturating_sub(1));
                self.dirty = true;
            }
            Event::WifiStatus(status) => {
                self.wifi_status = status;
                self.dirty = true;
            }
            Event::WifiAdapters(adapters) => {
                self.wifi_adapters = adapters;
                self.setup_index = self.setup_index.min(self.setup_rows().len() - 1);
                self.dirty = true;
            }
            Event::WifiPermissionRequired => {
                self.busy = None;
                if self.config.ask_wifi_permissions && self.dialog.is_none() {
                    self.dialog = Some(Dialog {
                        kind: DialogKind::WifiPermissionOffer,
                        title: "ALLOW SECOND WI-FI CONNECTION?".into(),
                        lines: vec![
                            "Keep the current Wi-Fi connected.".into(),
                            "Allow a second Wi-Fi interface?".into(),
                        ],
                        input: String::new(),
                        mask: false,
                        hint: "ENTER  Yes   N / ESC  Never ask".into(),
                    });
                } else {
                    self.cancel_wifi_permission_request();
                }
                self.dirty = true;
            }
            Event::WifiPermissionsChanged { action, result } => {
                self.wifi_permission_in_progress = false;
                self.busy = None;
                match result {
                    Ok(()) if action == WifiPermissionAction::Remove => {
                        self.config.ask_wifi_permissions = false;
                        self.save_config("Wi-Fi rights removed");
                    }
                    Ok(()) => self.set_toast("Wi-Fi rights enabled".into(), false),
                    Err(error) => {
                        self.open_sudo_password_dialog(action, Some(error));
                    }
                }
                self.dirty = true;
            }
            Event::WifiNetworks(networks) => {
                self.networks = networks;
                self.wifi_index = self.wifi_index.min(self.networks.len().saturating_sub(1));
                self.busy = None;
                self.dirty = true;
            }
            Event::WifiConnected {
                ssid,
                password,
                previous,
            } => {
                if let Some(previous) = previous {
                    if previous != ssid {
                        self.previous_wifi = Some(previous.clone());
                        self.config.previous_ssid = Some(previous);
                    }
                }
                if let Some(password) = password {
                    self.config.remember_wifi(&ssid, Some(&password));
                }
                self.save_config("Wi-Fi details saved");
                self.busy = Some("Waiting for camera".into());
                self.set_toast(format!("Connected to {ssid}"), false);
                self.dirty = true;
            }
            Event::Toast(message) => {
                self.busy = None;
                self.set_toast(message, false);
                self.dirty = true;
            }
            Event::Error(message) => {
                self.busy = None;
                self.pending_group = None;
                self.connecting = false;
                if self.pending_preview && !self.link.wifi && !self.link.usb {
                    self.pending_preview = false;
                }
                self.set_toast(message, true);
                self.dirty = true;
            }
            Event::DownloadStarted { name, total } => {
                self.download = Some(Download {
                    name,
                    done: 0,
                    total,
                });
                self.dirty = true;
            }
            Event::DownloadProgress { done, total } => {
                if let Some(download) = &mut self.download {
                    download.done = done;
                    download.total = total.or(download.total);
                }
                self.dirty = true;
            }
            Event::DownloadDone { path, bytes } => {
                self.download = None;
                let name = path
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_else(|| path.display().to_string());
                self.set_toast(
                    format!("Saved {name} ({})", crate::model::format_size(bytes)),
                    false,
                );
                self.dirty = true;
            }
            Event::DownloadCancelled => {
                self.download = None;
                self.set_toast("Download cancelled".into(), false);
                self.dirty = true;
            }
            Event::DownloadFailed(message) => {
                self.download = None;
                self.set_toast(message, true);
                self.dirty = true;
            }
        }
    }

    fn poll_keyboard(&mut self) {
        let events = match &mut self.keyboard {
            Some(keyboard) => keyboard.poll(),
            None => return,
        };
        for event in events {
            if !self.secret_input_active() && std::env::var_os("ZEROGOPRO_DEBUG_KEYS").is_some() {
                eprintln!(
                    "key {:?} pressed={} repeat={}",
                    event.key, event.pressed, event.repeat
                );
            }
            self.handle_key(event.key, event.pressed, event.repeat);
        }
    }

    fn tick(&mut self) {
        if let Some(started) = self.esc_pressed {
            if started.elapsed() >= Duration::from_millis(1500) {
                self.exit = true;
            }
        }
        if let Some(limit) = self.options.exit_after_ms {
            if self.started.elapsed() >= Duration::from_millis(limit) {
                self.exit = true;
            }
        }
        if let Some((_, since)) = self.pending_group {
            if since.elapsed() >= Duration::from_secs(15) {
                self.pending_group = None;
            }
        }
        if let Some((_, expires)) = &self.toast {
            if Instant::now() >= *expires {
                self.toast = None;
                self.dirty = true;
            }
        }
        if self.esc_pressed.is_some() {
            self.dirty = true;
        }
    }

    fn handle_key(&mut self, key: crate::keymap::Key, pressed: bool, repeat: bool) {
        use crate::keymap::Key;
        if self.wifi_permission_in_progress {
            return;
        }
        if pressed && !repeat && !self.secret_input_active() {
            crate::worker::trace(|| format!("key {key:?}"));
        }
        if pressed && key == Key::Screenshot {
            self.pending_screenshot = Some(default_screenshot_path());
            self.dirty = true;
            return;
        }

        if !pressed {
            if key == Key::Esc && self.dialog.is_none() && !self.help && self.download.is_none() {
                self.esc_pressed = None;
                self.dirty = true;
            }
            return;
        }

        if self.dialog.as_ref().is_some_and(|dialog| {
            matches!(
                dialog.kind,
                DialogKind::WifiPermissionOffer | DialogKind::SudoPassword { .. }
            )
        }) {
            self.handle_dialog_key(key, repeat);
            return;
        }

        if self.preview.is_some() || self.preview_rx.is_some() {
            if matches!(key, Key::Esc | Key::Char('f') | Key::Char('F')) {
                self.stop_preview();
            }
            return;
        }
        if self.show_ble {
            self.handle_ble_key(key);
            return;
        }
        if self.help {
            if matches!(key, Key::Esc | Key::Char('h') | Key::Char('?')) {
                self.help = false;
                self.dirty = true;
            }
            return;
        }
        if self.download.is_some() {
            if key == Key::Esc {
                if let Some(worker) = &self.worker {
                    worker.cancel_download();
                }
                self.set_toast("Cancelling download...".into(), false);
                self.dirty = true;
            }
            return;
        }
        if self.dialog.is_some() {
            self.handle_dialog_key(key, repeat);
            return;
        }

        if key == Key::Esc {
            if self.ui_mode == UiMode::Advanced && self.page != Page::Live {
                self.set_page(Page::Live);
                return;
            }
            if self.esc_pressed.is_none() {
                self.esc_pressed = Some(Instant::now());
                self.dirty = true;
            }
            return;
        }

        if repeat
            && !matches!(
                key,
                Key::Up
                    | Key::Down
                    | Key::Left
                    | Key::Right
                    | Key::Backspace
                    | Key::PageUp
                    | Key::PageDown
            )
        {
            return;
        }

        // Cardputer convenience: Z/X/C act as arrows outside text fields.
        // F is reserved for preview (Fn+F/Z/X/C still send real arrows).
        let key = match key {
            Key::Char('z') => Key::Left,
            Key::Char('x') => Key::Down,
            Key::Char('c') => Key::Right,
            other => other,
        };

        match key {
            Key::Tab => {
                if self.ui_mode == UiMode::Basic {
                    self.ui_mode = UiMode::Advanced;
                    self.apply_ui_mode();
                    self.set_page(self.page.next());
                } else {
                    self.set_page(self.page.next());
                }
            }
            Key::BackTab => {
                if self.ui_mode == UiMode::Basic {
                    self.ui_mode = UiMode::Advanced;
                    self.apply_ui_mode();
                    self.set_page(self.page.previous());
                } else {
                    self.set_page(self.page.previous());
                }
            }
            Key::Char('v') | Key::Char('V') => {
                self.ui_mode = self.ui_mode.toggle();
                self.apply_ui_mode();
                self.set_toast(
                    format!(
                        "{} interface",
                        match self.ui_mode {
                            UiMode::Basic => "Basic",
                            UiMode::Advanced => "Advanced",
                        }
                    ),
                    false,
                );
            }
            Key::Char('h') | Key::Char('?') => {
                self.help = true;
                self.dirty = true;
            }
            Key::Char('u') | Key::Char('U') => {
                self.busy = Some("Checking USB".into());
                if let Some(worker) = &self.worker {
                    worker.send(Cmd::UsbRefresh);
                }
                self.set_toast("Looking for a USB camera...".into(), false);
                self.dirty = true;
            }
            Key::Char('b') | Key::Char('B') => {
                self.show_ble = true;
                self.ble_dismissed = false;
                self.busy = Some("Scanning BLE".into());
                if let Some(worker) = &self.worker {
                    worker.send(Cmd::BleScan);
                }
                self.dirty = true;
            }
            Key::Char('f') | Key::Char('F') => {
                self.begin_preview();
            }
            Key::Char('w') | Key::Char('W') => {
                self.ui_mode = UiMode::Advanced;
                self.apply_ui_mode();
                self.set_page(Page::Wifi);
            }
            Key::Char('p') | Key::Char('P') if self.ui_mode == UiMode::Advanced => {
                self.set_page(Page::Presets);
            }
            Key::Char('m') | Key::Char('M') if self.ui_mode == UiMode::Advanced => {
                self.set_page(Page::Media);
            }
            Key::Char('l') | Key::Char('L') => {
                self.locate();
            }
            Key::Char('r') | Key::Char('R') => {
                self.refresh();
            }
            Key::Char('g') | Key::Char('G') => {
                self.cycle_group();
            }
            Key::Char(c) if ('1'..='5').contains(&c) => {
                let index = c.to_digit(10).unwrap_or(1) as usize - 1;
                if self.ui_mode == UiMode::Basic {
                    match index {
                        0 => self.set_group(GROUP_VIDEO),
                        1 => self.set_group(GROUP_PHOTO),
                        2 => self.set_group(GROUP_TIMELAPSE),
                        3 => {
                            self.ui_mode = UiMode::Advanced;
                            self.apply_ui_mode();
                            self.set_page(Page::Wifi);
                        }
                        _ => {}
                    }
                } else {
                    self.set_page(Page::ALL[index.min(Page::ALL.len() - 1)]);
                }
            }
            Key::Up => self.move_selection(-1),
            Key::Down => self.move_selection(1),
            Key::Left => self.adjust(-1),
            Key::Right => self.adjust(1),
            Key::Enter | Key::Space => self.activate(),
            _ => {}
        }
    }

    fn begin_preview(&mut self) {
        if self.preview.is_some() || self.preview_rx.is_some() {
            return;
        }
        if !(self.link.wifi || self.link.usb) {
            if self.link.ble {
                if !self.config.auto_wifi {
                    self.set_toast("AUTO WI-FI is off; open W and join a network".into(), false);
                    return;
                }
                self.pending_preview = true;
                self.busy = Some("Joining camera Wi-Fi".into());
                if let Some(worker) = &self.worker {
                    worker.send(Cmd::BleUpgradeWifi);
                }
                self.set_toast("Upgrading BLE to Wi-Fi for preview...".into(), false);
            } else {
                self.set_toast("Preview needs Wi-Fi or USB".into(), true);
            }
            self.dirty = true;
            return;
        }
        let url = self
            .http_url
            .clone()
            .or_else(|| Some(self.config.camera_url.clone()));
        let Some(url) = url else {
            self.set_toast("No camera URL for preview".into(), true);
            return;
        };
        self.pending_preview = false;
        self.preview_status = format!("{} - STARTING", self.link.label());
        self.busy = Some("Starting preview".into());
        let preview_source = self.config.preview_source;
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("zerogopro-preview-start".into())
            .spawn(move || {
                let _ = tx.send(PreviewSession::start(&url, preview_source));
            })
            .ok();
        self.preview_rx = Some(rx);
        self.dirty = true;
    }

    fn poll_battery(&mut self) {
        if self.last_battery_poll.elapsed() < Duration::from_secs(5) {
            return;
        }
        self.last_battery_poll = Instant::now();
        if let Some(battery) = battery::read() {
            if self.device_battery != Some(battery.percent)
                || self.device_charging != battery.charging
            {
                self.device_battery = Some(battery.percent);
                self.device_charging = battery.charging;
                self.dirty = true;
            }
        }
    }

    fn poll_preview(&mut self) {
        if let Some(rx) = &self.preview_rx {
            match rx.try_recv() {
                Ok(Ok(mut session)) => {
                    self.preview_frame = session.next_frame();
                    self.preview = Some(session);
                    self.preview_rx = None;
                    self.busy = None;
                    self.preview_status = format!("{} - LIVE", self.link.label());
                    self.dirty = true;
                }
                Ok(Err(error)) => {
                    self.preview_rx = None;
                    self.busy = None;
                    self.preview_status.clear();
                    self.set_toast(error, true);
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.preview_rx = None;
                    self.busy = None;
                    self.preview_status.clear();
                    self.set_toast("Preview failed to start".into(), true);
                }
            }
        }
        if let Some(session) = &mut self.preview {
            let mut got_frame = false;
            while let Some(frame) = session.next_frame() {
                self.preview_frame = Some(frame);
                got_frame = true;
            }
            if got_frame {
                self.dirty = true;
            }
        }
    }

    fn stop_preview(&mut self) {
        self.pending_preview = false;
        self.preview_rx = None;
        if let Some(mut session) = self.preview.take() {
            session.stop();
        }
        self.preview_frame = None;
        self.preview_status.clear();
        if self.busy.as_deref() == Some("Starting preview") {
            self.busy = None;
        }
        self.dirty = true;
    }

    fn handle_ble_key(&mut self, key: crate::keymap::Key) {
        use crate::keymap::Key;
        match key {
            Key::Esc => {
                self.show_ble = false;
                self.ble_dismissed = true;
                self.busy = None;
                self.dirty = true;
            }
            Key::Up => {
                self.ble_index = self.ble_index.saturating_sub(1);
                self.dirty = true;
            }
            Key::Down => {
                if !self.ble_devices.is_empty() {
                    self.ble_index = (self.ble_index + 1).min(self.ble_devices.len() - 1);
                }
                self.dirty = true;
            }
            Key::Char('r') | Key::Char('R') => {
                self.busy = Some("Scanning BLE".into());
                if let Some(worker) = &self.worker {
                    worker.send(Cmd::BleScan);
                }
                self.dirty = true;
            }
            Key::Char('p') | Key::Char('P') => {
                if let Some(device) = self.ble_devices.get(self.ble_index).cloned() {
                    self.busy = Some(format!("Pairing {}", device.name));
                    if let Some(worker) = &self.worker {
                        worker.send(Cmd::BlePair(device.address));
                    }
                    self.dirty = true;
                }
            }
            Key::Char('c') | Key::Char('C') | Key::Enter => {
                if let Some(device) = self.ble_devices.get(self.ble_index).cloned() {
                    self.busy = Some(format!("Connecting {}", device.name));
                    if let Some(worker) = &self.worker {
                        worker.send(Cmd::BleConnect(device.address));
                    }
                    self.dirty = true;
                }
            }
            Key::Char('w') | Key::Char('W') => {
                self.show_ble = false;
                self.ble_dismissed = true;
                self.ui_mode = UiMode::Advanced;
                self.apply_ui_mode();
                self.set_page(Page::Wifi);
            }
            _ => {}
        }
    }

    fn handle_dialog_key(&mut self, key: crate::keymap::Key, repeat: bool) {
        use crate::keymap::Key;
        let Some(dialog) = &mut self.dialog else {
            return;
        };
        if matches!(dialog.kind, DialogKind::WifiPermissionOffer) {
            match key {
                Key::Enter | Key::Char('y' | 'Y') if !repeat => {
                    self.open_sudo_password_dialog(WifiPermissionAction::Enable, None);
                }
                Key::Esc | Key::Char('n' | 'N') if !repeat => {
                    self.dialog = None;
                    self.config.ask_wifi_permissions = false;
                    self.save_config_no_toast();
                    self.cancel_wifi_permission_request();
                }
                _ => {}
            }
            return;
        }
        if let DialogKind::SudoPassword { password, .. } = &mut dialog.kind {
            match key {
                Key::Esc => {
                    self.dialog = None;
                    self.cancel_wifi_permission_request();
                }
                Key::Enter if !repeat => {
                    let dialog = self.dialog.take().unwrap();
                    self.submit_dialog(dialog);
                }
                Key::Backspace => password.pop(),
                Key::Char(ch) if !ch.is_control() => password.push(ch),
                Key::Space => password.push(' '),
                _ => {}
            }
            self.dirty = true;
            return;
        }
        match key {
            Key::Esc => {
                self.dialog = None;
                self.dirty = true;
            }
            Key::Enter => {
                let dialog = self.dialog.take().unwrap();
                self.submit_dialog(dialog);
            }
            Key::Backspace => {
                dialog.input.pop();
                self.dirty = true;
            }
            Key::Char(ch) if ch == ' ' || !ch.is_control() => {
                if dialog.input.chars().count() < 256 {
                    dialog.input.push(ch);
                    self.dirty = true;
                }
            }
            Key::Space => {
                if dialog.input.chars().count() < 256 {
                    dialog.input.push(' ');
                    self.dirty = true;
                }
            }
            _ if repeat => {}
            _ => {}
        }
    }

    fn submit_dialog(&mut self, dialog: Dialog) {
        let Dialog {
            kind,
            title,
            lines,
            input,
            mask,
            hint,
        } = dialog;
        match kind {
            DialogKind::WifiPermissionOffer => {}
            DialogKind::SudoPassword { action, password } => {
                if let Some(worker) = &self.worker {
                    self.wifi_permission_in_progress = true;
                    self.busy = Some("Checking sudo password".into());
                    worker.send(Cmd::ChangeWifiPermissions { action, password });
                }
                self.dirty = true;
            }
            DialogKind::WifiPassword { ssid, open } => {
                if input.trim().is_empty() && !open {
                    self.set_toast("Password cannot be empty".into(), true);
                    self.dialog = Some(Dialog {
                        kind: DialogKind::WifiPassword { ssid, open },
                        title,
                        lines,
                        input,
                        mask,
                        hint,
                    });
                    return;
                }
                self.busy = Some(format!("Connecting to {ssid}"));
                if let Some(worker) = &self.worker {
                    worker.send(Cmd::WifiConnect {
                        ssid,
                        password: input,
                        open,
                        remember: true,
                    });
                } else {
                    self.set_toast("Demo mode: Wi-Fi is not changed".into(), false);
                    self.busy = None;
                }
                self.dirty = true;
            }
            DialogKind::CameraUrl => {
                let url = input.trim().to_string();
                if HttpClient::new(&url).is_err() {
                    self.set_toast("Enter an http:// camera URL".into(), true);
                    self.dialog = Some(Dialog {
                        kind: DialogKind::CameraUrl,
                        title,
                        lines,
                        input,
                        mask,
                        hint,
                    });
                    return;
                }
                self.config.camera_url = url;
                self.save_config("Camera URL saved");
                self.connected = false;
                self.connecting = !self.demo;
                self.camera = None;
                if let Some(worker) = &self.worker {
                    worker.send(Cmd::Refresh);
                }
                self.dirty = true;
            }
        }
    }

    fn secret_input_active(&self) -> bool {
        self.wifi_permission_in_progress || self.dialog.as_ref().is_some_and(|dialog| dialog.mask)
    }

    fn setup_rows(&self) -> Vec<SetupRow> {
        setup_rows(
            &self.config,
            &self.wifi_adapters,
            wifi_permissions_enabled(),
        )
    }

    fn cancel_wifi_permission_request(&mut self) {
        if let Some(worker) = &self.worker {
            worker.send(Cmd::CancelWifiPermissionRequest);
        }
        self.pending_preview = false;
        self.busy = None;
    }

    fn open_sudo_password_dialog(&mut self, action: WifiPermissionAction, error: Option<String>) {
        let operation = match action {
            WifiPermissionAction::Enable => "Allow the camera Wi-Fi interface.",
            WifiPermissionAction::Remove => "Remove camera Wi-Fi permission.",
        };
        let mut lines = vec![operation.into(), "Enter your sudo password.".into()];
        if let Some(error) = error {
            lines.push(error);
        }
        self.esc_pressed = None;
        self.dialog = Some(Dialog {
            kind: DialogKind::SudoPassword {
                action,
                password: SudoPassword::default(),
            },
            title: "SUDO PASSWORD".into(),
            lines,
            input: String::new(),
            mask: true,
            hint: "ENTER  Confirm   ESC  Cancel".into(),
        });
        self.dirty = true;
    }

    fn set_page(&mut self, page: Page) {
        if self.page != page {
            self.page = page;
            self.group_touched = false;
            self.preset_touched = false;
            self.enter_page();
            self.dirty = true;
        }
    }

    fn enter_page(&mut self) {
        match self.page {
            Page::Presets => {
                self.sync_selection();
                if self.connected && self.presets.groups.is_empty() {
                    if let Some(worker) = &self.worker {
                        worker.send(Cmd::RefreshPresets);
                    }
                }
            }
            Page::Media => {
                if self.link.ble && !self.link.wifi && !self.link.usb {
                    if self.config.auto_wifi {
                        self.busy = Some("Switching to Wi-Fi".into());
                        if let Some(worker) = &self.worker {
                            worker.send(Cmd::BleUpgradeWifi);
                        }
                        self.set_toast("Media needs Wi-Fi/USB; upgrading...".into(), false);
                    } else {
                        self.set_toast("Media needs Wi-Fi/USB. AUTO WI-FI is off.".into(), false);
                    }
                } else if self.connected && self.media.is_empty() {
                    if let Some(worker) = &self.worker {
                        worker.send(Cmd::RefreshMedia);
                    }
                }
            }
            Page::Wifi => {
                if self.connected || !self.demo {
                    if self.networks.is_empty() && self.busy.is_none() {
                        self.busy = Some("Scanning Wi-Fi".into());
                        if let Some(worker) = &self.worker {
                            worker.send(Cmd::WifiScan);
                        } else {
                            self.busy = None;
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn move_selection(&mut self, delta: i32) {
        match self.page {
            Page::Presets if self.ui_mode == UiMode::Advanced => {
                let len = self.visible_presets().len();
                if len == 0 {
                    return;
                }
                let index = self.preset_index as i32 + delta;
                self.preset_index = index.clamp(0, len as i32 - 1) as usize;
                self.preset_touched = true;
                self.dirty = true;
            }
            Page::Media if self.ui_mode == UiMode::Advanced => {
                if self.media.is_empty() {
                    return;
                }
                let index = self.media_index as i32 + delta;
                self.media_index = index.clamp(0, self.media.len() as i32 - 1) as usize;
                self.dirty = true;
            }
            Page::Wifi if self.ui_mode == UiMode::Advanced => {
                if self.networks.is_empty() {
                    return;
                }
                let index = self.wifi_index as i32 + delta;
                self.wifi_index = index.clamp(0, self.networks.len() as i32 - 1) as usize;
                self.dirty = true;
            }
            Page::Setup if self.ui_mode == UiMode::Advanced => {
                let rows = self.setup_rows().len();
                let index = self.setup_index as i32 + delta;
                self.setup_index = index.clamp(0, rows as i32 - 1) as usize;
                self.dirty = true;
            }
            _ => {}
        }
    }

    fn adjust(&mut self, delta: i32) {
        match self.page {
            Page::Presets if self.ui_mode == UiMode::Advanced => {
                self.cycle_group();
            }
            Page::Setup if self.ui_mode == UiMode::Advanced => {
                self.setup_adjust(delta);
            }
            _ if self.ui_mode == UiMode::Basic => {
                self.cycle_mode_basic(delta);
            }
            _ => {}
        }
    }

    fn activate(&mut self) {
        if self.ui_mode == UiMode::Basic || self.page == Page::Live {
            self.primary_action();
            return;
        }
        match self.page {
            Page::Presets => self.load_preset(),
            Page::Media => self.download_selected(),
            Page::Wifi => self.connect_selected(),
            Page::Setup => self.activate_setup(),
            Page::Live => self.primary_action(),
        }
    }

    fn primary_action(&mut self) {
        if !self.connected {
            self.set_toast("No camera. Open Wi-Fi with W, retry with R.".into(), true);
            return;
        }
        if let Some((group, _)) = self.pending_group {
            self.set_toast(
                format!("Wait: switching to {}", crate::model::group_name(group)),
                false,
            );
            return;
        }
        if let Some(camera) = &self.camera {
            if camera.group == GROUP_PHOTO && camera.busy {
                self.set_toast("Camera busy: a night photo can take 10-15 s".into(), false);
                return;
            }
        }
        if self.demo {
            self.set_toast("Demo mode: camera action simulated".into(), false);
            self.dirty = true;
            return;
        }
        let action = self
            .camera
            .as_ref()
            .map(CameraState::primary_action)
            .unwrap_or(PrimaryAction::StartRecording);
        if let Some(worker) = &self.worker {
            match action {
                PrimaryAction::StartRecording => {
                    self.busy = Some("Starting".into());
                    self.shutter_guard = Some((true, Instant::now() + Duration::from_secs(6)));
                    if let Some(camera) = &mut self.camera {
                        camera.encoding = true;
                    }
                    worker.send(Cmd::StartRecording);
                }
                PrimaryAction::StopRecording => {
                    self.busy = Some("Stopping".into());
                    self.shutter_guard = Some((false, Instant::now() + Duration::from_secs(6)));
                    if let Some(camera) = &mut self.camera {
                        camera.encoding = false;
                    }
                    worker.send(Cmd::StopRecording);
                }
                PrimaryAction::TakePhoto => {
                    self.busy = Some("Capturing".into());
                    worker.send(Cmd::TakePhoto);
                }
            }
        }
        self.dirty = true;
    }

    fn locate(&mut self) {
        if self.demo {
            self.set_toast("Demo mode: locate simulated".into(), false);
            return;
        }
        if !self.connected {
            self.set_toast("No camera connected".into(), true);
            return;
        }
        if let Some(worker) = &self.worker {
            worker.send(Cmd::Locate);
        }
        self.set_toast("Locating camera...".into(), false);
    }

    fn refresh(&mut self) {
        if self.demo {
            self.set_toast("Demo mode: refresh simulated".into(), false);
            return;
        }
        match self.page {
            Page::Presets => {
                if let Some(worker) = &self.worker {
                    worker.send(Cmd::RefreshPresets);
                }
                self.set_toast("Refreshing presets".into(), false);
            }
            Page::Media => {
                if let Some(worker) = &self.worker {
                    worker.send(Cmd::RefreshMedia);
                }
                self.set_toast("Reading media list".into(), false);
            }
            Page::Wifi => {
                self.busy = Some("Scanning Wi-Fi".into());
                if let Some(worker) = &self.worker {
                    worker.send(Cmd::WifiScan);
                }
                self.set_toast("Scanning Wi-Fi".into(), false);
            }
            Page::Setup => {
                self.save_config("Configuration saved");
            }
            Page::Live => {
                if let Some(worker) = &self.worker {
                    worker.send(Cmd::Refresh);
                }
                self.set_toast("Refreshing camera".into(), false);
            }
        }
        self.dirty = true;
    }

    fn cycle_group(&mut self) {
        if self.presets.groups.is_empty() {
            self.cycle_mode_basic(1);
            return;
        }
        self.group_index = (self.group_index + 1) % self.presets.groups.len();
        self.group_touched = true;
        self.preset_touched = false;
        self.preset_index = 0;
        self.sync_selection();
        self.set_toast(
            format!("{} presets", self.presets.groups[self.group_index].name()),
            false,
        );
        self.dirty = true;
    }

    fn cycle_mode_basic(&mut self, delta: i32) {
        let current = self
            .camera
            .as_ref()
            .map(|camera| camera.group)
            .unwrap_or(GROUP_VIDEO);
        let modes = [GROUP_VIDEO, GROUP_PHOTO, GROUP_TIMELAPSE];
        let index = modes.iter().position(|mode| *mode == current).unwrap_or(0) as i32;
        let next = (index + delta).rem_euclid(modes.len() as i32) as usize;
        self.set_group(modes[next]);
    }

    fn set_group(&mut self, group: i64) {
        if let Some(camera) = &self.camera {
            if camera.group == GROUP_PHOTO && camera.busy {
                self.set_toast("Camera busy: a night photo can take 10-15 s".into(), false);
                return;
            }
            if camera.encoding && camera.group != GROUP_PHOTO {
                self.set_toast("Stop recording before changing mode".into(), false);
                return;
            }
        }
        if self.demo {
            self.set_toast("Demo mode: mode change simulated".into(), false);
            return;
        }
        if let Some(worker) = &self.worker {
            worker.send(Cmd::SetGroup(group));
        }
        self.pending_group = Some((group, Instant::now()));
        if let Some(index) = self.presets.group_index(group) {
            self.group_index = index;
            self.preset_touched = false;
        }
        self.set_toast(
            format!("Switching to {}", crate::model::group_name(group)),
            false,
        );
        self.dirty = true;
    }

    fn visible_presets(&self) -> Vec<&crate::model::Preset> {
        self.presets
            .groups
            .get(self.group_index)
            .map(|group| {
                group
                    .presets
                    .iter()
                    .filter(|preset| preset.visible)
                    .collect()
            })
            .unwrap_or_default()
    }

    fn load_preset(&mut self) {
        if self.demo {
            self.set_toast("Demo mode: preset load simulated".into(), false);
            return;
        }
        if !self.connected {
            self.set_toast("No camera connected".into(), true);
            return;
        }
        let Some(preset) = self.visible_presets().get(self.preset_index).cloned() else {
            self.set_toast("No preset selected".into(), true);
            return;
        };
        if let Some(worker) = &self.worker {
            worker.send(Cmd::LoadPreset(preset.id));
        }
        self.busy = Some(format!("Loading {}", preset.display_name()));
        self.preset_touched = true;
        self.dirty = true;
    }

    fn download_selected(&mut self) {
        if self.demo {
            self.set_toast("Demo mode: download simulated".into(), false);
            return;
        }
        if !self.connected {
            self.set_toast("No camera connected".into(), true);
            return;
        }
        let Some(item) = self.media.get(self.media_index).cloned() else {
            self.set_toast("No media selected".into(), true);
            return;
        };
        if item.grouped {
            self.set_toast("Grouped media cannot be downloaded directly".into(), true);
            return;
        }
        if self.download.is_some() {
            self.set_toast("A download is already running".into(), true);
            return;
        }
        if let Some(worker) = &self.worker {
            worker.send(Cmd::Download(item));
        }
        self.set_toast("Starting download...".into(), false);
        self.dirty = true;
    }

    fn connect_selected(&mut self) {
        let Some(network) = self.networks.get(self.wifi_index).cloned() else {
            self.set_toast("Scan for networks with R".into(), true);
            return;
        };
        if network.active {
            self.set_toast(format!("Already connected to {}", network.ssid), false);
            return;
        }
        if self.demo {
            self.set_toast("Demo mode: Wi-Fi change simulated".into(), false);
            return;
        }
        if network.is_open() {
            self.busy = Some(format!("Connecting to {}", network.ssid));
            if let Some(worker) = &self.worker {
                worker.send(Cmd::WifiConnect {
                    ssid: network.ssid.clone(),
                    password: String::new(),
                    open: true,
                    remember: false,
                });
            }
            self.dirty = true;
            return;
        }
        let saved = self
            .config
            .wifi_password
            .as_ref()
            .filter(|_| self.config.wifi_ssid.as_deref() == Some(network.ssid.as_str()));
        if let Some(password) = saved {
            self.busy = Some(format!("Connecting to {}", network.ssid));
            if let Some(worker) = &self.worker {
                worker.send(Cmd::WifiConnect {
                    ssid: network.ssid.clone(),
                    password: password.clone(),
                    open: false,
                    remember: false,
                });
            }
            self.dirty = true;
        } else {
            self.open_password_dialog(network.ssid, false);
        }
    }

    fn open_password_dialog(&mut self, ssid: String, open: bool) {
        self.dialog = Some(Dialog {
            kind: DialogKind::WifiPassword {
                ssid: ssid.clone(),
                open,
            },
            title: "WI-FI PASSWORD".into(),
            lines: vec![
                format!("Network: {ssid}"),
                "Type the password from the camera.".into(),
            ],
            input: String::new(),
            mask: true,
            hint: "ENTER connect   ESC cancel".into(),
        });
        self.dirty = true;
    }

    fn activate_setup(&mut self) {
        match self.setup_index {
            0 => {
                self.dialog = Some(Dialog {
                    kind: DialogKind::CameraUrl,
                    title: "CAMERA URL".into(),
                    lines: vec!["Example: http://10.5.5.9:8080".into()],
                    input: self.config.camera_url.clone(),
                    mask: false,
                    hint: "ENTER save   ESC cancel".into(),
                });
                self.dirty = true;
            }
            1 => {
                self.ui_mode = self.ui_mode.toggle();
                self.apply_ui_mode();
            }
            2 => {
                self.show_ble = true;
                self.ble_dismissed = false;
                self.busy = Some("Scanning BLE".into());
                if let Some(worker) = &self.worker {
                    worker.send(Cmd::BleScan);
                }
                self.dirty = true;
            }
            3 => {
                self.config.auto_wifi = !self.config.auto_wifi;
                self.save_config("Auto Wi-Fi updated");
            }
            4 => self.toggle_preview_source(),
            5 => self.setup_poll_next(),
            6 => {
                self.config.keep_alive = !self.config.keep_alive;
                self.save_config("Keep-alive updated");
            }
            7 => {
                self.config.restore_wifi_on_exit = !self.config.restore_wifi_on_exit;
                self.save_config("Wi-Fi restore setting saved");
            }
            8 => {
                self.ui_mode = UiMode::Advanced;
                self.apply_ui_mode();
                self.set_page(Page::Wifi);
            }
            9 => {
                if self.config.wifi_password.is_some() {
                    self.config.forget_wifi_password();
                    self.save_config("Saved Wi-Fi password cleared");
                } else {
                    self.set_toast("No saved Wi-Fi password".into(), false);
                }
            }
            _ => self.adjust_camera_wifi(1),
        }
    }

    fn setup_adjust(&mut self, delta: i32) {
        match self.setup_index {
            1 => {
                self.ui_mode = self.ui_mode.toggle();
                self.apply_ui_mode();
            }
            3 => {
                self.config.auto_wifi = !self.config.auto_wifi;
                self.save_config("Auto Wi-Fi updated");
            }
            4 => self.toggle_preview_source(),
            5 => {
                if delta < 0 {
                    self.setup_poll_previous();
                } else {
                    self.setup_poll_next();
                }
            }
            6 => {
                self.config.keep_alive = !self.config.keep_alive;
                self.save_config("Keep-alive updated");
            }
            7 => {
                self.config.restore_wifi_on_exit = !self.config.restore_wifi_on_exit;
                self.save_config("Wi-Fi restore setting saved");
            }
            _ => self.adjust_camera_wifi(delta),
        }
    }

    fn adjust_camera_wifi(&mut self, delta: i32) {
        let Some(index) = self.setup_index.checked_sub(BASE_SETUP_ROWS) else {
            return;
        };
        let Some(option) = camera_wifi_options(&self.config, &self.wifi_adapters).nth(index) else {
            return;
        };
        match option {
            CameraWifiOption::Mode => {
                self.config.camera_wifi.exclusive = !self.config.camera_wifi.exclusive;
            }
            CameraWifiOption::Adapter => {
                let current = self.config.camera_wifi.adapter_index(&self.wifi_adapters) as i32;
                let next = (current + delta).rem_euclid(self.wifi_adapters.len() as i32) as usize;
                self.config.camera_wifi.adapter =
                    (next != 0).then(|| self.wifi_adapters[next].device.clone());
                self.networks.clear();
            }
            CameraWifiOption::Band => {
                self.config.camera_wifi.band = self.config.camera_wifi.band.toggle()
            }
            CameraWifiOption::Permissions => {
                if self.demo {
                    self.set_toast("Wi-Fi setup is unavailable in demo mode".into(), false);
                    return;
                }
                let action = if wifi_permissions_enabled() {
                    WifiPermissionAction::Remove
                } else {
                    WifiPermissionAction::Enable
                };
                self.open_sudo_password_dialog(action, None);
                return;
            }
        }
        self.save_config("Camera Wi-Fi settings saved");
    }

    fn toggle_preview_source(&mut self) {
        self.config.preview_source = self.config.preview_source.toggle();
        let toast = match self.config.preview_source {
            PreviewSource::Webcam => "Preview: webcam mode (720p H.264, hardware decode)",
            PreviewSource::Stream => "Preview: normal stream (software decode, slower)",
        };
        self.save_config(toast);
    }

    fn setup_poll_next(&mut self) {
        const VALUES: [u64; 4] = [500, 1000, 2000, 5000];
        let next = VALUES
            .iter()
            .find(|value| **value > self.config.poll_ms)
            .copied()
            .unwrap_or(VALUES[0]);
        self.config.poll_ms = next;
        self.save_config("Poll interval updated");
    }

    fn setup_poll_previous(&mut self) {
        const VALUES: [u64; 4] = [500, 1000, 2000, 5000];
        let next = VALUES
            .iter()
            .rev()
            .find(|value| **value < self.config.poll_ms)
            .copied()
            .unwrap_or(VALUES[VALUES.len() - 1]);
        self.config.poll_ms = next;
        self.save_config("Poll interval updated");
    }

    fn apply_ui_mode(&mut self) {
        self.config.ui_mode = self.ui_mode;
        self.save_config_no_toast();
        self.dirty = true;
    }

    fn save_config(&mut self, toast: &str) {
        self.save_config_inner();
        self.set_toast(toast.to_string(), false);
        self.dirty = true;
    }

    fn save_config_no_toast(&mut self) {
        self.save_config_inner();
    }

    fn save_config_inner(&mut self) {
        if let Err(error) = self.config.save(&self.config_file) {
            self.set_toast(format!("Cannot save config: {error}"), true);
            return;
        }
        if let Some(worker) = &self.worker {
            if let Ok(mut shared) = worker.config.lock() {
                *shared = self.config.clone();
            }
        }
    }

    fn sync_selection(&mut self) {
        let Some(camera) = &self.camera else { return };
        if !self.group_touched {
            if let Some(index) = self.presets.group_index(camera.group) {
                self.group_index = index;
            }
        }
        if !self.preset_touched {
            if let Some(preset_id) = camera.preset_id {
                let presets = self.visible_presets();
                if let Some(index) = presets.iter().position(|preset| preset.id == preset_id) {
                    self.preset_index = index;
                }
            }
        }
        self.clamp_selection();
    }

    fn clamp_selection(&mut self) {
        if self.presets.groups.is_empty() {
            self.group_index = 0;
        } else {
            self.group_index = self.group_index.min(self.presets.groups.len() - 1);
        }
        let visible = self.visible_presets().len();
        self.preset_index = self.preset_index.min(visible.saturating_sub(1));
        self.media_index = self.media_index.min(self.media.len().saturating_sub(1));
        self.wifi_index = self.wifi_index.min(self.networks.len().saturating_sub(1));
        let setup_len = self.setup_rows().len();
        self.setup_index = self.setup_index.min(setup_len.saturating_sub(1));
    }

    fn set_toast(&mut self, message: String, is_error: bool) {
        let duration = if is_error {
            Duration::from_secs(6)
        } else {
            Duration::from_secs(4)
        };
        self.toast = Some((message, Instant::now() + duration));
        self.dirty = true;
    }

    fn draw(&mut self) -> Result<(), AppError> {
        let state = self.camera.as_ref();
        let connected = self.connected;
        let modes = state.map(CameraState::mode_label).unwrap_or("NO CAMERA");
        let preset_label = state
            .and_then(|camera| self.presets.preset_name(camera.group, camera.preset_id))
            .or_else(|| state.map(|camera| camera.preset_name.clone()).flatten())
            .or_else(|| {
                state
                    .and_then(|camera| camera.preset_id)
                    .map(|id| format!("Preset {id}"))
            })
            .unwrap_or_else(|| "NO PRESET".to_string());
        let primary = state
            .map(CameraState::primary_action)
            .unwrap_or(PrimaryAction::StartRecording);
        let battery = state.and_then(CameraState::battery_percent_or_bars);
        let wifi_bars = state.and_then(|camera| camera.wifi_bars);
        let card_line = state
            .map(CameraState::card_line)
            .unwrap_or_else(|| "NO CAMERA".into());
        let mut detail_line = state.map(CameraState::resolution_label).unwrap_or_default();
        if let Some(camera) = state {
            if camera.busy {
                detail_line.push_str("  BUSY");
            }
            if camera.overheating {
                detail_line.push_str("  HOT");
            }
        }
        let camera_name = self
            .info
            .model
            .clone()
            .or_else(|| state.and_then(|camera| camera.camera_name.clone()))
            .unwrap_or_else(|| "GOPRO".into());
        let firmware = self.info.firmware.clone().unwrap_or_default();
        let active_preset_id = state.and_then(|camera| camera.preset_id);
        let setup = self.setup_rows();
        let setup_slice: &[SetupRow] = &setup;

        let toast_text = self.toast.as_ref().map(|(message, _)| message.as_str());
        let busy = self.busy.as_deref();
        let download_view = self.download.as_ref().map(|download| DownloadView {
            name: download.name.clone(),
            done: download.done,
            total: download.total,
            cancel: false,
        });
        let dialog_view = self.dialog.as_ref().map(|dialog| DialogView {
            title: dialog.title.clone(),
            lines: dialog.lines.clone(),
            input: match &dialog.kind {
                DialogKind::WifiPermissionOffer => None,
                DialogKind::SudoPassword { password, .. } => Some(password.masked()),
                _ if dialog.mask => Some("*".repeat(dialog.input.chars().count())),
                _ => Some(dialog.input.clone()),
            },
            mask: dialog.mask,
            hint: dialog.hint.clone(),
        });
        let exit_progress = self.esc_pressed.and_then(|started| {
            let elapsed = started.elapsed();
            if elapsed >= Duration::from_millis(300) {
                Some((elapsed.as_secs_f32() / 1.5).min(1.0))
            } else {
                None
            }
        });

        let view = View {
            connected,
            connecting: self.connecting,
            link: self.link.label().to_string(),
            ble_available: self.ble_status.available,
            ble_scanning: self.ble_scanning,
            ble_devices: &self.ble_devices,
            ble_index: self.ble_index,
            ble_error: self.ble_status.error.clone(),
            show_ble: self.show_ble,
            preview_status: if self.preview.is_some() || self.preview_rx.is_some() {
                Some(self.preview_status.clone())
            } else {
                None
            },
            preview_frame: self.preview_frame.as_deref(),
            status_line: self.config.camera_url.clone(),
            camera_name,
            firmware,
            ui_mode: self.ui_mode,
            page: self.page,
            camera: state,
            mode_label: modes.to_string(),
            preset_label,
            primary,
            battery,
            device_battery: self.device_battery,
            device_charging: self.device_charging,
            wifi_bars,
            card_line,
            detail_line,
            presets: &self.presets.groups,
            group_index: self.group_index,
            preset_index: self.preset_index,
            active_preset_id,
            media: &self.media,
            media_index: self.media_index,
            media_count: self.media.len(),
            networks: &self.networks,
            wifi_index: self.wifi_index,
            wifi_status: &self.wifi_status,
            setup_rows: setup_slice,
            setup_index: self.setup_index,
            toast: toast_text,
            busy,
            download: download_view.as_ref(),
            dialog: dialog_view.as_ref(),
            help: self.help,
            exit_progress,
            persist_note: None,
        };
        let canvas = render(&view);
        if let Some(path) = self.pending_screenshot.take() {
            match save_canvas(&canvas, &path) {
                Ok(()) => self.set_toast(format!("Screenshot: {}", path.display()), false),
                Err(error) => self.set_toast(format!("Screenshot failed: {error}"), true),
            }
        }
        let fb_width = self.framebuffer.width;
        let fb_height = self.framebuffer.height;
        let dst = self.framebuffer.back_buffer_mut();
        let width = WIDTH.min(fb_width);
        let height = HEIGHT.min(fb_height);
        for row in 0..height {
            let src = row * WIDTH;
            let dst_index = row * fb_width;
            dst[dst_index..dst_index + width].copy_from_slice(&canvas.pixels[src..src + width]);
        }
        self.framebuffer.present();
        Ok(())
    }
}

fn save_canvas(canvas: &Canvas, path: &std::path::Path) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    canvas.save_png(path)
}

fn default_screenshot_path() -> PathBuf {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    home.join(format!("zerogopro_screenshot_{millis}.png"))
}
