// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright © 2026 Josef H.B. Schneider <git@netpage.dk>
//! Minimal MPEG-TS demuxer: the first video stream of a transport stream cut
//! into its pictures (one PES packet each, which is how the GoPro writes it).
//!
//! The camera sends H.264 (webcam mode) or HEVC (the plain preview stream of a
//! HERO13) in MPEG-TS over UDP. The Pi's hardware decoder wants one H.264
//! access unit per buffer and cannot read TS itself, so this cuts the pictures
//! out and reports which codec they are, so HEVC can be handed to software.

use std::collections::VecDeque;

const TS_PACKET: usize = 188;

/// Video codec named in the stream's PMT.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    H264,
    Hevc,
    Other(u8),
}

/// One coded picture with the presentation time the camera gave it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessUnit {
    pub data: Vec<u8>,
    /// 90 kHz ticks.
    pub pts90: Option<i64>,
}

#[derive(Default)]
pub struct TsDemux {
    /// Bytes of a partial packet from the previous `feed`.
    carry: Vec<u8>,
    pmt_pid: Option<u16>,
    video_pid: Option<u16>,
    codec: Option<Codec>,
    current: Vec<u8>,
    current_pts: Option<i64>,
    open: bool,
    /// H.264 pictures before the first keyframe or parameter set are of no
    /// use to a decoder; they are dropped until one has been seen.
    synced: bool,
    ready: VecDeque<AccessUnit>,
}

impl TsDemux {
    pub fn new() -> Self {
        Self::default()
    }

    /// Codec of the video stream, once the PMT has been seen.
    pub fn codec(&self) -> Option<Codec> {
        self.codec
    }

    /// Next complete picture.
    pub fn pop(&mut self) -> Option<AccessUnit> {
        self.ready.pop_front()
    }

    pub fn pending(&self) -> usize {
        self.ready.len()
    }

    /// A picture is being assembled (more of it may still arrive).
    pub fn has_open(&self) -> bool {
        self.open && !self.current.is_empty()
    }

    /// Input went quiet or ended: the picture being assembled is complete.
    pub fn flush(&mut self) {
        self.emit();
    }

    /// Feed bytes in any chunking; partial packets are kept for the next call.
    pub fn feed(&mut self, data: &[u8]) {
        let mut owned;
        let bytes: &[u8] = if self.carry.is_empty() {
            data
        } else {
            owned = std::mem::take(&mut self.carry);
            owned.extend_from_slice(data);
            &owned
        };
        let mut pos = 0;
        while bytes.len() - pos >= TS_PACKET {
            if bytes[pos] != 0x47 {
                pos += 1; // lost sync: look for the next packet start
                continue;
            }
            self.packet(&bytes[pos..pos + TS_PACKET]);
            pos += TS_PACKET;
        }
        self.carry = bytes[pos..].to_vec();
    }

    fn packet(&mut self, p: &[u8]) {
        let pid = (u16::from(p[1] & 0x1f) << 8) | u16::from(p[2]);
        let start = p[1] & 0x40 != 0;
        let afc = (p[3] >> 4) & 3;
        let mut off = 4;
        if afc & 2 != 0 {
            off += 1 + usize::from(p[4]);
        }
        if afc & 1 == 0 || off >= TS_PACKET {
            return;
        }
        let payload = &p[off..];

        if pid == 0 {
            if start {
                self.parse_pat(payload);
            }
            return;
        }
        if Some(pid) == self.pmt_pid {
            if start {
                self.parse_pmt(payload);
            }
            return;
        }
        if self.video_pid.is_none() {
            // No PMT yet: the first PES packet with a video stream id will do.
            let video_pes = start
                && payload.len() >= 4
                && payload[..3] == [0, 0, 1]
                && (0xe0..=0xef).contains(&payload[3]);
            if video_pes {
                self.video_pid = Some(pid);
            } else {
                return;
            }
        }
        if Some(pid) != self.video_pid {
            return;
        }
        if start {
            self.emit();
            if payload.len() < 9 || payload[..3] != [0, 0, 1] {
                return;
            }
            let header = 9 + usize::from(payload[8]);
            if header > payload.len() {
                return;
            }
            self.current_pts = if payload[7] & 0x80 != 0 && payload[8] >= 5 {
                Some(parse_pts(&payload[9..14]))
            } else {
                None
            };
            self.current.extend_from_slice(&payload[header..]);
            self.open = true;
        } else if self.open {
            self.current.extend_from_slice(payload);
        }
    }

    fn parse_pat(&mut self, payload: &[u8]) {
        let Some(section) = section(payload) else {
            return;
        };
        // table_id 0; header is 8 bytes, then 4-byte program entries, then CRC.
        if section.len() < 12 || section[0] != 0 {
            return;
        }
        let end = section.len() - 4;
        let mut i = 8;
        while i + 4 <= end {
            let program = u16::from_be_bytes([section[i], section[i + 1]]);
            let pid = (u16::from(section[i + 2] & 0x1f) << 8) | u16::from(section[i + 3]);
            if program != 0 {
                self.pmt_pid = Some(pid);
                return;
            }
            i += 4;
        }
    }

    fn parse_pmt(&mut self, payload: &[u8]) {
        let Some(section) = section(payload) else {
            return;
        };
        if section.len() < 16 || section[0] != 2 {
            return;
        }
        let program_info = usize::from(u16::from_be_bytes([section[10], section[11]]) & 0x0fff);
        let end = section.len() - 4;
        let mut i = 12 + program_info;
        while i + 5 <= end {
            let stream_type = section[i];
            let pid = (u16::from(section[i + 1] & 0x1f) << 8) | u16::from(section[i + 2]);
            let es_info =
                usize::from(u16::from_be_bytes([section[i + 3], section[i + 4]]) & 0x0fff);
            let codec = match stream_type {
                0x1b => Some(Codec::H264),
                0x24 => Some(Codec::Hevc),
                0x01 | 0x02 | 0x10 | 0x20 => Some(Codec::Other(stream_type)),
                _ => None,
            };
            if let Some(codec) = codec {
                if self.video_pid.is_none() || self.video_pid == Some(pid) {
                    self.video_pid = Some(pid);
                    self.codec = Some(codec);
                    return;
                }
            }
            i += 5 + es_info;
        }
    }

    fn usable(&self, data: &[u8]) -> bool {
        if self.codec != Some(Codec::H264) {
            return true;
        }
        data.windows(4)
            .any(|w| w[..3] == [0, 0, 1] && matches!(w[3] & 0x1f, 5 | 7))
    }

    fn emit(&mut self) {
        if self.open && !self.current.is_empty() {
            let data = std::mem::take(&mut self.current);
            if self.synced || self.usable(&data) {
                self.synced = true;
                self.ready.push_back(AccessUnit {
                    data,
                    pts90: self.current_pts,
                });
            }
        }
        self.current.clear();
        self.open = false;
    }
}

/// The PSI section after the pointer field, trimmed to `section_length`.
fn section(payload: &[u8]) -> Option<&[u8]> {
    let pointer = usize::from(*payload.first()?);
    let s = payload.get(1 + pointer..)?;
    if s.len() < 3 {
        return None;
    }
    let length = usize::from(u16::from_be_bytes([s[1], s[2]]) & 0x0fff);
    s.get(..3 + length)
}

fn parse_pts(b: &[u8]) -> i64 {
    (i64::from(b[0] & 0x0e) << 29)
        | (i64::from(b[1]) << 22)
        | (i64::from(b[2] & 0xfe) << 14)
        | (i64::from(b[3]) << 7)
        | i64::from(b[4] >> 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts_packet(pid: u16, start: bool, payload: &[u8]) -> Vec<u8> {
        assert!(payload.len() <= 184);
        let mut p = vec![0xffu8; TS_PACKET];
        p[0] = 0x47;
        p[1] = (if start { 0x40 } else { 0 }) | (pid >> 8) as u8;
        p[2] = pid as u8;
        // Adaptation-field stuffing so the payload ends at the packet end.
        let af = 184 - payload.len();
        if af == 0 {
            p[3] = 0x10;
        } else {
            p[3] = 0x30;
            p[4] = (af - 1) as u8;
            if af > 1 {
                p[5] = 0;
            }
        }
        p[4 + af..].copy_from_slice(payload);
        p
    }

    fn pes(pts: i64, es: &[u8]) -> Vec<u8> {
        let mut v = vec![0, 0, 1, 0xe0, 0, 0, 0x80, 0x80, 5];
        v.push(0x21 | (((pts >> 30) & 7) << 1) as u8);
        v.push(((pts >> 22) & 0xff) as u8);
        v.push(0x01 | (((pts >> 15) & 0x7f) << 1) as u8);
        v.push(((pts >> 7) & 0xff) as u8);
        v.push(0x01 | ((pts & 0x7f) << 1) as u8);
        v.extend_from_slice(es);
        v
    }

    /// One PES packet as TS packets on `pid`.
    fn ts_for(pid: u16, pes: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        for (n, chunk) in pes.chunks(184).enumerate() {
            out.extend(ts_packet(pid, n == 0, chunk));
        }
        out
    }

    fn pat(pmt_pid: u16) -> Vec<u8> {
        let mut s = vec![
            0x00,
            0xb0,
            13,
            0,
            1,
            0xc1,
            0,
            0,
            0,
            1,
            0xe0 | (pmt_pid >> 8) as u8,
            pmt_pid as u8,
        ];
        s.extend([0, 0, 0, 0]); // CRC is not checked
        let mut payload = vec![0u8];
        payload.extend(s);
        ts_packet(0, true, &payload)
    }

    fn pmt(pmt_pid: u16, video_pid: u16, stream_type: u8) -> Vec<u8> {
        let mut s = vec![
            0x02,
            0xb0,
            18,
            0,
            1,
            0xc1,
            0,
            0,
            0xe0 | (video_pid >> 8) as u8,
            video_pid as u8,
            0xf0,
            0,
            stream_type,
            0xe0 | (video_pid >> 8) as u8,
            video_pid as u8,
            0xf0,
            0,
        ];
        s.extend([0, 0, 0, 0]);
        let mut payload = vec![0u8];
        payload.extend(s);
        ts_packet(pmt_pid, true, &payload)
    }

    const KEYFRAME: [u8; 8] = [0, 0, 0, 1, 0x65, 0x88, 0x84, 0x00]; // IDR slice
    const DELTA: [u8; 8] = [0, 0, 0, 1, 0x41, 0x9a, 0x24, 0x6c]; // non-IDR slice

    #[test]
    fn cuts_pictures_across_packets_and_reads_the_pts() {
        let mut big = KEYFRAME.to_vec();
        big.extend(std::iter::repeat(0xab).take(500)); // spans several TS packets
        let mut demux = TsDemux::new();
        demux.feed(&pat(0x1000));
        demux.feed(&pmt(0x1000, 0x100, 0x1b));
        demux.feed(&ts_for(0x100, &pes(90_000, &big)));
        demux.feed(&ts_for(0x100, &pes(93_600, &DELTA)));
        // The second picture is only complete once the stream goes quiet.
        assert_eq!(demux.codec(), Some(Codec::H264));
        let first = demux.pop().expect("first picture");
        assert_eq!(first.data, big);
        assert_eq!(first.pts90, Some(90_000));
        assert!(demux.pop().is_none());
        demux.flush();
        let second = demux.pop().expect("second picture");
        assert_eq!(second.data, DELTA);
        assert_eq!(second.pts90, Some(93_600));
    }

    #[test]
    fn drops_h264_pictures_before_the_first_keyframe() {
        let mut demux = TsDemux::new();
        demux.feed(&pat(0x1000));
        demux.feed(&pmt(0x1000, 0x100, 0x1b));
        demux.feed(&ts_for(0x100, &pes(1, &DELTA)));
        demux.feed(&ts_for(0x100, &pes(2, &KEYFRAME)));
        demux.feed(&ts_for(0x100, &pes(3, &DELTA)));
        demux.flush();
        let a = demux.pop().unwrap();
        assert_eq!(a.data, KEYFRAME);
        let b = demux.pop().unwrap();
        assert_eq!(b.data, DELTA);
        assert!(demux.pop().is_none());
    }

    #[test]
    fn reports_hevc_and_ignores_other_streams() {
        let mut demux = TsDemux::new();
        demux.feed(&pat(0x1000));
        demux.feed(&pmt(0x1000, 0x100, 0x24));
        // Audio on another PID must not end up in the video picture.
        demux.feed(&ts_for(0x101, &[0, 0, 1, 0xc0, 0, 0, 0x80, 0, 0, 1, 2, 3]));
        demux.feed(&ts_for(0x100, &pes(5, &[9, 9, 9])));
        demux.flush();
        assert_eq!(demux.codec(), Some(Codec::Hevc));
        assert_eq!(demux.pop().unwrap().data, vec![9, 9, 9]);
    }

    #[test]
    fn survives_arbitrary_chunking_and_garbage() {
        let mut stream = vec![0x00, 0x13, 0x37]; // garbage before the first sync byte
        stream.extend(pat(0x1000));
        stream.extend(pmt(0x1000, 0x100, 0x1b));
        stream.extend(ts_for(0x100, &pes(7, &KEYFRAME)));
        let mut demux = TsDemux::new();
        for chunk in stream.chunks(37) {
            demux.feed(chunk);
        }
        demux.flush();
        assert_eq!(demux.pop().unwrap().data, KEYFRAME);
    }
}
