// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright © 2026 Josef H.B. Schneider <git@netpage.dk>
//! GoPro preview stream: UDP MPEG-TS decoded by ffmpeg into RGB565 frames.
//!
//! The camera sends 480p/720p H.264 in MPEG-TS over UDP. Decoding that in Rust
//! would add a codec and a lot of CPU risk on the CM0, so the app uses the
//! system `ffmpeg` (present on Cardputer Zero images) and reads raw frames.

use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use crate::api::GoProClient;

pub const WIDTH: usize = 320;
pub const HEIGHT: usize = 170;
pub const FRAME_BYTES: usize = WIDTH * HEIGHT * 2;
pub const PORT: u16 = 8554;

pub struct PreviewSession {
    child: Child,
    frames: Receiver<Vec<u8>>,
    first: Option<Vec<u8>>,
    stop: Arc<AtomicBool>,
    reader: Option<thread::JoinHandle<()>>,
    client: Option<GoProClient>,
}

impl PreviewSession {
    pub fn start(camera_url: &str) -> Result<Self, String> {
        let debug = std::env::var_os("ZEROGOPRO_DEBUG_PREVIEW").is_some();
        if debug {
            eprintln!("preview: start {camera_url}");
        }
        let client = GoProClient::new(camera_url).map_err(|e| e.to_string())?;
        client
            .start_preview(PORT)
            .map_err(|e| format!("camera refused preview: {e} (stop recording / connect Wi-Fi)"))?;
        if debug {
            eprintln!("preview: HTTP stream started");
        }
        match Self::start_decoder(PORT) {
            Ok(mut session) => {
                if debug {
                    eprintln!("preview: decoder ready");
                }
                session.client = Some(client);
                Ok(session)
            }
            Err(error) => {
                let _ = client.stop_preview();
                Err(error)
            }
        }
    }

    /// Start only the UDP decoder. Used by the hardware test and for local
    /// pipeline checks; `start` adds the camera HTTP request.
    pub fn start_decoder(port: u16) -> Result<Self, String> {
        let debug = std::env::var_os("ZEROGOPRO_DEBUG_PREVIEW").is_some();
        if debug {
            eprintln!("preview: spawning decoder on {port}");
        }
        let mut command = Command::new("ffmpeg");
        command
            .args([
                "-hide_banner",
                "-loglevel",
                if debug { "info" } else { "error" },
                "-nostdin",
                "-fflags",
                "nobuffer",
                "-flags",
                "low_delay",
                "-analyzeduration",
                "0",
                "-probesize",
                "500000",
                "-f",
                "mpegts",
                "-i",
                &format!("udp://@:{port}?overrun_nonfatal=1&fifo_size=500000"),
                "-an",
                "-sn",
                "-dn",
                "-vf",
                "scale=320:170:force_original_aspect_ratio=decrease,pad=320:170:(ow-iw)/2:(oh-ih)/2:color=black",
                "-pix_fmt",
                "rgb565le",
                "-r",
                "15",
                "-f",
                "rawvideo",
                "pipe:1",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(if debug {
                std::fs::File::create("/tmp/zg-preview-ffmpeg.log")
                    .map(Stdio::from)
                    .unwrap_or_else(|_| Stdio::null())
            } else {
                Stdio::null()
            });
        let mut child = command.spawn().map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                "ffmpeg is not installed".to_string()
            } else {
                format!("start ffmpeg: {e}")
            }
        })?;
        let stdout = child.stdout.take().ok_or("ffmpeg stdout unavailable")?;
        let (tx, rx): (SyncSender<Vec<u8>>, Receiver<Vec<u8>>) = mpsc::sync_channel(1);
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        let reader = thread::Builder::new()
            .name("zerogopro-preview".into())
            .spawn(move || {
                let mut stdout = stdout;
                let mut frame = vec![0u8; FRAME_BYTES];
                while !stop2.load(Ordering::Relaxed) {
                    match stdout.read_exact(&mut frame) {
                        Ok(()) => {
                            let _ = tx.try_send(frame.clone());
                        }
                        Err(_) => break,
                    }
                }
            })
            .map_err(|e| format!("preview thread: {e}"))?;

        let deadline = Instant::now() + Duration::from_secs(10);
        let mut first = None;
        while Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(300)) {
                Ok(frame) => {
                    first = Some(frame);
                    break;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        if first.is_none() {
            if debug {
                eprintln!("preview: decoder produced no frames in 10 s");
            }
            stop.store(true, Ordering::Relaxed);
            let _ = child.kill();
            let _ = child.wait();
            let _ = reader.join();
            return Err("no preview frames; check Wi-Fi/USB and stop recording".into());
        }
        Ok(Self {
            child,
            frames: rx,
            first,
            stop,
            reader: Some(reader),
            client: None,
        })
    }

    pub fn next_frame(&mut self) -> Option<Vec<u8>> {
        if let Some(frame) = self.first.take() {
            return Some(frame);
        }
        match self.frames.try_recv() {
            Ok(frame) => Some(frame),
            Err(TryRecvError::Empty) | Err(TryRecvError::Disconnected) => None,
        }
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(client) = &self.client {
            let _ = client.stop_preview();
        }
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

impl Drop for PreviewSession {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_size_matches_panel() {
        assert_eq!(FRAME_BYTES, 108_800);
        assert_eq!(WIDTH, 320);
        assert_eq!(HEIGHT, 170);
    }
}
