// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright © 2026 Josef H.B. Schneider <git@netpage.dk>
//! evdev keyboard input, including the Cardputer Zero TCA8418 map.
//!
//! Reads the actual `/dev/input/eventN` device. No terminal, no libinput, no
//! desktop session required — APPLaunch starts GUI apps without a TTY.

use std::fs::{self, File};
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use crate::keymap::{is_modifier, is_shift, map_key, Key, KeyEvent};

const EV_KEY: u16 = 1;
const KEY_MAX: u16 = 0x2ff;
const KEY_A: u16 = 30;
const KEY_Z: u16 = 44;

#[repr(C)]
#[derive(Clone, Copy)]
struct InputEvent {
    time: libc::timeval,
    type_: u16,
    code: u16,
    value: i32,
}

pub struct Keyboard {
    file: File,
    name: String,
    path: PathBuf,
    cardputer: bool,
    shift: bool,
    buffer: Vec<u8>,
    pending: usize,
}

impl Keyboard {
    pub fn open(path: Option<&Path>) -> Result<Self, String> {
        let (path, file, name) = match path {
            Some(path) => {
                let file = open_nonblocking(path)?;
                let name = device_name(&file).unwrap_or_else(|| path.display().to_string());
                (path.to_path_buf(), file, name)
            }
            None => find_keyboard()?,
        };
        let cardputer = name.to_ascii_lowercase().contains("tca8418");
        Ok(Self {
            file,
            name,
            path,
            cardputer,
            shift: false,
            buffer: vec![0u8; std::mem::size_of::<InputEvent>() * 64],
            pending: 0,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn is_cardputer(&self) -> bool {
        self.cardputer
    }

    /// Drain all currently available events. Non-blocking.
    pub fn poll(&mut self) -> Vec<KeyEvent> {
        let mut out = Vec::new();
        loop {
            match self.file.read(&mut self.buffer) {
                Ok(0) => break,
                Ok(n) => self.pending = n,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
            let event_size = std::mem::size_of::<InputEvent>();
            let mut offset = 0;
            while offset + event_size <= self.pending {
                let event = unsafe {
                    std::ptr::read_unaligned(self.buffer.as_ptr().add(offset) as *const InputEvent)
                };
                offset += event_size;
                if event.type_ != EV_KEY {
                    continue;
                }
                if is_shift(event.code) {
                    self.shift = event.value != 0;
                    continue;
                }
                if is_modifier(event.code) {
                    continue;
                }
                let Some(key) = map_key(event.code, self.shift, self.cardputer) else {
                    continue;
                };
                if event.value == 0 {
                    out.push(KeyEvent {
                        key,
                        pressed: false,
                        repeat: false,
                    });
                } else {
                    out.push(KeyEvent {
                        key,
                        pressed: true,
                        repeat: event.value == 2,
                    });
                }
            }
            self.pending = 0;
        }
        out
    }

    /// Convenience for tests and small tools.
    pub fn read_pressed(&mut self) -> Vec<Key> {
        self.poll()
            .into_iter()
            .filter(|event| event.pressed && !event.repeat)
            .map(|event| event.key)
            .collect()
    }
}

fn open_nonblocking(path: &Path) -> Result<File, String> {
    // Open read-only + nonblocking. We do not grab the device: the launcher
    // has no console, and grabbing would hide keys from other components.
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .map_err(|e| format!("open {}: {e}", path.display()))?;
    Ok(file)
}

fn find_keyboard() -> Result<(PathBuf, File, String), String> {
    // Cardputer Zero path first; then by-path/by-id names; then every event
    // node. Opening all of them is harmless (read-only), and the name/keymap
    // check avoids picking up the IR receiver or the HDMI CEC device.
    let preferred = Path::new("/dev/input/by-path/platform-3f804000.i2c-event");
    let mut candidates: Vec<PathBuf> = Vec::new();
    if preferred.exists() {
        candidates.push(preferred.to_path_buf());
    }
    for directory in ["/dev/input/by-path", "/dev/input/by-id"] {
        if let Ok(entries) = fs::read_dir(directory) {
            let mut paths: Vec<_> = entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.to_string_lossy().contains("event"))
                .collect();
            paths.sort();
            candidates.extend(paths);
        }
    }
    if let Ok(entries) = fs::read_dir("/dev/input") {
        let mut paths: Vec<_> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .map(|name| name.to_string_lossy().starts_with("event"))
                    .unwrap_or(false)
            })
            .collect();
        paths.sort();
        candidates.extend(paths);
    }
    candidates.dedup();

    let mut first_keyboard: Option<(PathBuf, File, String)> = None;
    for path in candidates {
        let Ok(file) = open_nonblocking(&path) else {
            continue;
        };
        let name = device_name(&file).unwrap_or_else(|| path.display().to_string());
        if name.to_ascii_lowercase().contains("tca8418") {
            return Ok((path, file, name));
        }
        if is_keyboard(&file) && first_keyboard.is_none() {
            first_keyboard = Some((path, file, name));
        }
    }
    first_keyboard.ok_or_else(|| "no keyboard found under /dev/input".to_string())
}

fn device_name(file: &File) -> Option<String> {
    let mut buffer = [0u8; 256];
    let request = ioc_read(b'E', 0x06, buffer.len()) as libc::c_ulong;
    let result = unsafe {
        libc::ioctl(
            std::os::unix::io::AsRawFd::as_raw_fd(file),
            request,
            buffer.as_mut_ptr(),
        )
    };
    if result < 0 {
        return None;
    }
    let end = buffer
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(buffer.len());
    Some(String::from_utf8_lossy(&buffer[..end]).trim().to_string())
}

fn is_keyboard(file: &File) -> bool {
    let fd = std::os::unix::io::AsRawFd::as_raw_fd(file);
    let mut event_bits = [0u8; (libc::EV_MAX as usize / 8) + 1];
    let request = ioc_read(b'E', 0x20, event_bits.len()) as libc::c_ulong;
    if unsafe { libc::ioctl(fd, request, event_bits.as_mut_ptr()) } < 0 {
        return false;
    }
    if event_bits[(EV_KEY / 8) as usize] & (1 << (EV_KEY % 8)) == 0 {
        return false;
    }
    let mut key_bits = [0u8; ((KEY_MAX + 1) as usize / 8) + 1];
    let request = ioc_read(b'E', 0x20 + EV_KEY as u8, key_bits.len()) as libc::c_ulong;
    if unsafe { libc::ioctl(fd, request, key_bits.as_mut_ptr()) } < 0 {
        return false;
    }
    let has = |code: u16| key_bits[(code / 8) as usize] & (1 << (code % 8)) != 0;
    let mut count = 0;
    for code in KEY_A..=KEY_Z {
        if has(code) {
            count += 1;
        }
    }
    for code in 2..=11 {
        if has(code) {
            count += 1;
        }
    }
    count > 10
}

fn ioc_read(kind: u8, number: u8, size: usize) -> u32 {
    const IOC_READ: u32 = 2;
    (IOC_READ << 30) | ((size as u32) << 16) | ((kind as u32) << 8) | number as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ioctl_numbers_match_linux() {
        // EVIOCGNAME(256) == 0x81004506 and EVIOCGBIT(0, 4) == 0x80044520
        assert_eq!(ioc_read(b'E', 0x06, 256), 0x8100_4506);
        assert_eq!(ioc_read(b'E', 0x20, 4), 0x8004_4520);
    }

    #[test]
    fn scans_do_not_panic_without_devices() {
        // The exact result depends on the host, but it must never panic.
        let _ = find_keyboard();
    }
}
