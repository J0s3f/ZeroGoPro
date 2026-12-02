// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright © 2026 Josef H.B. Schneider <git@netpage.dk>
//! Find a GoPro HTTP API already reachable on the current LAN.
//!
//! This is the "keep the main Wi-Fi connected" path: the camera is in station
//! mode on the same network, so no NetworkManager switch is needed.

use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::api::GoProClient;

pub fn discover() -> Option<String> {
    let subnets = local_subnets();
    for (prefix, self_host) in subnets {
        if let Some(url) = scan_subnet(prefix, self_host) {
            return Some(url);
        }
    }
    None
}

fn local_subnets() -> Vec<([u8; 3], u8)> {
    let Ok(output) = Command::new("ip")
        .args(["-4", "-o", "addr", "show"])
        .output()
    else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut out = Vec::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let Some(addr) = fields
            .iter()
            .position(|f| *f == "inet")
            .and_then(|i| fields.get(i + 1))
        else {
            continue;
        };
        let Some((ip, prefix)) = addr.split_once('/') else {
            continue;
        };
        if prefix != "24" {
            continue;
        }
        let octets: Vec<u8> = match ip
            .split('.')
            .map(|part| part.parse::<u8>())
            .collect::<Result<Vec<_>, _>>()
        {
            Ok(parts) if parts.len() == 4 => parts,
            _ => continue,
        };
        if octets[0] == 127 {
            continue;
        }
        out.push(([octets[0], octets[1], octets[2]], octets[3]));
    }
    out
}

fn scan_subnet(prefix: [u8; 3], self_host: u8) -> Option<String> {
    let results = Arc::new(Mutex::new(Vec::<String>::new()));
    let mut workers = Vec::new();
    let chunk = 16u8;
    let mut start = 1u8;
    while start < 255 {
        let end = start.saturating_add(chunk - 1).min(254);
        let results = results.clone();
        workers.push(std::thread::spawn(move || {
            for host in start..=end {
                if host == self_host {
                    continue;
                }
                let ip = Ipv4Addr::new(prefix[0], prefix[1], prefix[2], host);
                let socket = SocketAddr::from((ip, 8080));
                let Ok(stream) = TcpStream::connect_timeout(&socket, Duration::from_millis(120))
                else {
                    continue;
                };
                drop(stream);
                let url = format!("http://{ip}:8080");
                if let Ok(client) = GoProClient::new(&url) {
                    let client = client.with_timeouts(
                        Duration::from_millis(250),
                        Duration::from_millis(700),
                        Duration::from_secs(2),
                    );
                    if client.ping().is_ok() {
                        if let Ok(mut found) = results.lock() {
                            found.push(url);
                        }
                    }
                }
            }
        }));
        start = end.saturating_add(1);
    }
    for worker in workers {
        let _ = worker.join();
    }
    let found = results.lock().ok()?.clone();
    found.into_iter().next()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subnet_scan_does_not_panic() {
        let _ = local_subnets();
    }
}
