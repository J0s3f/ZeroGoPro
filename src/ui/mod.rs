// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright © 2026 Josef H.B. Schneider <git@netpage.dk>
//! 320x170 UI for the Cardputer Zero.
//!
//! Everything is drawn into an RGB565 back buffer with an 8x8 bitmap font.
//! The layout deliberately uses only keyboard actions: selected rows are
//! rendered with a filled bar, dialogs show a text cursor, and every page ends
//! with a one-line key hint.
//!
//! Two presentations share the same data:
//! * **Basic** — one large inspector and one primary action, for quick use.
//! * **Advanced** — Live / Presets / Media / Wi-Fi / Setup pages.

use crate::config::UiMode;
use crate::model::BleDevice;
use crate::model::{
    format_date, format_duration, format_size, CameraState, MediaItem, PresetGroup, PrimaryAction,
    WifiNetwork, WifiStatus,
};
use crate::png::write_png;

pub const WIDTH: usize = 320;
pub const HEIGHT: usize = 170;

pub const BG: u16 = 0x0862;
pub const BG_DEEP: u16 = 0x0042;
pub const PANEL: u16 = 0x10A3;
pub const PANEL_HI: u16 = 0x1968;
pub const BORDER: u16 = 0x29AA;
pub const TEXT: u16 = 0xEF7D;
pub const DIM: u16 = 0x8CB5;
pub const MUTED: u16 = 0x5B2F;
pub const ACCENT: u16 = 0x05BF;
pub const ACCENT_HI: u16 = 0x4E1E;
pub const REC_RED: u16 = 0xF800;
pub const GREEN: u16 = 0x07E0;
pub const AMBER: u16 = 0xFD20;
pub const BLACK: u16 = 0x0000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Live,
    Presets,
    Media,
    Wifi,
    Setup,
}

impl Page {
    pub const ALL: [Page; 5] = [
        Page::Live,
        Page::Presets,
        Page::Media,
        Page::Wifi,
        Page::Setup,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Page::Live => "LIVE",
            Page::Presets => "PRESETS",
            Page::Media => "MEDIA",
            Page::Wifi => "WIFI",
            Page::Setup => "SETUP",
        }
    }

    pub fn index(self) -> usize {
        match self {
            Page::Live => 0,
            Page::Presets => 1,
            Page::Media => 2,
            Page::Wifi => 3,
            Page::Setup => 4,
        }
    }

    pub fn next(self) -> Self {
        match self {
            Page::Live => Page::Presets,
            Page::Presets => Page::Media,
            Page::Media => Page::Wifi,
            Page::Wifi => Page::Setup,
            Page::Setup => Page::Live,
        }
    }

    pub fn previous(self) -> Self {
        match self {
            Page::Live => Page::Setup,
            Page::Presets => Page::Live,
            Page::Media => Page::Presets,
            Page::Wifi => Page::Media,
            Page::Setup => Page::Wifi,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SetupRow {
    pub label: &'static str,
    pub value: String,
}

#[derive(Debug, Clone)]
pub struct DialogView {
    pub title: String,
    pub lines: Vec<String>,
    pub input: Option<String>,
    pub mask: bool,
    pub hint: String,
}

#[derive(Debug, Clone)]
pub struct DownloadView {
    pub name: String,
    pub done: u64,
    pub total: Option<u64>,
    pub cancel: bool,
}

pub struct View<'a> {
    pub connected: bool,
    pub connecting: bool,
    pub link: String,
    pub ble_available: bool,
    pub ble_scanning: bool,
    pub ble_devices: &'a [BleDevice],
    pub ble_index: usize,
    pub ble_error: Option<String>,
    pub show_ble: bool,
    pub preview_status: Option<String>,
    pub preview_frame: Option<&'a [u8]>,
    pub status_line: String,
    pub camera_name: String,
    pub firmware: String,
    pub ui_mode: UiMode,
    pub page: Page,
    pub camera: Option<&'a CameraState>,
    pub mode_label: String,
    pub preset_label: String,
    pub primary: PrimaryAction,
    pub battery: Option<u8>,
    pub device_battery: Option<u8>,
    pub device_charging: bool,
    pub wifi_bars: Option<u8>,
    pub card_line: String,
    pub detail_line: String,
    pub presets: &'a [PresetGroup],
    pub group_index: usize,
    pub preset_index: usize,
    pub active_preset_id: Option<i64>,
    pub media: &'a [MediaItem],
    pub media_index: usize,
    pub media_count: usize,
    pub networks: &'a [WifiNetwork],
    pub wifi_index: usize,
    pub wifi_status: &'a WifiStatus,
    pub setup_rows: &'a [SetupRow],
    pub setup_index: usize,
    pub toast: Option<&'a str>,
    pub busy: Option<&'a str>,
    pub download: Option<&'a DownloadView>,
    pub dialog: Option<&'a DialogView>,
    pub help: bool,
    pub exit_progress: Option<f32>,
    pub persist_note: Option<&'a str>,
}

impl<'a> View<'a> {
    pub fn connected_state(&self) -> Option<&CameraState> {
        if self.connected {
            self.camera
        } else {
            None
        }
    }
}

pub struct Canvas {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u16>,
}

impl Canvas {
    pub fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            pixels: vec![BG; width * height],
        }
    }

    pub fn clear(&mut self, color: u16) {
        self.pixels.fill(color);
    }

    #[inline]
    pub fn pixel(&mut self, x: i32, y: i32, color: u16) {
        if x >= 0 && y >= 0 && (x as usize) < self.width && (y as usize) < self.height {
            self.pixels[y as usize * self.width + x as usize] = color;
        }
    }

    pub fn blend_pixel(&mut self, x: i32, y: i32, color: u16, alpha: f32) {
        if x < 0 || y < 0 || x as usize >= self.width || y as usize >= self.height {
            return;
        }
        let index = y as usize * self.width + x as usize;
        let dst = self.pixels[index];
        let sr = (color >> 11) & 0x1F;
        let sg = (color >> 5) & 0x3F;
        let sb = color & 0x1F;
        let dr = (dst >> 11) & 0x1F;
        let dg = (dst >> 5) & 0x3F;
        let db = dst & 0x1F;
        let mix =
            |a: u16, b: u16| -> u16 { (a as f32 + (b as f32 - a as f32) * alpha + 0.5) as u16 };
        self.pixels[index] = (mix(dr, sr) << 11) | (mix(dg, sg) << 5) | mix(db, sb);
    }

    pub fn dim(&mut self, alpha: f32) {
        for y in 0..self.height {
            for x in 0..self.width {
                self.blend_pixel(x as i32, y as i32, BLACK, alpha);
            }
        }
    }

    pub fn fill_rect(&mut self, x: i32, y: i32, width: i32, height: i32, color: u16) {
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = (x + width).min(self.width as i32);
        let y1 = (y + height).min(self.height as i32);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        for row in y0..y1 {
            let start = row as usize * self.width + x0 as usize;
            let end = row as usize * self.width + x1 as usize;
            self.pixels[start..end].fill(color);
        }
    }

    pub fn rect(&mut self, x: i32, y: i32, width: i32, height: i32, color: u16) {
        if width <= 0 || height <= 0 {
            return;
        }
        self.fill_rect(x, y, width, 1, color);
        self.fill_rect(x, y + height - 1, width, 1, color);
        self.fill_rect(x, y, 1, height, color);
        self.fill_rect(x + width - 1, y, 1, height, color);
    }

    pub fn fill_round_rect(
        &mut self,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        radius: i32,
        color: u16,
    ) {
        let radius = radius.max(0).min(width / 2).min(height / 2);
        if radius == 0 {
            self.fill_rect(x, y, width, height, color);
            return;
        }
        for row in 0..height {
            let inset = if row < radius {
                let dy = radius - row;
                radius - isqrt((radius * radius - dy * dy).max(0) as u32) as i32
            } else if row >= height - radius {
                let dy = row - (height - radius) + 1;
                radius - isqrt((radius * radius - dy * dy).max(0) as u32) as i32
            } else {
                0
            };
            self.fill_rect(x + inset, y + row, width - inset * 2, 1, color);
        }
    }

    pub fn draw_glyph(&mut self, x: i32, y: i32, ch: char, scale: i32, color: u16) {
        use font8x8::{UnicodeFonts, BASIC_FONTS};
        let glyph = BASIC_FONTS.get(ch).or_else(|| BASIC_FONTS.get('?'));
        let Some(glyph) = glyph else { return };
        for (row, bits) in glyph.iter().enumerate() {
            for col in 0..8 {
                if bits & (1 << col) != 0 {
                    self.fill_rect(x + col * scale, y + row as i32 * scale, scale, scale, color);
                }
            }
        }
    }

    pub fn text(&mut self, x: i32, y: i32, text: &str, scale: i32, color: u16) {
        let mut cx = x;
        for ch in text.chars() {
            self.draw_glyph(cx, y, ch, scale, color);
            cx += 8 * scale;
        }
    }

    pub fn text_width(text: &str, scale: i32) -> i32 {
        text.chars().count() as i32 * 8 * scale
    }

    pub fn text_center(&mut self, x: i32, y: i32, width: i32, text: &str, scale: i32, color: u16) {
        let w = Self::text_width(text, scale);
        self.text(x + (width - w) / 2, y, text, scale, color);
    }

    pub fn text_right(&mut self, right: i32, y: i32, text: &str, scale: i32, color: u16) {
        let w = Self::text_width(text, scale);
        self.text(right - w, y, text, scale, color);
    }

    /// Truncate to fit `max_width` pixels, appending `..` when needed.
    pub fn fit_text(text: &str, max_width: i32, scale: i32) -> String {
        let char_width = 8 * scale;
        if char_width <= 0 {
            return String::new();
        }
        let max_chars = (max_width / char_width).max(0) as usize;
        let count = text.chars().count();
        if count <= max_chars {
            return text.to_string();
        }
        if max_chars <= 2 {
            return text.chars().take(max_chars).collect();
        }
        let mut out: String = text.chars().take(max_chars - 2).collect();
        out.push_str("..");
        out
    }

    pub fn text_fit(&mut self, x: i32, y: i32, max_width: i32, text: &str, scale: i32, color: u16) {
        let fitted = Self::fit_text(text, max_width, scale);
        self.text(x, y, &fitted, scale, color);
    }

    pub fn hline(&mut self, x: i32, y: i32, width: i32, color: u16) {
        self.fill_rect(x, y, width, 1, color);
    }

    pub fn battery(&mut self, x: i32, y: i32, percent: Option<u8>, color: u16) {
        self.rect(x, y, 20, 10, color);
        self.fill_rect(x + 20, y + 3, 2, 4, color);
        if let Some(percent) = percent {
            let fill = ((percent.min(100) as i32) * 16 / 100).max(0);
            let bar_color = if percent <= 15 {
                REC_RED
            } else if percent <= 35 {
                AMBER
            } else {
                GREEN
            };
            self.fill_rect(x + 2, y + 2, fill, 6, bar_color);
        }
    }

    pub fn wifi(&mut self, x: i32, y: i32, bars: Option<u8>, color: u16) {
        let bars = bars.unwrap_or(0).min(3) as i32;
        for index in 0..4 {
            let height = 3 + index * 2;
            let bar_color = if index < bars { color } else { BORDER };
            self.fill_rect(x + index * 3, y + 9 - height, 2, height, bar_color);
        }
    }

    pub fn record_dot(&mut self, x: i32, y: i32, radius: i32, color: u16) {
        for dy in -radius..=radius {
            for dx in -radius..=radius {
                if dx * dx + dy * dy <= radius * radius {
                    self.pixel(x + dx, y + dy, color);
                }
            }
        }
    }

    pub fn save_png(&self, path: &std::path::Path) -> std::io::Result<()> {
        let mut rgb = Vec::with_capacity(self.width * self.height * 3);
        for &pixel in &self.pixels {
            rgb.push(((pixel >> 11) & 0x1F) as u8 * 8 + 4);
            rgb.push(((pixel >> 5) & 0x3F) as u8 * 4 + 2);
            rgb.push((pixel & 0x1F) as u8 * 8 + 4);
        }
        write_png(path, self.width as u32, self.height as u32, &rgb)
    }
}

fn isqrt(value: u32) -> u32 {
    let mut result = 0u32;
    let mut bit = 1u32 << 30;
    let mut n = value;
    while bit > n {
        bit >>= 2;
    }
    while bit != 0 {
        if n >= result + bit {
            n -= result + bit;
            result = (result >> 1) + bit;
        } else {
            result >>= 1;
        }
        bit >>= 2;
    }
    result
}

pub fn render(view: &View<'_>) -> Canvas {
    let mut canvas = Canvas::new(WIDTH, HEIGHT);
    canvas.clear(BG);
    match view.ui_mode {
        UiMode::Basic => render_basic(&mut canvas, view),
        UiMode::Advanced => render_advanced(&mut canvas, view),
    }
    if let Some(status) = &view.preview_status {
        draw_preview(&mut canvas, view, status);
    } else if view.show_ble {
        draw_ble_pairing(&mut canvas, view);
    } else if view.help {
        draw_help(&mut canvas);
    } else if view.exit_progress.is_some() {
        draw_exit(&mut canvas, view.exit_progress.unwrap_or(0.0));
    } else if let Some(download) = view.download {
        draw_download(&mut canvas, download);
    } else if let Some(dialog) = view.dialog {
        draw_dialog(&mut canvas, dialog);
    }
    if let Some(toast) = view.toast {
        draw_toast(&mut canvas, toast);
    }
    if let Some(note) = view.persist_note {
        draw_persist_note(&mut canvas, note);
    }
    canvas
}

fn canvas_short_link(link: &str) -> String {
    match link {
        "BLE+WIFI" => "B+W".into(),
        "BLE+USB" => "B+U".into(),
        "USB+WIFI" => "U+W".into(),
        "BLE+USB+WIFI" => "ALL".into(),
        "OFFLINE" => "OFF".into(),
        other => other.chars().take(4).collect(),
    }
}

fn header(canvas: &mut Canvas, view: &View<'_>) {
    canvas.fill_rect(0, 0, WIDTH as i32, 18, BG_DEEP);
    canvas.fill_rect(0, 0, 3, 18, ACCENT);
    canvas.text(9, 5, "ZEROGOPRO", 1, TEXT);
    let dot = if view.connected {
        GREEN
    } else if view.connecting {
        AMBER
    } else {
        REC_RED
    };
    canvas.record_dot(85, 9, 2, dot);
    let link = canvas_short_link(view.link.as_str());
    canvas.text(91, 5, &link, 1, if view.connected { DIM } else { MUTED });

    canvas.text(136, 5, "CAM", 1, MUTED);
    canvas.battery(
        162,
        4,
        view.battery,
        if view.connected { TEXT } else { MUTED },
    );
    let camera_battery = view
        .battery
        .map(|p| format!("{p}%"))
        .unwrap_or_else(|| "--".into());
    canvas.text(
        188,
        5,
        &camera_battery,
        1,
        if view.connected { TEXT } else { MUTED },
    );

    canvas.text(218, 5, "DEV", 1, MUTED);
    let device_color = if view.device_charging {
        GREEN
    } else {
        ACCENT_HI
    };
    canvas.battery(244, 4, view.device_battery, device_color);
    let device_battery = view
        .device_battery
        .map(|p| format!("{p}%"))
        .unwrap_or_else(|| "--".into());
    canvas.text(270, 5, &device_battery, 1, device_color);
    canvas.wifi(
        304,
        4,
        view.wifi_bars,
        if view.connected { ACCENT_HI } else { MUTED },
    );
    canvas.hline(0, 18, WIDTH as i32, BORDER);
}

fn page_tabs(canvas: &mut Canvas, view: &View<'_>) {
    let tab_width = WIDTH as i32 / Page::ALL.len() as i32;
    for page in Page::ALL {
        let x = page.index() as i32 * tab_width;
        let selected = view.page == page;
        if selected {
            canvas.fill_rect(x, 19, tab_width, 15, ACCENT);
            canvas.text_center(x, 22, tab_width, page.title(), 1, BLACK);
        } else {
            canvas.text_center(x, 22, tab_width, page.title(), 1, DIM);
        }
        if page.index() > 0 {
            canvas.fill_rect(x, 24, 1, 5, BORDER);
        }
    }
    canvas.hline(0, 34, WIDTH as i32, BORDER);
}

fn footer(canvas: &mut Canvas, hint: &str) {
    canvas.fill_rect(0, HEIGHT as i32 - 15, WIDTH as i32, 15, BG_DEEP);
    canvas.hline(0, HEIGHT as i32 - 15, WIDTH as i32, BORDER);
    canvas.text_fit(6, HEIGHT as i32 - 11, WIDTH as i32 - 12, hint, 1, DIM);
}

fn mode_chip(canvas: &mut Canvas, x: i32, y: i32, label: &str, width: i32) {
    canvas.fill_round_rect(x, y, width, 13, 4, ACCENT);
    canvas.text_center(x, y + 3, width, label, 1, BLACK);
}

fn render_basic(canvas: &mut Canvas, view: &View<'_>) {
    header(canvas, view);

    if !view.connected {
        canvas.text(10, 27, "NOT CONNECTED", 1, REC_RED);
        canvas.text_fit(
            10,
            43,
            WIDTH as i32 - 20,
            &format!("Camera: {}", view.status_line),
            1,
            DIM,
        );
        canvas.fill_round_rect(10, 62, 300, 42, 8, PANEL);
        canvas.rect(10, 62, 300, 42, BORDER);
        canvas.text_center(10, 71, 300, "NO CAMERA FOUND", 2, REC_RED);
        canvas.text_center(10, 91, 300, "Connect to the GoPro Wi-Fi", 1, DIM);
        canvas.text_center(
            10,
            108,
            300,
            "B PAIR BLE  U USB  W WI-FI  R RETRY",
            1,
            ACCENT_HI,
        );
        canvas.fill_round_rect(10, 136, 300, 24, 6, PANEL);
        canvas.text_center(10, 144, 300, "V  ADVANCED UI     H  HELP", 1, DIM);
        return;
    }

    let state = view.connected_state();
    let is_recording = state.map(CameraState::is_recording).unwrap_or(false);
    let elapsed = state.map(|s| s.encoding_seconds).unwrap_or(0);
    let primary = view.primary;

    let chip_width = (Canvas::text_width(&view.mode_label, 1) + 14).clamp(62, 104);
    mode_chip(canvas, 10, 26, &view.mode_label, chip_width);
    let preset_x = 10 + chip_width + 8;
    canvas.text_fit(
        preset_x,
        29,
        WIDTH as i32 - preset_x - 8,
        &view.preset_label,
        1,
        TEXT,
    );

    if is_recording {
        canvas.fill_round_rect(10, 48, 300, 44, 8, 0x8000);
        canvas.fill_round_rect(14, 52, 292, 36, 6, 0x5000);
        canvas.record_dot(30, 70, 6, REC_RED);
        canvas.text(44, 61, "REC", 2, TEXT);
        canvas.text_right(296, 61, &format_duration(elapsed), 2, TEXT);
        canvas.text(44, 79, "RECORDING", 1, 0xFBE0);
    } else {
        canvas.fill_round_rect(10, 48, 300, 44, 8, PANEL);
        canvas.rect(10, 48, 300, 44, BORDER);
        canvas.record_dot(30, 70, 6, MUTED);
        canvas.text(44, 61, "STANDBY", 2, TEXT);
        canvas.text_right(296, 61, &view.preset_label.to_uppercase(), 1, DIM);
        canvas.text(44, 79, "READY TO CAPTURE", 1, MUTED);
    }

    let battery = view.battery;
    canvas.battery(12, 100, battery, TEXT);
    let battery_line = match battery {
        Some(percent) => format!("{percent}%"),
        None => "--".into(),
    };
    canvas.text(36, 100, &battery_line, 1, TEXT);
    canvas.text(80, 100, &view.card_line, 1, DIM);
    canvas.text_fit(
        10,
        112,
        WIDTH as i32 - 20,
        &format!("{}  {}", view.camera_name, view.detail_line),
        1,
        MUTED,
    );

    let label = match primary {
        PrimaryAction::StopRecording => "SPACE   STOP RECORDING",
        PrimaryAction::TakePhoto => "SPACE   TAKE PHOTO",
        PrimaryAction::StartRecording => "SPACE   START RECORDING",
    };
    if is_recording {
        canvas.fill_round_rect(10, 122, 300, 24, 6, REC_RED);
        canvas.text_center(10, 130, 300, label, 1, TEXT);
    } else {
        canvas.fill_round_rect(10, 122, 300, 24, 6, ACCENT);
        canvas.text_center(10, 130, 300, label, 1, BLACK);
    }

    canvas.text(8, 150, "1 VIDEO  2 PHOTO  3 LAPSE   L LOCATE", 1, DIM);
    canvas.text(8, 160, "F PREV  B BLE  U USB  V UI  H HELP", 1, MUTED);
}

fn render_advanced(canvas: &mut Canvas, view: &View<'_>) {
    header(canvas, view);
    page_tabs(canvas, view);
    match view.page {
        Page::Live => advanced_live(canvas, view),
        Page::Presets => advanced_presets(canvas, view),
        Page::Media => advanced_media(canvas, view),
        Page::Wifi => advanced_wifi(canvas, view),
        Page::Setup => advanced_setup(canvas, view),
    }
}

fn info_row(canvas: &mut Canvas, y: i32, label: &str, value: &str, color: u16) {
    canvas.text(8, y, label, 1, MUTED);
    canvas.text_fit(66, y, WIDTH as i32 - 74, value, 1, color);
}

fn advanced_live(canvas: &mut Canvas, view: &View<'_>) {
    if !view.connected {
        canvas.text(10, 46, "NO CAMERA", 2, REC_RED);
        canvas.text_fit(
            10,
            70,
            WIDTH as i32 - 20,
            &format!("Looking for {}", view.status_line),
            1,
            DIM,
        );
        canvas.text(
            10,
            84,
            "1. Connect this device to the camera Wi-Fi",
            1,
            TEXT,
        );
        canvas.text(
            10,
            96,
            "2. Or set the camera URL on the SETUP page",
            1,
            TEXT,
        );
        canvas.text(10, 108, "R  retry now      W  Wi-Fi page", 1, ACCENT_HI);
        footer(canvas, "1-5 PAGE  TAB NEXT  V BASIC UI  H HELP");
        return;
    }
    let state = view.connected_state();
    let recording = state.map(CameraState::is_recording).unwrap_or(false);
    let elapsed = state.map(|s| s.encoding_seconds).unwrap_or(0);
    info_row(canvas, 40, "MODE", &view.mode_label, TEXT);
    info_row(canvas, 54, "PRESET", &view.preset_label, TEXT);
    info_row(
        canvas,
        68,
        "CAMERA",
        &format!("{}  {}", view.camera_name, view.firmware),
        TEXT,
    );
    info_row(canvas, 82, "POWER", &view.card_line, DIM);
    if recording {
        canvas.fill_round_rect(8, 98, 304, 26, 6, 0x8000);
        canvas.record_dot(20, 111, 5, REC_RED);
        canvas.text(32, 105, "REC", 1, TEXT);
        canvas.text(62, 104, &format_duration(elapsed), 2, TEXT);
        canvas.text_right(302, 111, "SPACE STOP", 1, TEXT);
    } else {
        canvas.fill_round_rect(8, 98, 304, 26, 6, PANEL);
        canvas.rect(8, 98, 304, 26, BORDER);
        canvas.text(20, 111, "STANDBY", 1, TEXT);
        canvas.text_right(302, 111, "SPACE SHUTTER", 1, DIM);
    }
    info_row(
        canvas,
        132,
        "CARD",
        &format!(
            "{} photos   {} videos",
            state.map(|s| s.photo_count).unwrap_or(0),
            state.map(|s| s.video_count).unwrap_or(0)
        ),
        DIM,
    );
    footer(canvas, "SPACE SHUTTER  F PREVIEW  L LOCATE");
}

fn visible_range(count: usize, selected: usize, rows: usize) -> (usize, usize) {
    if count <= rows {
        return (0, count);
    }
    let selected = selected.min(count - 1);
    let start = selected.saturating_sub(rows / 2).min(count - rows);
    (start, start + rows)
}

#[allow(clippy::too_many_arguments)]
fn list_row(
    canvas: &mut Canvas,
    x: i32,
    y: i32,
    width: i32,
    selected: bool,
    left: &str,
    right: &str,
    accent_right: bool,
) {
    let right_fitted = Canvas::fit_text(right, width / 2 - 6, 1);
    let right_width = Canvas::text_width(&right_fitted, 1);
    let left_width = width - right_width - 16;
    if selected {
        canvas.fill_round_rect(x, y - 1, width, 13, 4, ACCENT);
        canvas.text_fit(x + 5, y + 2, left_width, left, 1, BLACK);
        if !right_fitted.is_empty() {
            canvas.text_right(x + width - 5, y + 2, &right_fitted, 1, BLACK);
        }
    } else {
        canvas.text_fit(x + 5, y + 2, left_width, left, 1, TEXT);
        if !right_fitted.is_empty() {
            canvas.text_right(
                x + width - 5,
                y + 2,
                &right_fitted,
                1,
                if accent_right { ACCENT_HI } else { DIM },
            );
        }
    }
}

fn short_date(epoch: u64) -> String {
    let date = format_date(epoch);
    if date.len() >= 10 {
        date[5..10].to_string()
    } else {
        date
    }
}

fn scroll_marker(canvas: &mut Canvas, count: usize, start: usize, rows: usize, x: i32) {
    if count <= rows {
        return;
    }
    let track_y = 40;
    let track_h = 104;
    canvas.fill_rect(x, track_y, 2, track_h, BORDER);
    let height = (rows * track_h as usize / count).max(8) as i32;
    let max_start = count - rows;
    let offset = (start * (track_h as usize - height as usize) / max_start.max(1)) as i32;
    canvas.fill_rect(x, track_y + offset, 2, height, ACCENT_HI);
}

fn advanced_presets(canvas: &mut Canvas, view: &View<'_>) {
    let group = view.presets.get(view.group_index);
    let group_name = group.map(PresetGroup::name).unwrap_or("PRESETS");
    canvas.fill_round_rect(8, 38, 100, 13, 4, ACCENT);
    canvas.text_center(8, 41, 100, group_name, 1, BLACK);
    canvas.text(116, 41, "G  NEXT GROUP", 1, MUTED);
    if !view.connected {
        canvas.text(10, 64, "CONNECT TO THE CAMERA", 1, REC_RED);
        canvas.text(10, 78, "Presets load from the camera.", 1, DIM);
        footer(canvas, "G GROUP  W WIFI  ESC BACK");
        return;
    }
    let presets: Vec<_> = group
        .map(|group| group.presets.iter().filter(|p| p.visible).collect())
        .unwrap_or_default();
    if presets.is_empty() {
        canvas.text(10, 64, "NO PRESETS REPORTED", 1, DIM);
        canvas.text(10, 78, "The camera may still be starting.", 1, MUTED);
        footer(canvas, "R REFRESH  G GROUP  ESC BACK");
        return;
    }
    let rows = 7;
    let (start, end) = visible_range(presets.len(), view.preset_index, rows);
    for (row, index) in (start..end).enumerate() {
        let preset = presets[index];
        let y = 56 + row as i32 * 13;
        let active = view.active_preset_id == Some(preset.id);
        list_row(
            canvas,
            8,
            y,
            300,
            index == view.preset_index,
            &preset.display_name(),
            if active { "ACTIVE" } else { "" },
            active,
        );
    }
    scroll_marker(canvas, presets.len(), start, rows, 311);
    footer(canvas, "UP/DN  ENTER LOAD  G GROUP  R REFRESH");
}

fn advanced_media(canvas: &mut Canvas, view: &View<'_>) {
    let header = if view.media_count > 0 {
        format!("{} FILES  NEWEST FIRST", view.media_count)
    } else {
        "NO MEDIA LIST YET".to_string()
    };
    canvas.text(8, 40, &header, 1, MUTED);
    canvas.text_right(312, 40, "R  REFRESH", 1, ACCENT_HI);
    if !view.connected {
        canvas.text(10, 64, "CONNECT TO THE CAMERA", 1, REC_RED);
        canvas.text(10, 78, "Media requires the camera Wi-Fi.", 1, DIM);
        footer(canvas, "W WIFI  R RETRY  ESC BACK");
        return;
    }
    if view.media.is_empty() {
        canvas.text(10, 64, "NO MEDIA FOUND", 1, DIM);
        canvas.text(10, 78, "Press R to read the camera card.", 1, MUTED);
        footer(canvas, "R REFRESH  ESC BACK");
        return;
    }
    let rows = 7;
    let (start, end) = visible_range(view.media.len(), view.media_index, rows);
    for (row, index) in (start..end).enumerate() {
        let item = &view.media[index];
        let y = 56 + row as i32 * 13;
        let left = format!("{}  {}", item.kind(), item.name);
        let right = format!("{}  {}", item.size_label(), short_date(item.created));
        list_row(
            canvas,
            8,
            y,
            300,
            index == view.media_index,
            &left,
            &right,
            false,
        );
    }
    scroll_marker(canvas, view.media.len(), start, rows, 311);
    footer(canvas, "UP/DN  ENTER DOWNLOAD  R REFRESH");
}

fn advanced_wifi(canvas: &mut Canvas, view: &View<'_>) {
    let current = view
        .wifi_status
        .current
        .clone()
        .unwrap_or_else(|| "not connected".into());
    let ip = view.wifi_status.ip.clone().unwrap_or_default();
    canvas.text_fit(
        8,
        39,
        WIDTH as i32 - 16,
        &format!("WI-FI: {current}  {ip}"),
        1,
        if view.wifi_status.current.is_some() {
            TEXT
        } else {
            DIM
        },
    );
    canvas.text_right(312, 39, "R SCAN", 1, ACCENT_HI);
    if view.networks.is_empty() {
        let message = view
            .wifi_status
            .error
            .as_deref()
            .unwrap_or("Press R to scan for networks");
        canvas.text_fit(10, 66, WIDTH as i32 - 20, message, 1, DIM);
        canvas.text(
            10,
            82,
            "The camera's AP is usually named GoPro ...",
            1,
            MUTED,
        );
        footer(canvas, "R SCAN  ENTER CONNECT  ESC BACK");
        return;
    }
    let rows = 6;
    let (start, end) = visible_range(view.networks.len(), view.wifi_index, rows);
    for (row, index) in (start..end).enumerate() {
        let network = &view.networks[index];
        let y = 52 + row as i32 * 15;
        let selected = index == view.wifi_index;
        let lock = if network.is_open() { " " } else { "*" };
        let mark = if network.gopro { "G " } else { "  " };
        let left = format!("{mark}{lock} {}", network.ssid);
        let right = if network.active {
            "CONNECTED".to_string()
        } else {
            format!("{}%", network.signal)
        };
        list_row(canvas, 8, y, 300, selected, &left, &right, network.active);
    }
    scroll_marker(canvas, view.networks.len(), start, rows, 311);
    footer(canvas, "UP/DN  ENTER CONNECT  R SCAN");
}

fn advanced_setup(canvas: &mut Canvas, view: &View<'_>) {
    let rows = 6;
    let (start, end) = visible_range(view.setup_rows.len(), view.setup_index, rows);
    for (row, index) in (start..end).enumerate() {
        let item = &view.setup_rows[index];
        let y = 40 + row as i32 * 18;
        let selected = index == view.setup_index;
        if selected {
            canvas.fill_round_rect(8, y - 2, 304, 16, 4, PANEL_HI);
            canvas.fill_rect(8, y - 2, 3, 16, ACCENT);
        }
        canvas.text(17, y, item.label, 1, if selected { TEXT } else { MUTED });
        let value = Canvas::fit_text(&item.value, WIDTH as i32 - 112, 1);
        canvas.text_right(304, y, &value, 1, if selected { ACCENT_HI } else { DIM });
    }
    scroll_marker(canvas, view.setup_rows.len(), start, rows, 311);
    footer(canvas, "UP/DN  ENTER EDIT  V UI MODE");
}

fn draw_dialog(canvas: &mut Canvas, dialog: &DialogView) {
    canvas.dim(0.55);
    let width = 288;
    let lines = dialog.lines.len().max(1) as i32;
    let input_h = if dialog.input.is_some() { 24 } else { 0 };
    let height = 26 + lines * 11 + input_h + 18;
    let x = (WIDTH as i32 - width) / 2;
    let y = (HEIGHT as i32 - height) / 2;
    canvas.fill_round_rect(x, y, width, height, 8, PANEL);
    canvas.rect(x, y, width, height, BORDER);
    canvas.fill_rect(x, y, 3, height, ACCENT);
    canvas.text(x + 12, y + 8, &dialog.title, 1, ACCENT_HI);
    for (index, line) in dialog.lines.iter().enumerate() {
        canvas.text_fit(
            x + 12,
            y + 23 + index as i32 * 11,
            width - 24,
            line,
            1,
            TEXT,
        );
    }
    let mut input_y = y + 23 + lines * 11;
    if let Some(input) = &dialog.input {
        canvas.fill_round_rect(x + 12, input_y, width - 24, 19, 4, BG_DEEP);
        canvas.rect(x + 12, input_y, width - 24, 19, BORDER);
        let shown = if dialog.mask {
            "*".repeat(input.chars().count())
        } else {
            input.clone()
        };
        let shown = Canvas::fit_text(&format!("{shown}_"), width - 38, 1);
        canvas.text(x + 18, input_y + 6, &shown, 1, TEXT);
        input_y += 24;
    }
    canvas.text(
        x + 12,
        input_y + 5,
        &Canvas::fit_text(&dialog.hint, width - 24, 1),
        1,
        DIM,
    );
}

fn draw_download(canvas: &mut Canvas, download: &DownloadView) {
    canvas.dim(0.6);
    let width = 288;
    let height = 92;
    let x = (WIDTH as i32 - width) / 2;
    let y = (HEIGHT as i32 - height) / 2;
    canvas.fill_round_rect(x, y, width, height, 8, PANEL);
    canvas.rect(x, y, width, height, BORDER);
    canvas.text(x + 12, y + 9, "DOWNLOADING", 1, ACCENT_HI);
    canvas.text_fit(x + 12, y + 24, width - 24, &download.name, 1, TEXT);
    let fraction = download
        .total
        .map(|total| {
            if total == 0 {
                0.0
            } else {
                (download.done as f32 / total as f32).clamp(0.0, 1.0)
            }
        })
        .unwrap_or(0.0);
    let bar_x = x + 12;
    let bar_y = y + 44;
    let bar_w = width - 24;
    canvas.fill_round_rect(bar_x, bar_y, bar_w, 8, 3, BG_DEEP);
    canvas.fill_round_rect(
        bar_x,
        bar_y,
        ((bar_w as f32) * fraction) as i32,
        8,
        3,
        ACCENT,
    );
    let amount = match download.total {
        Some(total) => format!("{} / {}", format_size(download.done), format_size(total)),
        None => format_size(download.done),
    };
    canvas.text(bar_x, y + 58, &amount, 1, TEXT);
    canvas.text_right(x + width - 12, y + 58, "ESC  CANCEL", 1, DIM);
    canvas.text(
        x + 12,
        y + 76,
        "Keep the camera awake until it finishes.",
        1,
        MUTED,
    );
}

fn draw_preview(canvas: &mut Canvas, view: &View<'_>, status: &str) {
    canvas.clear(BLACK);
    if let Some(frame) = view.preview_frame {
        if frame.len() >= WIDTH * HEIGHT * 2 {
            for (index, pixel) in frame.chunks_exact(2).take(WIDTH * HEIGHT).enumerate() {
                canvas.pixels[index] = u16::from_le_bytes([pixel[0], pixel[1]]);
            }
        }
    } else {
        canvas.text_center(0, 72, WIDTH as i32, "WAITING FOR PREVIEW...", 1, DIM);
    }
    for y in 0..16 {
        for x in 0..WIDTH as i32 {
            canvas.blend_pixel(x, y, BLACK, 0.55);
        }
    }
    for y in HEIGHT as i32 - 16..HEIGHT as i32 {
        for x in 0..WIDTH as i32 {
            canvas.blend_pixel(x, y, BLACK, 0.55);
        }
    }
    canvas.text(7, 4, "PREVIEW", 1, REC_RED);
    canvas.text_center(55, 4, 200, status, 1, TEXT);
    canvas.text_right(WIDTH as i32 - 7, 4, "ESC STOP", 1, ACCENT_HI);
    canvas.text(7, HEIGHT as i32 - 11, "LIVE VIEWFINDER", 1, DIM);
    if view.preview_frame.is_none() {
        canvas.text_right(
            WIDTH as i32 - 7,
            HEIGHT as i32 - 11,
            "NO FRAMES YET",
            1,
            AMBER,
        );
    }
}

fn draw_ble_pairing(canvas: &mut Canvas, view: &View<'_>) {
    canvas.dim(0.7);
    canvas.fill_round_rect(6, 5, 308, 160, 8, PANEL);
    canvas.rect(6, 5, 308, 160, BORDER);
    canvas.fill_rect(6, 5, 3, 160, ACCENT);
    canvas.text(16, 11, "PAIR CAMERA OVER BLE", 1, ACCENT_HI);
    canvas.hline(14, 22, 292, BORDER);
    canvas.text(16, 28, "On camera: Preferences > Connections", 1, TEXT);
    canvas.text(16, 39, "> Connect Device > GoPro Quik App", 1, TEXT);
    canvas.text(16, 50, "Leave it on that screen, then press P.", 1, DIM);

    if !view.ble_available {
        let error = view
            .ble_error
            .as_deref()
            .unwrap_or("Bluetooth is unavailable");
        canvas.text_fit(16, 68, 288, error, 1, REC_RED);
    } else if view.ble_scanning {
        canvas.text(16, 68, "Scanning for GoPro cameras...", 1, AMBER);
    } else if view.ble_devices.is_empty() {
        canvas.text(16, 68, "No GoPro found. Press R to rescan.", 1, DIM);
    } else {
        let rows = 4;
        let start = view.ble_index.saturating_sub(rows - 1);
        let end = (start + rows).min(view.ble_devices.len());
        for (row, index) in (start..end).enumerate() {
            let device = &view.ble_devices[index];
            let y = 66 + row as i32 * 15;
            let selected = index == view.ble_index;
            if selected {
                canvas.fill_round_rect(12, y - 1, 296, 14, 4, ACCENT);
            }
            let tag = if device.pairing {
                "PAIRING"
            } else if device.paired {
                "PAIRED"
            } else {
                "PAIR FIRST"
            };
            let name = Canvas::fit_text(&device.name, 176, 1);
            canvas.text(18, y + 2, &name, 1, if selected { BLACK } else { TEXT });
            canvas.text_right(
                302,
                y + 2,
                &format!("{tag} {}dB", device.rssi.unwrap_or(0)),
                1,
                if selected { BLACK } else { DIM },
            );
        }
    }

    canvas.text(16, 136, "R RESCAN   P PAIR   C CONNECT", 1, ACCENT_HI);
    canvas.text(16, 148, "W WI-FI INSTEAD   ESC SKIP", 1, DIM);
}

fn draw_help(canvas: &mut Canvas) {
    canvas.dim(0.75);
    canvas.fill_round_rect(6, 5, 308, 160, 8, PANEL);
    canvas.rect(6, 5, 308, 160, BORDER);
    canvas.fill_rect(6, 5, 3, 160, ACCENT);
    canvas.text(16, 12, "ZEROGOPRO KEYS", 1, ACCENT_HI);
    canvas.hline(14, 23, 292, BORDER);

    let left = [
        ("SPACE", "shutter"),
        ("1 2 3", "mode"),
        ("L", "locate"),
        ("R", "refresh"),
        ("UP/DN", "select"),
        ("LF/RT", "value"),
        ("ENTER", "open"),
    ];
    let right = [
        ("TAB", "next page"),
        ("F", "preview"),
        ("B", "BLE pair"),
        ("U", "USB camera"),
        ("W", "wi-fi"),
        ("G", "group"),
        ("H", "close help"),
        ("ESC", "back/exit"),
    ];
    for (index, (key, action)) in left.iter().enumerate() {
        let y = 32 + index as i32 * 16;
        canvas.text(16, y, key, 1, AMBER);
        canvas.text(62, y, action, 1, TEXT);
    }
    for (index, (key, action)) in right.iter().enumerate() {
        let y = 32 + index as i32 * 16;
        canvas.text(166, y, key, 1, AMBER);
        canvas.text(212, y, action, 1, TEXT);
    }
    canvas.text(16, 148, "Hold ESC on LIVE to exit.", 1, DIM);
}

fn draw_exit(canvas: &mut Canvas, progress: f32) {
    canvas.dim(0.6);
    let width = 236;
    let height = 54;
    let x = (WIDTH as i32 - width) / 2;
    let y = (HEIGHT as i32 - height) / 2;
    canvas.fill_round_rect(x, y, width, height, 8, PANEL);
    canvas.rect(x, y, width, height, BORDER);
    canvas.text_center(x, y + 10, width, "HOLD ESC TO EXIT", 1, TEXT);
    let bar_x = x + 16;
    let bar_y = y + 30;
    let bar_w = width - 32;
    canvas.fill_round_rect(bar_x, bar_y, bar_w, 7, 3, BG_DEEP);
    canvas.fill_round_rect(
        bar_x,
        bar_y,
        ((bar_w as f32) * progress.clamp(0.0, 1.0)) as i32,
        7,
        3,
        ACCENT,
    );
    canvas.text(bar_x, y + 41, "Keep holding...", 1, DIM);
}

fn draw_toast(canvas: &mut Canvas, text: &str) {
    let width = (Canvas::text_width(text, 1) + 18).min(WIDTH as i32);
    let x = (WIDTH as i32 - width) / 2;
    let y = HEIGHT as i32 - 17;
    canvas.fill_round_rect(x, y, width, 15, 5, BG_DEEP);
    canvas.rect(x, y, width, 15, ACCENT);
    canvas.text_fit(x + 9, y + 4, width - 18, text, 1, TEXT);
}

fn draw_persist_note(canvas: &mut Canvas, text: &str) {
    canvas.text_fit(8, 149, WIDTH as i32 - 16, text, 1, MUTED);
}

#[allow(clippy::too_many_arguments)]
pub fn demo_view<'a>(
    ui_mode: UiMode,
    page: Page,
    camera: &'a CameraState,
    presets: &'a [PresetGroup],
    media: &'a [MediaItem],
    networks: &'a [WifiNetwork],
    wifi_status: &'a WifiStatus,
    setup_rows: &'a [SetupRow],
) -> View<'a> {
    View {
        connected: true,
        connecting: false,
        link: "BLE".into(),
        ble_available: true,
        ble_scanning: false,
        ble_devices: &[],
        ble_index: 0,
        ble_error: None,
        show_ble: false,
        preview_status: None,
        preview_frame: None,
        status_line: "10.5.5.9:8080".into(),
        camera_name: "HERO12 Black".into(),
        firmware: "v2.30".into(),
        ui_mode,
        page,
        camera: Some(camera),
        mode_label: camera.mode_label().into(),
        preset_label: "Standard".into(),
        primary: camera.primary_action(),
        battery: camera.battery_percent_or_bars(),
        device_battery: Some(82),
        device_charging: true,
        wifi_bars: camera.wifi_bars,
        card_line: camera.card_line(),
        detail_line: camera.resolution_label(),
        presets,
        group_index: 0,
        preset_index: 0,
        active_preset_id: camera.preset_id,
        media,
        media_index: 0,
        media_count: media.len(),
        networks,
        wifi_index: 0,
        wifi_status,
        setup_rows,
        setup_index: 0,
        toast: None,
        busy: None,
        download: None,
        dialog: None,
        help: false,
        exit_progress: None,
        persist_note: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{CameraState, MediaItem, Presets, WifiNetwork, WifiStatus};
    use serde_json::json;

    fn state() -> CameraState {
        CameraState::parse(&json!({
            "status": {"70": 87, "96": 1000, "97": 65536, "10": 1, "13": 3725,
                       "35": 3600, "54": 8388608, "56": 3, "38": 10, "39": 20},
            "settings": {"2": 9, "3": 5}
        }))
    }

    fn presets() -> Presets {
        Presets::parse(&json!({
            "presetGroupArray": [
                {"id": 1000, "presetArray": [
                    {"id": 65536, "titleId": 1, "isVisible": 1},
                    {"id": 131072, "titleId": 18, "titleNumber": 1, "customName": "Vlog", "isVisible": 1}
                ]}
            ]
        }))
    }

    fn media() -> Vec<MediaItem> {
        vec![MediaItem {
            dir: "100GOPRO".into(),
            name: "GOPR0042.MP4".into(),
            size: 12_345_678,
            created: 1_700_000_000,
            grouped: false,
            group_count: 0,
        }]
    }

    fn wifi_status() -> WifiStatus {
        WifiStatus {
            available: true,
            device: "wlan0".into(),
            current: Some("GoPro 1234".into()),
            ip: Some("10.5.5.2".into()),
            error: None,
        }
    }

    fn networks() -> Vec<WifiNetwork> {
        vec![WifiNetwork {
            ssid: "GoPro 1234".into(),
            signal: 81,
            security: "WPA2".into(),
            active: true,
            gopro: true,
        }]
    }

    #[test]
    fn truncates_text() {
        assert_eq!(Canvas::fit_text("abcdef", 48, 1), "abcdef");
        assert_eq!(Canvas::fit_text("abcdef", 32, 1), "ab..");
        assert_eq!(Canvas::fit_text("abcdef", 16, 1), "ab");
        assert_eq!(Canvas::text_width("ABC", 2), 48);
    }

    #[test]
    fn draws_all_pages_without_panics() {
        let state = state();
        let presets = presets().groups;
        let media = media();
        let networks = networks();
        let wifi_status = wifi_status();
        let rows = vec![
            SetupRow {
                label: "CAMERA URL",
                value: "http://10.5.5.9:8080".into(),
            },
            SetupRow {
                label: "INTERFACE",
                value: "BASIC".into(),
            },
        ];
        for page in Page::ALL {
            let view = demo_view(
                UiMode::Advanced,
                page,
                &state,
                &presets,
                &media,
                &networks,
                &wifi_status,
                &rows,
            );
            let canvas = render(&view);
            let colored = canvas.pixels.iter().filter(|p| **p != BG).count();
            assert!(colored > 1000, "page {:?} rendered too little", page);
            let path = std::env::temp_dir().join(format!(
                "zerogopro-{}-{:?}.png",
                std::process::id(),
                page
            ));
            canvas.save_png(&path).unwrap();
            assert!(std::fs::metadata(&path).unwrap().len() > 1000);
            let _ = std::fs::remove_file(path);
        }
        let basic = demo_view(
            UiMode::Basic,
            Page::Live,
            &state,
            &presets,
            &media,
            &networks,
            &wifi_status,
            &rows,
        );
        let canvas = render(&basic);
        assert!(canvas.pixels.iter().filter(|p| **p != BG).count() > 1000);
    }

    #[test]
    fn draws_pairing_and_preview_overlays() {
        let state = state();
        let presets = presets().groups;
        let media = media();
        let networks = networks();
        let wifi_status = wifi_status();
        let rows = vec![SetupRow {
            label: "BLE CAMERA",
            value: "GoPro 1234".into(),
        }];
        let mut view = demo_view(
            UiMode::Advanced,
            Page::Live,
            &state,
            &presets,
            &media,
            &networks,
            &wifi_status,
            &rows,
        );
        view.show_ble = true;
        let canvas = render(&view);
        assert!(canvas.pixels.iter().filter(|p| **p != BG).count() > 1000);

        view.show_ble = false;
        let frame: Vec<u8> = (0..WIDTH * HEIGHT * 2).map(|i| (i % 251) as u8).collect();
        view.preview_status = Some("BLE+WIFI · LIVE".into());
        view.preview_frame = Some(&frame);
        let canvas = render(&view);
        assert!(canvas.pixels.iter().any(|p| *p != BLACK));
    }

    #[test]
    fn fits_long_ssid() {
        let fitted = Canvas::fit_text(
            "A very long network name that will not fit on screen",
            200,
            1,
        );
        assert!(fitted.ends_with(".."));
        assert!(Canvas::text_width(&fitted, 1) <= 200);
    }
}
