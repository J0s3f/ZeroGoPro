// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright © 2026 Josef H.B. Schneider <git@netpage.dk>
//! End-to-end API client test against a tiny in-process GoPro mock.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

use zerogopro::api::GoProClient;
use zerogopro::model::{MediaItem, GROUP_VIDEO};

fn respond(stream: &mut TcpStream, body: &[u8], content_type: &str) {
    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes()).unwrap();
    stream.write_all(body).unwrap();
    stream.flush().unwrap();
}

#[test]
fn talks_to_a_mock_camera() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let stop = Arc::new(AtomicBool::new(false));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let stop2 = stop.clone();
    let seen2 = seen.clone();

    let server = thread::spawn(move || {
        while !stop2.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut path = String::new();
                    reader.read_line(&mut path).unwrap();
                    let mut line = String::new();
                    loop {
                        line.clear();
                        reader.read_line(&mut line).unwrap();
                        if line == "\r\n" || line.is_empty() {
                            break;
                        }
                    }
                    let path = path.split_whitespace().nth(1).unwrap_or("/").to_string();
                    seen2.lock().unwrap().push(path.clone());
                    match path.as_str() {
                        "/gopro/camera/state" => respond(
                            &mut stream,
                            br#"{"status":{"70":66,"96":1000,"97":65536,"10":0,"35":3600},"settings":{"2":9,"3":5}}"#,
                            "application/json",
                        ),
                        "/gopro/camera/presets/get?include-hidden=0" => respond(
                            &mut stream,
                            br#"{"presetGroupArray":[{"id":1000,"presetArray":[{"id":65536,"titleId":1,"isVisible":1}]}]}"#,
                            "application/json",
                        ),
                        "/gopro/media/list" => respond(
                            &mut stream,
                            br#"{"id":"1","media":[{"d":"100GOPRO","fs":[{"n":"GOPR0001.MP4","s":"4096","cre":"1700000000"}]}]}"#,
                            "application/json",
                        ),
                        "/gopro/camera/shutter/start" => {
                            respond(&mut stream, br#"{"status":"success"}"#, "application/json")
                        }
                        "/videos/DCIM/100GOPRO/GOPR0001.MP4" => {
                            respond(&mut stream, &vec![0x5a; 4096], "video/mp4")
                        }
                        _ => respond(&mut stream, br#"{"error":404}"#, "application/json"),
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    let client = GoProClient::new(&format!("http://127.0.0.1:{port}")).unwrap();
    let state = client.state().unwrap();
    assert_eq!(state.battery_percent, Some(66));
    assert_eq!(state.group, GROUP_VIDEO);
    assert_eq!(
        state.primary_action(),
        zerogopro::model::PrimaryAction::StartRecording
    );

    let presets = client.presets().unwrap();
    assert_eq!(presets.groups.len(), 1);
    assert_eq!(
        presets.preset_name(1000, Some(65536)).as_deref(),
        Some("Standard")
    );

    let media = client.media_list().unwrap();
    assert_eq!(media.items.len(), 1);
    client.shutter_start().unwrap();

    let item = MediaItem {
        dir: "100GOPRO".into(),
        name: "GOPR0001.MP4".into(),
        size: 4096,
        created: 1_700_000_000,
        grouped: false,
        group_count: 0,
    };
    let mut bytes = Vec::new();
    let cancel = AtomicBool::new(false);
    let written = client
        .download_to(&item, &mut bytes, &cancel, |_, _| {})
        .unwrap();
    assert_eq!(written, 4096);
    assert_eq!(bytes.len(), 4096);
    assert!(bytes.iter().all(|byte| *byte == 0x5a));

    stop.store(true, Ordering::Relaxed);
    let _ = TcpStream::connect(("127.0.0.1", port));
    server.join().unwrap();

    let seen = seen.lock().unwrap();
    assert!(seen.iter().any(|path| path.contains("shutter/start")));
    assert!(seen.iter().any(|path| path.contains("videos/DCIM")));
}
