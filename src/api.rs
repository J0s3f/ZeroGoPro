// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright © 2026 Josef H.B. Schneider <git@netpage.dk>
//! GoPro HTTP API client.
//!
//! Uses the Open GoPro HTTP API (`/gopro/...`) on modern cameras and falls back
//! to the legacy `/gp/gpControl/...` endpoints for state and shutter, so a
//! HERO8 that never got the modern API still responds.

use std::io::Write;
use std::path::Path;
use std::sync::atomic::AtomicBool;

use serde_json::Value;

use crate::http::{HttpClient, HttpError};
use crate::model::{CameraInfo, CameraState, MediaItem, MediaList, Presets};

#[derive(Debug, Clone)]
pub struct GoProClient {
    http: HttpClient,
}

impl GoProClient {
    pub fn new(base_url: &str) -> Result<Self, HttpError> {
        Ok(Self {
            http: HttpClient::new(base_url)?,
        })
    }

    pub fn with_timeouts(
        mut self,
        connect: std::time::Duration,
        read: std::time::Duration,
        download: std::time::Duration,
    ) -> Self {
        self.http = self.http.with_timeouts(connect, read, download);
        self
    }

    pub fn base_url(&self) -> String {
        self.http.base()
    }

    pub fn same_endpoint(&self, candidate: &str) -> bool {
        self.http.same_endpoint(candidate)
    }

    pub fn state(&self) -> Result<CameraState, HttpError> {
        match self.http.get_json("/gopro/camera/state") {
            Ok(value) => Ok(CameraState::parse(&value)),
            Err(error) if is_missing_endpoint(&error) => {
                let value = self.http.get_json("/gp/gpControl/status")?;
                Ok(CameraState::parse(&value))
            }
            Err(error) => Err(error),
        }
    }

    pub fn info(&self) -> Result<CameraInfo, HttpError> {
        Ok(CameraInfo::parse(
            &self.http.get_json("/gopro/camera/info")?,
        ))
    }

    pub fn presets(&self) -> Result<Presets, HttpError> {
        // `include-hidden` is only understood by HERO13 and newer. Cameras
        // that reject the query still serve the same object without it.
        let value = self
            .http
            .get_json("/gopro/camera/presets/get?include-hidden=0")
            .or_else(|_| self.http.get_json("/gopro/camera/presets/get"))?;
        Ok(Presets::parse(&value))
    }

    pub fn media_list(&self) -> Result<MediaList, HttpError> {
        Ok(MediaList::parse(&self.http.get_json("/gopro/media/list")?))
    }

    pub fn shutter_start(&self) -> Result<(), HttpError> {
        self.command("/gopro/camera/shutter/start")
            .or_else(|error| {
                if is_missing_endpoint(&error) {
                    self.command("/gp/gpControl/command/shutter?p=1")
                } else {
                    Err(error)
                }
            })
    }

    pub fn shutter_stop(&self) -> Result<(), HttpError> {
        // HERO13 answers the modern stop endpoint with 200 but can keep
        // recording when the take was started over BLE; the legacy command is
        // the one that actually stops it.
        let modern = self.command("/gopro/camera/shutter/stop");
        let legacy = self.command("/gp/gpControl/command/shutter?p=0");
        modern.or(legacy)
    }

    pub fn load_preset(&self, id: i64) -> Result<(), HttpError> {
        self.command(&format!("/gopro/camera/presets/load?id={id}"))
    }

    pub fn set_group(&self, id: i64) -> Result<(), HttpError> {
        self.command(&format!("/gopro/camera/presets/set_group?id={id}"))
    }

    /// Start the UDP preview stream (MPEG-TS, default port 8554).
    pub fn start_preview(&self, port: u16) -> Result<(), HttpError> {
        let _ = self.command("/gopro/camera/stream/stop");
        self.command(&format!("/gopro/camera/stream/start?port={port}"))
    }

    pub fn stop_preview(&self) -> Result<(), HttpError> {
        self.command("/gopro/camera/stream/stop")
    }

    /// Start the camera's webcam stream: H.264 in MPEG-TS over UDP. Unlike the
    /// preview stream (1080p HEVC on a HERO13) the Pi's hardware decoder can
    /// decode it. `res` is 4 (480p), 7 (720p) or 12 (1080p); a HERO13 offers
    /// 720p and 1080p only.
    pub fn webcam_start(&self, res: u8, port: u16) -> Result<(), HttpError> {
        // Linear field of view first; a camera that rejects it uses its own.
        self.command(&format!("/gopro/webcam/start?res={res}&fov=4&port={port}"))
            .or_else(|_| self.command(&format!("/gopro/webcam/start?res={res}&port={port}")))
    }

    pub fn webcam_stop(&self) -> Result<(), HttpError> {
        self.command("/gopro/webcam/stop")
    }

    /// Leave webcam mode so the camera returns to normal operation.
    pub fn webcam_exit(&self) -> Result<(), HttpError> {
        self.command("/gopro/webcam/exit")
    }

    pub fn keep_alive(&self) -> Result<(), HttpError> {
        self.command("/gopro/camera/keep_alive")
    }

    /// Legacy but widely supported: beeps/flashes so the camera can be found.
    pub fn locate(&self) -> Result<(), HttpError> {
        self.command("/gp/gpControl/command/system/locate?p=1")
    }

    /// Set a camera setting via the HTTP setting endpoint.
    pub fn set_setting(&self, setting: u32, option: i64) -> Result<(), HttpError> {
        self.command(&format!(
            "/gopro/camera/setting?setting={setting}&option={option}"
        ))
    }

    /// Enable wired USB control on a camera connected by cable.
    pub fn enable_wired_usb(&self) -> Result<(), HttpError> {
        self.command("/gopro/camera/control/wired_usb?p=1")
    }

    /// Verify that the API is reachable, regardless of camera model.
    pub fn ping(&self) -> Result<(), HttpError> {
        match self.http.get_json("/gopro/version") {
            Ok(_) => Ok(()),
            Err(error) if is_missing_endpoint(&error) => {
                self.http.get_json("/gp/gpControl/status").map(|_| ())
            }
            Err(error) => Err(error),
        }
    }

    pub fn download_to<W: Write>(
        &self,
        item: &MediaItem,
        writer: &mut W,
        cancel: &AtomicBool,
        progress: impl FnMut(u64, Option<u64>),
    ) -> Result<u64, HttpError> {
        self.http.download(&item.path(), writer, cancel, progress)
    }

    pub fn download_to_file(
        &self,
        item: &MediaItem,
        path: &Path,
        cancel: &AtomicBool,
        progress: impl FnMut(u64, Option<u64>),
    ) -> Result<u64, HttpError> {
        let file = std::fs::File::create(path)
            .map_err(|e| HttpError(format!("create {}: {e}", path.display())))?;
        let mut writer = std::io::BufWriter::new(file);
        let bytes = self.download_to(item, &mut writer, cancel, progress)?;
        writer
            .flush()
            .map_err(|e| HttpError(format!("flush {}: {e}", path.display())))?;
        Ok(bytes)
    }

    fn command(&self, path: &str) -> Result<(), HttpError> {
        let response = self.http.get(path)?;
        check_response(&response.body)
    }
}

fn is_missing_endpoint(error: &HttpError) -> bool {
    error.0.contains("HTTP 404") || error.0.contains("HTTP 400") || error.0.contains("HTTP 501")
}

fn check_response(body: &[u8]) -> Result<(), HttpError> {
    if body.is_empty() {
        return Ok(());
    }
    let Ok(value) = serde_json::from_slice::<Value>(body) else {
        return Ok(());
    };
    if let Some(error) = value.get("error") {
        if !error.is_null() && error.as_i64().unwrap_or(1) != 0 {
            return Err(HttpError(format!("camera error: {error}")));
        }
    }
    if let Some(status) = value.get("status").and_then(Value::as_str) {
        if status.eq_ignore_ascii_case("error")
            || status.eq_ignore_ascii_case("failed")
            || status.eq_ignore_ascii_case("failure")
        {
            return Err(HttpError(format!(
                "camera rejected command: {}",
                String::from_utf8_lossy(body)
                    .chars()
                    .take(120)
                    .collect::<String>()
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};
    use std::thread;

    fn mock(responses: Vec<(&'static str, &'static str)>) -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = requests.clone();
        thread::spawn(move || {
            for (body, _) in responses {
                let (stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request = String::new();
                let mut line = String::new();
                loop {
                    line.clear();
                    reader.read_line(&mut line).unwrap();
                    request.push_str(&line);
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                }
                seen.lock().unwrap().push(request);
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{}",
                    body.len(),
                    body
                );
                use std::io::Write;
                let mut writer = stream;
                writer.write_all(response.as_bytes()).unwrap();
            }
        });
        (format!("http://127.0.0.1:{port}"), requests)
    }

    #[test]
    fn builds_command_paths() {
        let state = r#"{"status":{"70":55,"96":1000},"settings":{}}"#;
        let (base, requests) = mock(vec![
            (state, ""),
            (r#"{"status":"success"}"#, ""),
            (r#"{"status":"success"}"#, ""),
            (r#"{"status":"success"}"#, ""),
            (r#"{"status":"success"}"#, ""),
            (r#"{"status":"success"}"#, ""),
            (r#"{"status":"success"}"#, ""),
        ]);
        let client = GoProClient::new(&base).unwrap();
        client.state().unwrap();
        client.shutter_start().unwrap();
        client.shutter_stop().unwrap();
        client.load_preset(131072).unwrap();
        client.set_group(1001).unwrap();
        client.locate().unwrap();
        let requests = requests.lock().unwrap();
        assert!(requests[0].starts_with("GET /gopro/camera/state "));
        assert!(requests[1].starts_with("GET /gopro/camera/shutter/start "));
        assert!(requests[2].starts_with("GET /gopro/camera/shutter/stop "));
        assert!(requests[3].starts_with("GET /gp/gpControl/command/shutter?p=0 "));
        assert!(requests[4].contains("/gopro/camera/presets/load?id=131072"));
        assert!(requests[5].contains("/gopro/camera/presets/set_group?id=1001"));
        assert!(requests[6].contains("/gp/gpControl/command/system/locate?p=1"));
    }

    #[test]
    fn webcam_commands_use_documented_paths() {
        let (base, requests) = mock(vec![
            (r#"{"status":2,"error":0}"#, ""),
            (r#"{"status":0,"error":0}"#, ""),
            (r#"{"status":0,"error":0}"#, ""),
        ]);
        let client = GoProClient::new(&base).unwrap();
        client.webcam_start(7, 8554).unwrap();
        client.webcam_stop().unwrap();
        client.webcam_exit().unwrap();
        let requests = requests.lock().unwrap();
        assert!(requests[0].starts_with("GET /gopro/webcam/start?res=7&fov=4&port=8554 "));
        assert!(requests[1].starts_with("GET /gopro/webcam/stop "));
        assert!(requests[2].starts_with("GET /gopro/webcam/exit "));
    }

    #[test]
    fn rejects_error_payloads() {
        let (base, _) = mock(vec![(r#"{"error":5,"status":"error"}"#, "")]);
        let client = GoProClient::new(&base).unwrap();
        assert!(client.shutter_start().is_err());
    }
}
