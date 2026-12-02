// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright © 2026 Josef H.B. Schneider <git@netpage.dk>
//! USB GoPro detection.
//!
//! A wired HERO9+ camera exposes an NCM Ethernet interface. The camera takes
//! `172.2X.1XX.51` and the host gets `...2` on the same subnet, so the camera
//! can be found from the interface address without mDNS: probe the `.51`
//! address of every non-Wi-Fi IPv4 subnet.

use std::process::Command;

use crate::api::GoProClient;

pub fn detect() -> Option<String> {
    let output = Command::new("ip")
        .args(["-4", "-o", "addr", "show"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    for candidate in candidates(&text) {
        if let Ok(client) = GoProClient::new(&candidate) {
            let client = client.with_timeouts(
                std::time::Duration::from_millis(350),
                std::time::Duration::from_millis(700),
                std::time::Duration::from_secs(2),
            );
            if client.ping().is_ok() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Candidate camera URLs from `ip -4 -o addr` output. Only non-Wi-Fi
/// interfaces on a USB-style subnet are considered.
pub fn candidates(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 4 {
            continue;
        }
        let iface = fields[1].trim_end_matches(':');
        if iface == "lo" || iface.starts_with("wl") {
            continue;
        }
        let Some(addr) = fields
            .iter()
            .position(|f| *f == "inet")
            .and_then(|i| fields.get(i + 1))
        else {
            continue;
        };
        let Some((ip, _prefix)) = addr.split_once('/') else {
            continue;
        };
        let octets: Vec<u8> = match ip
            .split('.')
            .map(|part| part.parse::<u8>())
            .collect::<Result<Vec<_>, _>>()
        {
            Ok(parts) if parts.len() == 4 => parts,
            _ => continue,
        };
        let usb_style = iface.starts_with("enx")
            || iface.starts_with("usb")
            || (octets[0] == 172 && (16..=31).contains(&octets[1]));
        if !usb_style {
            continue;
        }
        for host in [51u8, 1u8] {
            let candidate = format!(
                "http://{}.{}.{}.{}:8080",
                octets[0], octets[1], octets[2], host
            );
            if !out.contains(&candidate) {
                out.push(candidate);
            }
        }
    }
    out
}

/// GoPro USB NCM address derived from the last three serial digits.
pub fn url_for_serial(serial: &str) -> Option<String> {
    let digits: String = serial
        .chars()
        .rev()
        .take(3)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    if digits.len() != 3 || !digits.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let bytes = digits.as_bytes();
    Some(format!(
        "http://172.2{}.1{}{}.51:8080",
        bytes[0] as char, bytes[1] as char, bytes[2] as char
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serial_maps_to_usb_subnet() {
        assert_eq!(
            url_for_serial("C0000000000123").as_deref(),
            Some("http://172.21.123.51:8080")
        );
        assert_eq!(url_for_serial("no-digits"), None);
    }

    #[test]
    fn finds_usb_camera_candidates_only() {
        let ip = "2: wlan0    inet 192.168.1.20/24 brd 192.168.1.255 scope global dynamic\n\
                  3: enx001122334455    inet 172.21.123.2/24 brd 172.21.123.255 scope global\n\
                  4: eth0    inet 192.168.1.21/24 brd 192.168.1.255 scope global\n";
        let candidates = candidates(ip);
        assert_eq!(
            candidates,
            vec![
                "http://172.21.123.51:8080".to_string(),
                "http://172.21.123.1:8080".to_string()
            ]
        );
    }
}
