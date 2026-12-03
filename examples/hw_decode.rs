// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright © 2026 Josef H.B. Schneider <git@netpage.dk>
//! Development aid for the hardware preview pipeline: decode a recorded
//! MPEG-TS file on the Pi's V4L2 decoder + ISP and report speed and CPU.
//!
//!     hw_decode capture.ts [--png frame.png --frame N] [--size 1280x720]
//!
//! Record a stream with e.g. `ffmpeg -f mpegts -i udp://@:8554 -c copy -t 15 x.ts`.

#[cfg(all(target_os = "linux", target_pointer_width = "64"))]
fn main() {
    use std::sync::atomic::AtomicBool;
    use std::time::Instant;
    use zerogopro::v4l2::{self, FileSource, FRAME_H, FRAME_W};

    let args: Vec<String> = std::env::args().collect();
    let path = args
        .get(1)
        .expect("usage: hw_decode FILE.ts [--png OUT --frame N] [--size WxH]");
    let value = |flag: &str| {
        args.iter()
            .position(|a| a == flag)
            .and_then(|i| args.get(i + 1))
    };
    let png = value("--png").cloned();
    let want_frame: u64 = value("--frame").and_then(|v| v.parse().ok()).unwrap_or(30);
    let size = value("--size")
        .and_then(|v| {
            v.split_once('x')
                .map(|(w, h)| (w.parse().unwrap(), h.parse().unwrap()))
        })
        .unwrap_or((1280u32, 720u32));

    fn cpu_seconds() -> f64 {
        let stat = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
        let fields: Vec<&str> = stat
            .rsplit_once(')')
            .map_or("", |s| s.1)
            .split_whitespace()
            .collect();
        let ticks: f64 = fields.get(11).and_then(|v| v.parse().ok()).unwrap_or(0.0)
            + fields.get(12).and_then(|v| v.parse().ok()).unwrap_or(0.0);
        ticks / 100.0
    }

    let file = std::fs::File::open(path).expect("open file");
    let mut source = FileSource(file);
    let stop = AtomicBool::new(false);
    let started = Instant::now();
    let cpu0 = cpu_seconds();
    let mut count = 0u64;
    let mut first_at = None;
    let mut sink = |frame: &[u8]| {
        count += 1;
        first_at.get_or_insert_with(|| started.elapsed());
        if count == want_frame {
            if let Some(out) = &png {
                let rgb: Vec<u8> = frame
                    .chunks_exact(2)
                    .flat_map(|p| {
                        let v = u16::from_le_bytes([p[0], p[1]]);
                        [
                            ((v >> 11) as u8 & 0x1f) << 3,
                            ((v >> 5) as u8 & 0x3f) << 2,
                            (v as u8 & 0x1f) << 3,
                        ]
                    })
                    .collect();
                zerogopro::png::write_png(std::path::Path::new(out), FRAME_W, FRAME_H, &rgb)
                    .unwrap();
                eprintln!("wrote {out} (frame {count})");
            }
        }
        true
    };
    let result = v4l2::run(&mut source, size, true, &stop, &mut sink);
    let wall = started.elapsed().as_secs_f64();
    let cpu = cpu_seconds() - cpu0;
    match result {
        Ok(stats) => println!(
            "{} frames out of {} pictures in {:.2}s wall, {:.2}s cpu ({:.0}% of a core), first frame after {:.2}s, {} source change(s)",
            stats.frames_out,
            stats.pictures_in,
            wall,
            cpu,
            cpu / wall * 100.0,
            first_at.map_or(f64::NAN, |d| d.as_secs_f64()),
            stats.source_changes
        ),
        Err(error) => {
            eprintln!("failed: {error}");
            std::process::exit(1);
        }
    }
}

#[cfg(not(all(target_os = "linux", target_pointer_width = "64")))]
fn main() {
    eprintln!("hw_decode needs 64-bit Linux");
}
