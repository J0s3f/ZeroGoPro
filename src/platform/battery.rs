// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright © 2026 Josef H.B. Schneider <git@netpage.dk>
//! Cardputer Zero battery fuel gauge (bq27220 on i2c).

use std::fs;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Battery {
    pub percent: u8,
    pub charging: bool,
    pub voltage_mv: Option<u32>,
}

pub fn read() -> Option<Battery> {
    let entries = fs::read_dir("/sys/class/power_supply").ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        let kind = fs::read_to_string(path.join("type")).unwrap_or_default();
        if kind.trim() != "Battery" {
            continue;
        }
        let capacity = fs::read_to_string(path.join("capacity")).ok()?;
        let percent = capacity.trim().parse::<u8>().ok()?;
        let status = fs::read_to_string(path.join("status")).unwrap_or_default();
        let voltage_mv = fs::read_to_string(path.join("voltage_now"))
            .ok()
            .and_then(|value| value.trim().parse::<u64>().ok())
            .map(|microvolts| (microvolts / 1000) as u32);
        return Some(Battery {
            percent: percent.min(100),
            charging: status.trim().eq_ignore_ascii_case("Charging")
                || status.trim().eq_ignore_ascii_case("Full"),
            voltage_mv,
        });
    }
    None
}
