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

/// How the camera sends video; decides the decoder and how to stop it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    /// Webcam mode: 720p H.264, decodable by the Pi's hardware decoder.
    Webcam,
    /// The plain preview stream: HEVC 1080p on a HERO13, so software decode.
    Stream,
}

const WEBCAM_RES_720P: u8 = 7;

pub struct PreviewSession {
    source: Source,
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
        let source = start_camera_stream(&client, camera_url)?;
        if debug {
            eprintln!("preview: camera stream started ({source:?})");
        }
        let hardware = source == Source::Webcam && hardware_decoder_available();
        let decoder = Self::start_decoder(PORT, hardware).or_else(|error| {
            if !hardware {
                return Err(error);
            }
            if debug {
                eprintln!("preview: hardware decoder failed ({error}); trying software");
            }
            Self::start_decoder(PORT, false)
        });
        match decoder {
            Ok(mut session) => {
                if debug {
                    eprintln!("preview: decoder ready");
                }
                session.source = source;
                session.client = Some(client);
                Ok(session)
            }
            Err(error) => {
                stop_camera_stream(&client, source);
                Err(error)
            }
        }
    }

    /// Start only the UDP decoder; `start` adds the camera HTTP requests.
    /// `hardware` decodes H.264 on the SoC's V4L2 decoder (`h264_v4l2m2m`).
    pub fn start_decoder(port: u16, hardware: bool) -> Result<Self, String> {
        let debug = std::env::var_os("ZEROGOPRO_DEBUG_PREVIEW").is_some();
        if debug {
            eprintln!("preview: spawning decoder on {port} (hardware={hardware})");
        }
        let mut command = Command::new("ffmpeg");
        command
            .args(decoder_args(port, hardware, debug))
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
            source: Source::Stream,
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
            stop_camera_stream(client, self.source);
        }
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

/// Ask the camera for video. Webcam mode first (H.264, hardware decodable);
/// cameras without it fall back to the plain preview stream.
fn start_camera_stream(client: &GoProClient, camera_url: &str) -> Result<Source, String> {
    // A cable-connected camera (172.2x.x.51) needs wired control switched on.
    if camera_url.contains("//172.2") {
        let _ = client.enable_wired_usb();
    }
    let _ = client.webcam_stop();
    let mut webcam_error = String::new();
    for attempt in 0..2 {
        match client.webcam_start(WEBCAM_RES_720P, PORT) {
            Ok(()) => return Ok(Source::Webcam),
            Err(error) => {
                let unsupported = error.0.contains("HTTP 404") || error.0.contains("HTTP 501");
                webcam_error = error.to_string();
                if unsupported || attempt == 1 {
                    break;
                }
                // The webcam state machine can still be settling after a stop.
                thread::sleep(Duration::from_secs(1));
            }
        }
    }
    client
        .start_preview(PORT)
        .map(|()| Source::Stream)
        .map_err(|e| {
            format!("camera refused preview: {e} (webcam: {webcam_error}; stop recording / connect Wi-Fi)")
        })
}

fn stop_camera_stream(client: &GoProClient, source: Source) {
    match source {
        Source::Webcam => {
            let _ = client.webcam_stop();
            let _ = client.webcam_exit();
        }
        Source::Stream => {
            let _ = client.stop_preview();
        }
    }
}

/// `ZEROGOPRO_DECODER=hw|sw` overrides; otherwise use the hardware decoder
/// when the SoC's V4L2 codec node is usable.
fn hardware_decoder_available() -> bool {
    match std::env::var("ZEROGOPRO_DECODER").as_deref() {
        Ok("sw") => return false,
        Ok("hw") => return true,
        _ => {}
    }
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/video10")
        .is_ok()
}

/// ffmpeg arguments: UDP MPEG-TS in, 320x170 RGB565 frames out. Only every
/// second frame is scaled (the scaler, not the decoder, is the expensive part
/// on this CPU), on one filter thread, and nothing is buffered for smoothing.
fn decoder_args(port: u16, hardware: bool, debug: bool) -> Vec<String> {
    let mut args: Vec<String> = [
        "-hide_banner",
        "-loglevel",
        if debug { "info" } else { "error" },
        "-nostdin",
        "-fflags",
        "nobuffer+discardcorrupt",
        "-flags",
        "low_delay",
        "-analyzeduration",
        "0",
        "-probesize",
        "131072",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    if hardware {
        args.extend(["-c:v", "h264_v4l2m2m"].map(String::from));
    }
    args.extend(
        [
            "-f",
            "mpegts",
            "-i",
            &format!("udp://@:{port}?overrun_nonfatal=1&fifo_size=1000000"),
            "-an",
            "-sn",
            "-dn",
            "-filter_threads",
            "1",
            "-vf",
            "framestep=2,scale=320:170:flags=fast_bilinear:force_original_aspect_ratio=decrease,pad=320:170:(ow-iw)/2:(oh-ih)/2:color=black",
            "-pix_fmt",
            "rgb565le",
            "-fps_mode",
            "passthrough",
            "-f",
            "rawvideo",
            "pipe:1",
        ]
        .map(String::from),
    );
    args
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
    fn hardware_decoder_is_selected_before_the_input() {
        let hardware = decoder_args(8554, true, false);
        let decoder = hardware.iter().position(|a| a == "h264_v4l2m2m").unwrap();
        let input = hardware.iter().position(|a| a == "-i").unwrap();
        assert!(decoder < input, "the decoder must be chosen before -i");
        assert!(!decoder_args(8554, false, false)
            .iter()
            .any(|a| a == "h264_v4l2m2m"));
    }

    #[test]
    fn frame_size_matches_panel() {
        assert_eq!(FRAME_BYTES, 108_800);
        assert_eq!(WIDTH, 320);
        assert_eq!(HEIGHT, 170);
    }
}
