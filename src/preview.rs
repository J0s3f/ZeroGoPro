// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright © 2026 Josef H.B. Schneider <git@netpage.dk>
//! GoPro preview: UDP MPEG-TS turned into 320x170 RGB565 frames.
//!
//! Webcam mode (the default) gives 720p H.264, which the SoC decodes *and
//! scales* in hardware through [`crate::v4l2`]: the CPU only cuts the transport
//! stream. If that is unavailable, or the camera sends HEVC (the plain preview
//! stream of a HERO13), the system `ffmpeg` does the work instead, with the
//! hardware decoder where the codec allows and in software otherwise.

use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use crate::api::GoProClient;
use crate::config::PreviewSource;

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
/// Size of the 720p webcam stream; the decoder corrects it if a camera differs.
const WEBCAM_SIZE: (u32, u32) = (1280, 720);

/// What turns the camera's stream into frames.
enum Backend {
    /// The system ffmpeg, reading the UDP stream itself.
    Ffmpeg {
        child: Child,
        reader: Option<thread::JoinHandle<()>>,
    },
    /// The SoC's V4L2 decoder and ISP, driven by [`crate::v4l2::run`].
    Native {
        thread: Option<thread::JoinHandle<()>>,
    },
}

pub struct PreviewSession {
    source: Source,
    backend: Backend,
    frames: Receiver<Vec<u8>>,
    first: Option<Vec<u8>>,
    stop: Arc<AtomicBool>,
    client: Option<GoProClient>,
}

impl PreviewSession {
    pub fn start(camera_url: &str, preferred: PreviewSource) -> Result<Self, String> {
        let debug = std::env::var_os("ZEROGOPRO_DEBUG_PREVIEW").is_some();
        if debug {
            eprintln!("preview: start {camera_url} ({})", preferred.as_str());
        }
        let client = GoProClient::new(camera_url).map_err(|e| e.to_string())?;
        let source = start_camera_stream(&client, camera_url, preferred)?;
        if debug {
            eprintln!("preview: camera stream started ({source:?})");
        }
        match Self::start_backend(source, debug) {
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

    /// Try the decoders in order of speed until one delivers a frame.
    fn start_backend(source: Source, debug: bool) -> Result<Self, String> {
        let plan = DecoderPlan::detect(source);
        let mut last_error = String::new();
        if plan.native {
            match Self::start_native(PORT, WEBCAM_SIZE, source == Source::Webcam) {
                Ok(session) => return Ok(session),
                Err(error) => {
                    if debug {
                        eprintln!("preview: hardware pipeline unavailable ({error})");
                    }
                    last_error = error;
                }
            }
        }
        if plan.ffmpeg_hardware {
            match Self::start_decoder(PORT, true) {
                Ok(session) => return Ok(session),
                Err(error) => {
                    if debug {
                        eprintln!("preview: ffmpeg hardware decode failed ({error})");
                    }
                    last_error = error;
                }
            }
        }
        Self::start_decoder(PORT, false).map_err(|error| {
            if last_error.is_empty() {
                error
            } else {
                format!("{error} ({last_error})")
            }
        })
    }

    /// The hardware pipeline: V4L2 decoder + ISP on a thread of our own. Fails
    /// fast (and frees the UDP port for ffmpeg) when the stream is not H.264.
    #[cfg(target_pointer_width = "64")]
    fn start_native(port: u16, expected: (u32, u32), assume_h264: bool) -> Result<Self, String> {
        use crate::v4l2::{self, UdpSource};

        let mut source = UdpSource::bind(port)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = stop.clone();
        let (tx, rx): (SyncSender<Vec<u8>>, Receiver<Vec<u8>>) = mpsc::sync_channel(1);
        let (done_tx, done_rx) = mpsc::channel::<String>();
        let thread = thread::Builder::new()
            .name("zerogopro-v4l2".into())
            .spawn(move || {
                let stop_sink = stop_thread.clone();
                let mut sink = move |frame: &[u8]| {
                    let _ = tx.try_send(frame.to_vec());
                    !stop_sink.load(Ordering::Relaxed)
                };
                let result = v4l2::run(&mut source, expected, assume_h264, &stop_thread, &mut sink);
                let message = match result {
                    Ok(stats) => format!("the stream ended after {} frames", stats.frames_out),
                    Err(failure) => failure.to_string(),
                };
                let _ = done_tx.send(message);
            })
            .map_err(|e| format!("preview thread: {e}"))?;

        let deadline = Instant::now() + Duration::from_secs(10);
        let mut first = None;
        let mut failure = None;
        while Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(frame) => {
                    first = Some(frame);
                    break;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if let Ok(message) = done_rx.try_recv() {
                        failure = Some(message);
                        break;
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    failure = done_rx.try_recv().ok();
                    break;
                }
            }
        }
        if first.is_none() {
            stop.store(true, Ordering::Relaxed);
            let _ = thread.join(); // drops the UDP socket before ffmpeg binds it
            return Err(failure.unwrap_or_else(|| "no frames from the hardware decoder".into()));
        }
        Ok(Self {
            source: Source::Stream,
            backend: Backend::Native {
                thread: Some(thread),
            },
            frames: rx,
            first,
            stop,
            client: None,
        })
    }

    #[cfg(not(target_pointer_width = "64"))]
    fn start_native(_: u16, _: (u32, u32), _: bool) -> Result<Self, String> {
        Err("the hardware pipeline needs a 64-bit build".into())
    }

    /// Start only the UDP decoder through ffmpeg; `start` adds the camera HTTP
    /// requests. `hardware` decodes H.264 on the SoC's V4L2 decoder
    /// (`h264_v4l2m2m`) but still scales in software.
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
            backend: Backend::Ffmpeg {
                child,
                reader: Some(reader),
            },
            frames: rx,
            first,
            stop,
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
        match &mut self.backend {
            Backend::Ffmpeg { child, reader } => {
                let _ = child.kill();
                let _ = child.wait();
                if let Some(reader) = reader.take() {
                    let _ = reader.join();
                }
            }
            Backend::Native { thread } => {
                if let Some(thread) = thread.take() {
                    let _ = thread.join();
                }
            }
        }
        if let Some(client) = &self.client {
            stop_camera_stream(client, self.source);
        }
    }
}

/// Ask the camera for video. Webcam mode first (H.264, decodable in hardware)
/// unless the user chose the normal stream; cameras without webcam mode fall
/// back to the normal preview stream.
fn start_camera_stream(
    client: &GoProClient,
    camera_url: &str,
    preferred: PreviewSource,
) -> Result<Source, String> {
    // A cable-connected camera (172.2x.x.51) needs wired control switched on.
    if camera_url.contains("//172.2") {
        let _ = client.enable_wired_usb();
    }
    // Leave any webcam session an earlier run left behind.
    let _ = client.webcam_stop();
    let mut webcam_error = String::new();
    if preferred == PreviewSource::Webcam {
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
    }
    client
        .start_preview(PORT)
        .map(|()| Source::Stream)
        .map_err(|e| {
            if webcam_error.is_empty() {
                format!("camera refused preview: {e} (stop recording / connect Wi-Fi)")
            } else {
                format!("camera refused preview: {e} (webcam: {webcam_error}; stop recording / connect Wi-Fi)")
            }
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

fn node_usable(path: &str) -> bool {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .is_ok()
}

/// Which decoders to try, fastest first.
#[derive(Debug, PartialEq, Eq)]
struct DecoderPlan {
    /// V4L2 decoder + ISP: no CPU decode, no CPU scaling. H.264 only (the
    /// pipeline reports an HEVC stream and the next entry takes over).
    native: bool,
    /// ffmpeg with the V4L2 decoder; scaling in software. H.264 only.
    ffmpeg_hardware: bool,
}

impl DecoderPlan {
    /// `mode` is `ZEROGOPRO_DECODER`: `sw` = software only, `ffmpeg-hw` = skip
    /// the native pipeline, anything else = automatic.
    fn new(mode: &str, source: Source, decoder_node: bool, isp_node: bool) -> Self {
        let webcam = source == Source::Webcam;
        match mode {
            "sw" => DecoderPlan {
                native: false,
                ffmpeg_hardware: false,
            },
            "ffmpeg-hw" => DecoderPlan {
                native: false,
                ffmpeg_hardware: webcam && decoder_node,
            },
            _ => DecoderPlan {
                native: decoder_node && isp_node,
                ffmpeg_hardware: webcam && decoder_node,
            },
        }
    }

    fn detect(source: Source) -> Self {
        let mode = std::env::var("ZEROGOPRO_DECODER").unwrap_or_default();
        Self::new(
            &mode,
            source,
            node_usable("/dev/video10"),
            node_usable("/dev/video12"),
        )
    }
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
    fn decoder_plan_prefers_hardware_and_honours_overrides() {
        let auto = DecoderPlan::new("", Source::Webcam, true, true);
        assert_eq!(
            auto,
            DecoderPlan {
                native: true,
                ffmpeg_hardware: true
            }
        );
        // The normal stream may be HEVC: only the native pipeline may reject it.
        let stream = DecoderPlan::new("", Source::Stream, true, true);
        assert!(stream.native && !stream.ffmpeg_hardware);
        // No ISP node: scale in software.
        let no_isp = DecoderPlan::new("", Source::Webcam, true, false);
        assert!(!no_isp.native && no_isp.ffmpeg_hardware);
        let software = DecoderPlan::new("sw", Source::Webcam, true, true);
        assert!(!software.native && !software.ffmpeg_hardware);
        let ffmpeg = DecoderPlan::new("ffmpeg-hw", Source::Webcam, true, true);
        assert!(!ffmpeg.native && ffmpeg.ffmpeg_hardware);
    }

    #[test]
    fn frame_size_matches_panel() {
        assert_eq!(FRAME_BYTES, 108_800);
        assert_eq!(WIDTH, 320);
        assert_eq!(HEIGHT, 170);
    }
}
