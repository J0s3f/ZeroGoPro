// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright © 2026 Josef H.B. Schneider <git@netpage.dk>
//! Hardware preview pipeline for the Cardputer Zero (Raspberry Pi CM0).
//!
//! H.264 in MPEG-TS goes in; 320x170 RGB565 frames come out, and the CPU only
//! cuts the transport stream and copies the finished small pictures:
//!
//! ```text
//! UDP/TS -> TsDemux -> decoder (/dev/video10) --dma-buf--> ISP (/dev/video12) -> RGB565 frames
//! ```
//!
//! The decoder is the SoC's V4L2 stateful codec (`bcm2835-codec`); the ISP node
//! of the same driver scales and converts colours in hardware, so no frame is
//! ever scaled by the CPU (ffmpeg's software scaler cost about 0.6 cores). The
//! structure follows `zerocast-recode` by the same author's zerocast project:
//! the decoder reports the stream's size by a source-change event at the first
//! keyframe and then wants its picture queue built again before it delivers
//! anything.

use std::fs::{File, OpenOptions};
use std::io;
use std::net::UdpSocket;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::ts::{Codec, TsDemux};

pub const DECODER: &str = "/dev/video10";
pub const ISP: &str = "/dev/video12";
/// Size of the finished frames: the panel.
pub const FRAME_W: u32 = 320;
pub const FRAME_H: u32 = 170;

// ---------------------------------------------------------------------------
// Kernel ABI (linux/videodev2.h, 64-bit). Sizes and numbers were checked
// against the headers; the tests below pin them.
// ---------------------------------------------------------------------------

const TYPE_CAPTURE: u32 = 9; // V4L2_BUF_TYPE_VIDEO_CAPTURE_MPLANE
const TYPE_OUTPUT: u32 = 10; // V4L2_BUF_TYPE_VIDEO_OUTPUT_MPLANE
const MEMORY_MMAP: u32 = 1;
const MEMORY_DMABUF: u32 = 4;
const PIX_H264: u32 = 0x3436_3248; // 'H264'
const PIX_YUV420: u32 = 0x3231_5559; // 'YU12'
const PIX_RGB565: u32 = 0x5042_4752; // 'RGBP'
const EVENT_SOURCE_CHANGE: u32 = 5;
const CID_MIN_BUFFERS_FOR_CAPTURE: u32 = 0x0098_0927;
const CAP_VIDEO_M2M_MPLANE: u32 = 0x4000;
const BUF_FLAG_LAST: u32 = 0x0010_0000;
const COLORSPACE_REC709: u32 = 3;
const YCBCR_ENC_709: u8 = 2;
const QUANTIZATION_LIM_RANGE: u8 = 2;

const VIDIOC_QUERYCAP: u64 = 0x8068_5600;
const VIDIOC_G_FMT: u64 = 0xc0d0_5604;
const VIDIOC_S_FMT: u64 = 0xc0d0_5605;
const VIDIOC_REQBUFS: u64 = 0xc014_5608;
const VIDIOC_QUERYBUF: u64 = 0xc058_5609;
const VIDIOC_QBUF: u64 = 0xc058_560f;
const VIDIOC_EXPBUF: u64 = 0xc040_5610;
const VIDIOC_DQBUF: u64 = 0xc058_5611;
const VIDIOC_STREAMON: u64 = 0x4004_5612;
const VIDIOC_STREAMOFF: u64 = 0x4004_5613;
const VIDIOC_G_CTRL: u64 = 0xc008_561b;
const VIDIOC_DQEVENT: u64 = 0x8088_5659;
const VIDIOC_SUBSCRIBE_EVENT: u64 = 0x4020_565a;

#[repr(C)]
struct Capability {
    driver: [u8; 16],
    card: [u8; 32],
    bus_info: [u8; 32],
    version: u32,
    capabilities: u32,
    device_caps: u32,
    reserved: [u32; 3],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct PlanePixFormat {
    sizeimage: u32,
    bytesperline: u32,
    reserved: [u16; 6],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct PixFormatMplane {
    width: u32,
    height: u32,
    pixelformat: u32,
    field: u32,
    colorspace: u32,
    plane_fmt: [PlanePixFormat; 8],
    num_planes: u8,
    flags: u8,
    ycbcr_enc: u8,
    quantization: u8,
    xfer_func: u8,
    reserved: [u8; 7],
}

#[repr(C, align(8))]
union FormatUnion {
    pix_mp: PixFormatMplane,
    raw: [u8; 200],
}

#[repr(C)]
struct Format {
    type_: u32,
    fmt: FormatUnion,
}

#[repr(C)]
struct RequestBuffers {
    count: u32,
    type_: u32,
    memory: u32,
    capabilities: u32,
    flags: u8,
    reserved: [u8; 3],
}

#[repr(C)]
#[derive(Clone, Copy)]
union PlaneM {
    mem_offset: u32,
    userptr: u64,
    fd: i32,
}

#[repr(C)]
struct Plane {
    bytesused: u32,
    length: u32,
    m: PlaneM,
    data_offset: u32,
    reserved: [u32; 11],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Timeval {
    tv_sec: i64,
    tv_usec: i64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Timecode {
    type_: u32,
    flags: u32,
    frames: u8,
    seconds: u8,
    minutes: u8,
    hours: u8,
    userbits: [u8; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
union BufferM {
    offset: u32,
    userptr: u64,
    planes: *mut Plane,
    fd: i32,
}

#[repr(C)]
struct Buffer {
    index: u32,
    type_: u32,
    bytesused: u32,
    flags: u32,
    field: u32,
    timestamp: Timeval,
    timecode: Timecode,
    sequence: u32,
    memory: u32,
    m: BufferM,
    length: u32,
    reserved2: u32,
    request_fd: i32,
}

#[repr(C)]
struct ExportBuffer {
    type_: u32,
    index: u32,
    plane: u32,
    flags: u32,
    fd: i32,
    reserved: [u32; 11],
}

#[repr(C)]
struct EventSubscription {
    type_: u32,
    id: u32,
    flags: u32,
    reserved: [u32; 5],
}

#[repr(C, align(8))]
struct EventUnion([u8; 64]);

#[repr(C)]
struct Event {
    type_: u32,
    u: EventUnion,
    pending: u32,
    sequence: u32,
    timestamp: [i64; 2],
    id: u32,
    reserved: [u32; 8],
}

#[repr(C)]
struct Control {
    id: u32,
    value: i32,
}

const _: () = {
    assert!(std::mem::size_of::<Capability>() == 104);
    assert!(std::mem::size_of::<PixFormatMplane>() == 192);
    assert!(std::mem::size_of::<Format>() == 208);
    assert!(std::mem::size_of::<RequestBuffers>() == 20);
    assert!(std::mem::size_of::<Plane>() == 64);
    assert!(std::mem::size_of::<Buffer>() == 88);
    assert!(std::mem::size_of::<ExportBuffer>() == 64);
    assert!(std::mem::size_of::<EventSubscription>() == 32);
    assert!(std::mem::size_of::<Event>() == 136);
    assert!(std::mem::size_of::<Control>() == 8);
};

fn zeroed<T>() -> T {
    // SAFETY: only used for the plain-old-data kernel structs above, for which
    // all-zero is a valid (and the conventional initial) value.
    unsafe { std::mem::zeroed() }
}

// ---------------------------------------------------------------------------
// Device access
// ---------------------------------------------------------------------------

struct Dev {
    file: File,
}

impl Dev {
    fn open(path: &str) -> Result<Self, String> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(path)
            .map_err(|e| format!("open {path}: {e}"))?;
        Ok(Self { file })
    }

    fn fd(&self) -> RawFd {
        self.file.as_raw_fd()
    }

    fn ioctl<T>(&self, request: u64, arg: &mut T) -> io::Result<()> {
        loop {
            // SAFETY: `arg` points to a live, correctly sized kernel struct
            // for `request` (sizes pinned by the const assertions above).
            let r = unsafe { libc::ioctl(self.fd(), request as libc::c_ulong, arg as *mut T) };
            if r >= 0 {
                return Ok(());
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }

    fn stream(&self, on: bool, type_: u32) -> io::Result<()> {
        let mut t = type_ as libc::c_int;
        self.ioctl(
            if on {
                VIDIOC_STREAMON
            } else {
                VIDIOC_STREAMOFF
            },
            &mut t,
        )
    }

    fn request_buffers(&self, type_: u32, memory: u32, count: u32) -> Result<u32, String> {
        let mut rb: RequestBuffers = zeroed();
        rb.count = count;
        rb.type_ = type_;
        rb.memory = memory;
        self.ioctl(VIDIOC_REQBUFS, &mut rb)
            .map_err(|e| format!("VIDIOC_REQBUFS: {e}"))?;
        Ok(rb.count)
    }

    fn get_format(&self, type_: u32) -> Result<PixFormatMplane, String> {
        let mut f: Format = zeroed();
        f.type_ = type_;
        self.ioctl(VIDIOC_G_FMT, &mut f)
            .map_err(|e| format!("VIDIOC_G_FMT: {e}"))?;
        // SAFETY: the kernel filled the pix_mp member for a multiplanar type.
        Ok(unsafe { f.fmt.pix_mp })
    }

    fn set_format(&self, type_: u32, fmt: PixFormatMplane) -> Result<PixFormatMplane, String> {
        let mut f: Format = zeroed();
        f.type_ = type_;
        f.fmt.pix_mp = fmt;
        self.ioctl(VIDIOC_S_FMT, &mut f)
            .map_err(|e| format!("VIDIOC_S_FMT: {e}"))?;
        // SAFETY: as above.
        Ok(unsafe { f.fmt.pix_mp })
    }
}

/// One buffer's memory: mmap'd, and for decoded pictures also exported as a
/// dma-buf so the ISP can read it without a copy.
struct Mapped {
    ptr: *mut u8,
    len: usize,
    dmabuf: Option<OwnedFd>,
}

impl Mapped {
    fn slice(&self) -> &[u8] {
        // SAFETY: `ptr..ptr+len` is a live mapping owned by `self`.
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
    }

    fn slice_mut(&mut self) -> &mut [u8] {
        // SAFETY: as above, and `&mut self` is exclusive.
        unsafe { std::slice::from_raw_parts_mut(self.ptr, self.len) }
    }
}

impl Drop for Mapped {
    fn drop(&mut self) {
        // SAFETY: the mapping was created by mmap with this length.
        unsafe { libc::munmap(self.ptr.cast(), self.len) };
    }
}

/// A buffer descriptor with its single plane. Boxed so the plane pointer the
/// kernel follows stays valid.
struct Slot {
    buf: Buffer,
    plane: Plane,
}

impl Slot {
    fn new(type_: u32, memory: u32, index: u32) -> Box<Self> {
        let mut slot = Box::new(Slot {
            buf: zeroed(),
            plane: zeroed(),
        });
        slot.buf.type_ = type_;
        slot.buf.memory = memory;
        slot.buf.index = index;
        slot.buf.length = 1;
        let plane: *mut Plane = &mut slot.plane;
        slot.buf.m.planes = plane;
        slot
    }
}

impl Dev {
    fn qbuf(&self, slot: &mut Slot) -> io::Result<()> {
        self.ioctl(VIDIOC_QBUF, &mut slot.buf)
    }

    fn dqbuf(&self, slot: &mut Slot) -> io::Result<()> {
        self.ioctl(VIDIOC_DQBUF, &mut slot.buf)
    }

    /// Queue buffer `index` of `type_` (mmap memory) with no payload.
    fn requeue(&self, type_: u32, index: u32) -> Result<(), String> {
        let mut s = Slot::new(type_, MEMORY_MMAP, index);
        self.qbuf(&mut s)
            .map_err(|e| format!("VIDIOC_QBUF (requeue): {e}"))
    }

    fn map_buffers(&self, type_: u32, count: u32, export_dma: bool) -> Result<Vec<Mapped>, String> {
        let mut out = Vec::with_capacity(count as usize);
        for index in 0..count {
            let mut s = Slot::new(type_, MEMORY_MMAP, index);
            self.ioctl(VIDIOC_QUERYBUF, &mut s.buf)
                .map_err(|e| format!("VIDIOC_QUERYBUF: {e}"))?;
            let len = s.plane.length as usize;
            // SAFETY: mapping a V4L2 buffer at the offset the driver reported.
            let ptr = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    len,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_SHARED,
                    self.fd(),
                    s.plane.m.mem_offset as libc::off_t,
                )
            };
            if ptr == libc::MAP_FAILED {
                return Err(format!("mmap: {}", io::Error::last_os_error()));
            }
            let mut mapped = Mapped {
                ptr: ptr.cast(),
                len,
                dmabuf: None,
            };
            if export_dma {
                let mut eb: ExportBuffer = zeroed();
                eb.type_ = type_;
                eb.index = index;
                eb.plane = 0;
                eb.flags = (libc::O_CLOEXEC | libc::O_RDWR) as u32;
                self.ioctl(VIDIOC_EXPBUF, &mut eb)
                    .map_err(|e| format!("VIDIOC_EXPBUF: {e}"))?;
                // SAFETY: the kernel returned a fresh descriptor we now own.
                mapped.dmabuf = Some(unsafe { OwnedFd::from_raw_fd(eb.fd) });
            }
            out.push(mapped);
        }
        Ok(out)
    }
}

// ---------------------------------------------------------------------------
// Input
// ---------------------------------------------------------------------------

/// Where the transport stream comes from.
pub trait Source {
    fn raw_fd(&self) -> RawFd;
    /// `Ok(0)` is the end of the stream; `WouldBlock` means no data now.
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize>;
}

/// The camera's UDP stream.
pub struct UdpSource(UdpSocket);

impl UdpSource {
    pub fn bind(port: u16) -> Result<Self, String> {
        let socket =
            UdpSocket::bind(("0.0.0.0", port)).map_err(|e| format!("bind udp {port}: {e}"))?;
        socket
            .set_nonblocking(true)
            .map_err(|e| format!("udp nonblocking: {e}"))?;
        // A keyframe is a burst of datagrams; give the kernel room for a few.
        let size: libc::c_int = 1 << 20;
        // SAFETY: plain setsockopt on our own socket with a valid int.
        unsafe {
            libc::setsockopt(
                socket.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_RCVBUF,
                (&size as *const libc::c_int).cast(),
                std::mem::size_of::<libc::c_int>() as libc::socklen_t,
            );
        }
        Ok(Self(socket))
    }
}

impl Source for UdpSource {
    fn raw_fd(&self) -> RawFd {
        self.0.as_raw_fd()
    }

    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.recv(buf)
    }
}

/// A recorded transport stream, for offline tests and benchmarks.
pub struct FileSource(pub File);

impl Source for FileSource {
    fn raw_fd(&self) -> RawFd {
        self.0.as_raw_fd()
    }

    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        io::Read::read(&mut self.0, buf)
    }
}

// ---------------------------------------------------------------------------
// Geometry
// ---------------------------------------------------------------------------

/// Largest even size that fits the panel and keeps the picture's aspect ratio.
pub fn fit(src_w: u32, src_h: u32) -> (u32, u32) {
    let (src_w, src_h) = (src_w.max(1), src_h.max(1));
    let (w, h) = if u64::from(src_w) * u64::from(FRAME_H) > u64::from(src_h) * u64::from(FRAME_W) {
        (FRAME_W, FRAME_W * src_h / src_w)
    } else {
        (FRAME_H * src_w / src_h, FRAME_H)
    };
    ((w & !1).clamp(16, FRAME_W), (h & !1).clamp(16, FRAME_H))
}

/// Centre a `src_w` x `src_h` RGB565 picture (rows `stride` bytes apart) in a
/// black panel-sized frame.
pub fn compose(frame: &mut [u8], src: &[u8], src_w: u32, src_h: u32, stride: usize) {
    let (w, h) = (src_w.min(FRAME_W) as usize, src_h.min(FRAME_H) as usize);
    let x0 = (FRAME_W as usize - w) / 2;
    let y0 = (FRAME_H as usize - h) / 2;
    for row in 0..h {
        let from = row * stride;
        let to = ((y0 + row) * FRAME_W as usize + x0) * 2;
        if from + w * 2 <= src.len() && to + w * 2 <= frame.len() {
            frame[to..to + w * 2].copy_from_slice(&src[from..from + w * 2]);
        }
    }
}

// ---------------------------------------------------------------------------
// Pipeline
// ---------------------------------------------------------------------------

struct Isp {
    dev: Dev,
    outs: Vec<Mapped>,
    out_w: u32,
    out_h: u32,
    stride: usize,
    /// Decoder pictures the ISP can take at once (one OUTPUT slot each).
    slots: u32,
}

struct Pipeline {
    dec: Dev,
    inputs: Vec<Mapped>,
    free_inputs: Vec<u32>,
    pics: Vec<Mapped>,
    pic_fmt: PixFormatMplane,
    isp: Isp,
    /// Stream size the ISP was configured for.
    width: u32,
    height: u32,
    frame: Vec<u8>,
    restarts: u32,
}

/// Counters of one run.
#[derive(Debug, Default, Clone, Copy)]
pub struct Stats {
    pub pictures_in: u64,
    pub frames_out: u64,
    pub source_changes: u32,
}

impl Pipeline {
    fn open(width: u32, height: u32) -> Result<Self, String> {
        let dec = Dev::open(DECODER)?;
        let mut cap: Capability = zeroed();
        dec.ioctl(VIDIOC_QUERYCAP, &mut cap)
            .map_err(|e| format!("VIDIOC_QUERYCAP: {e}"))?;
        if cap.device_caps & CAP_VIDEO_M2M_MPLANE == 0 {
            return Err("the decoder device is not a multiplanar mem2mem device".into());
        }
        let mut sub: EventSubscription = zeroed();
        sub.type_ = EVENT_SOURCE_CHANGE;
        dec.ioctl(VIDIOC_SUBSCRIBE_EVENT, &mut sub)
            .map_err(|e| format!("subscribe to decoder events: {e}"))?;

        let mut input: PixFormatMplane = zeroed();
        input.pixelformat = PIX_H264;
        input.width = width;
        input.height = height;
        input.num_planes = 1;
        input.plane_fmt[0].sizeimage = 1 << 20;
        dec.set_format(TYPE_OUTPUT, input)?;
        let count = dec.request_buffers(TYPE_OUTPUT, MEMORY_MMAP, 6)?;
        let inputs = dec.map_buffers(TYPE_OUTPUT, count, false)?;
        let free_inputs = (0..count).collect();
        dec.stream(true, TYPE_OUTPUT)
            .map_err(|e| format!("start decoder input: {e}"))?;

        let (pics, pic_fmt) = Self::build_pictures(&dec)?;
        let isp = Isp::open(&pics, &pic_fmt, width, height)?;
        let mut pipeline = Pipeline {
            dec,
            inputs,
            free_inputs,
            pics,
            pic_fmt,
            isp,
            width,
            height,
            frame: vec![0; (FRAME_W * FRAME_H * 2) as usize],
            restarts: 0,
        };
        pipeline.start_capture()?;
        Ok(pipeline)
    }

    /// The decoder's picture queue: I420 buffers, exported as dma-bufs.
    fn build_pictures(dec: &Dev) -> Result<(Vec<Mapped>, PixFormatMplane), String> {
        let mut fmt = dec.get_format(TYPE_CAPTURE)?;
        fmt.pixelformat = PIX_YUV420; // I420, which the ISP reads
        dec.set_format(TYPE_CAPTURE, fmt)?;
        let fmt = dec.get_format(TYPE_CAPTURE)?;

        let mut min = Control {
            id: CID_MIN_BUFFERS_FOR_CAPTURE,
            value: 0,
        };
        // The decoder says how many pictures it must hold for reordering; two
        // more are in flight to the ISP. Before the stream is known it may say
        // nothing. CMA is only 64 MB, so no more than needed.
        let mut want = 8u32;
        if dec.ioctl(VIDIOC_G_CTRL, &mut min).is_ok() && min.value > 0 {
            want = want.max(min.value as u32 + 2);
        }
        let count = dec.request_buffers(TYPE_CAPTURE, MEMORY_MMAP, want)?;
        let pics = dec.map_buffers(TYPE_CAPTURE, count, true)?;
        Ok((pics, fmt))
    }

    fn start_capture(&mut self) -> Result<(), String> {
        for index in 0..self.pics.len() as u32 {
            self.dec.requeue(TYPE_CAPTURE, index)?;
        }
        self.dec
            .stream(true, TYPE_CAPTURE)
            .map_err(|e| format!("start decoder output: {e}"))
    }

    /// The decoder has parsed the stream's headers: it wants its picture queue
    /// built again (at the real size) before it delivers anything.
    fn restart_capture(&mut self) -> Result<(), String> {
        self.restarts += 1;
        // The ISP must not hold references to pictures that are about to go.
        self.isp.stop();
        let _ = self.dec.stream(false, TYPE_CAPTURE);
        self.pics.clear();
        self.dec.request_buffers(TYPE_CAPTURE, MEMORY_MMAP, 0)?;

        let (pics, fmt) = Self::build_pictures(&self.dec)?;
        let size_changed = fmt.width != self.pic_fmt.width
            || fmt.height != self.pic_fmt.height
            || fmt.plane_fmt[0].bytesperline != self.pic_fmt.plane_fmt[0].bytesperline;
        self.pics = pics;
        self.pic_fmt = fmt;
        if size_changed || self.pics.len() as u32 > self.isp.slots {
            self.width = fmt.width;
            self.height = fmt.height;
            self.isp = Isp::open(&self.pics, &self.pic_fmt, fmt.width, fmt.height)?;
        } else {
            self.isp.start()?;
        }
        self.start_capture()
    }

    /// Hand compressed pictures to the decoder while it has room.
    fn feed(&mut self, demux: &mut TsDemux, stats: &mut Stats) -> Result<(), String> {
        while !self.free_inputs.is_empty() && demux.pending() > 0 {
            let Some(au) = demux.pop() else { break };
            let index = *self.free_inputs.last().unwrap();
            let buffer = &mut self.inputs[index as usize];
            if au.data.len() > buffer.len {
                continue; // larger than the buffer: drop the picture
            }
            self.free_inputs.pop();
            buffer.slice_mut()[..au.data.len()].copy_from_slice(&au.data);
            let mut s = Slot::new(TYPE_OUTPUT, MEMORY_MMAP, index);
            s.plane.bytesused = au.data.len() as u32;
            self.dec
                .qbuf(&mut s)
                .map_err(|e| format!("queue decoder input: {e}"))?;
            stats.pictures_in += 1;
        }
        Ok(())
    }

    fn handle_events(&mut self, stats: &mut Stats) -> Result<(), String> {
        loop {
            let mut ev: Event = zeroed();
            if self.dec.ioctl(VIDIOC_DQEVENT, &mut ev).is_err() {
                return Ok(());
            }
            if ev.type_ == EVENT_SOURCE_CHANGE {
                stats.source_changes += 1;
                self.restart_capture()?;
            }
        }
    }

    /// Move everything the hardware has finished one step on. Returns false
    /// when the consumer asked to stop.
    fn dequeue_all(
        &mut self,
        sink: &mut dyn FnMut(&[u8]) -> bool,
        stats: &mut Stats,
    ) -> Result<bool, String> {
        // Decoder input buffers the hardware has finished with.
        loop {
            let mut s = Slot::new(TYPE_OUTPUT, MEMORY_MMAP, 0);
            if self.dec.dqbuf(&mut s).is_err() {
                break;
            }
            self.free_inputs.push(s.buf.index);
        }
        // Decoded pictures: straight to the ISP, by dma-buf.
        loop {
            let mut s = Slot::new(TYPE_CAPTURE, MEMORY_MMAP, 0);
            if self.dec.dqbuf(&mut s).is_err() {
                break;
            }
            let index = s.buf.index;
            if s.plane.bytesused == 0 || s.buf.flags & BUF_FLAG_LAST != 0 {
                self.dec.requeue(TYPE_CAPTURE, index)?; // empty marker: give it back
                continue;
            }
            let pic = &self.pics[index as usize];
            let fd = pic.dmabuf.as_ref().map_or(-1, AsRawFd::as_raw_fd);
            let mut q = Slot::new(TYPE_OUTPUT, MEMORY_DMABUF, index);
            q.plane.m.fd = fd;
            q.plane.length = pic.len as u32;
            q.plane.bytesused = s.plane.bytesused;
            self.isp
                .dev
                .qbuf(&mut q)
                .map_err(|e| format!("queue picture to the ISP: {e}"))?;
        }
        // Pictures the ISP has read: back to the decoder.
        loop {
            let mut s = Slot::new(TYPE_OUTPUT, MEMORY_DMABUF, 0);
            if self.isp.dev.dqbuf(&mut s).is_err() {
                break;
            }
            self.dec.requeue(TYPE_CAPTURE, s.buf.index)?;
        }
        // Scaled RGB565 frames.
        loop {
            let mut s = Slot::new(TYPE_CAPTURE, MEMORY_MMAP, 0);
            if self.isp.dev.dqbuf(&mut s).is_err() {
                break;
            }
            let index = s.buf.index;
            if s.plane.bytesused > 0 {
                let out = &self.isp.outs[index as usize];
                compose(
                    &mut self.frame,
                    out.slice(),
                    self.isp.out_w,
                    self.isp.out_h,
                    self.isp.stride,
                );
                stats.frames_out += 1;
                let go_on = sink(&self.frame);
                self.isp.dev.requeue(TYPE_CAPTURE, index)?;
                if !go_on {
                    return Ok(false);
                }
            } else {
                self.isp.dev.requeue(TYPE_CAPTURE, index)?;
            }
        }
        Ok(true)
    }
}

impl Isp {
    /// The image processor between decoder and consumer: pictures go in by
    /// dma-buf, come out scaled to fit the panel as RGB565.
    fn open(
        pics: &[Mapped],
        pic_fmt: &PixFormatMplane,
        width: u32,
        height: u32,
    ) -> Result<Self, String> {
        let dev = Dev::open(ISP)?;

        let mut input = *pic_fmt; // what the decoder writes
        input.width = width;
        input.height = height;
        input.num_planes = 1;
        // The conversion needs to know the colours; GoPro video is BT.709.
        if input.colorspace == 0 {
            input.colorspace = COLORSPACE_REC709;
            input.ycbcr_enc = YCBCR_ENC_709;
            input.quantization = QUANTIZATION_LIM_RANGE;
        }
        let accepted = dev.set_format(TYPE_OUTPUT, input)?;
        if accepted.plane_fmt[0].bytesperline != pic_fmt.plane_fmt[0].bytesperline {
            return Err(format!(
                "the ISP wants a different picture layout (stride {} vs {})",
                accepted.plane_fmt[0].bytesperline, pic_fmt.plane_fmt[0].bytesperline
            ));
        }

        let (out_w, out_h) = fit(width, height);
        let mut out: PixFormatMplane = zeroed();
        out.pixelformat = PIX_RGB565;
        out.width = out_w;
        out.height = out_h;
        out.num_planes = 1;
        dev.set_format(TYPE_CAPTURE, out)?;
        let out = dev.get_format(TYPE_CAPTURE)?;
        if out.pixelformat != PIX_RGB565 {
            return Err("the ISP cannot produce RGB565".into());
        }

        let slots = dev.request_buffers(TYPE_OUTPUT, MEMORY_DMABUF, pics.len() as u32)?;
        let count = dev.request_buffers(TYPE_CAPTURE, MEMORY_MMAP, 4)?;
        let outs = dev.map_buffers(TYPE_CAPTURE, count, false)?;
        let isp = Isp {
            dev,
            outs,
            out_w: out.width,
            out_h: out.height,
            stride: out.plane_fmt[0].bytesperline as usize,
            slots,
        };
        isp.start()?;
        Ok(isp)
    }

    fn start(&self) -> Result<(), String> {
        for index in 0..self.outs.len() as u32 {
            self.dev.requeue(TYPE_CAPTURE, index)?;
        }
        self.dev
            .stream(true, TYPE_OUTPUT)
            .and_then(|()| self.dev.stream(true, TYPE_CAPTURE))
            .map_err(|e| format!("start the ISP: {e}"))
    }

    fn stop(&self) {
        let _ = self.dev.stream(false, TYPE_OUTPUT);
        let _ = self.dev.stream(false, TYPE_CAPTURE);
    }
}

/// Why a run ended without producing frames.
#[derive(Debug)]
pub enum Failure {
    /// The stream is not H.264 (an HEVC preview): the hardware cannot decode it.
    UnsupportedCodec(String),
    Error(String),
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Failure::UnsupportedCodec(codec) => write!(f, "the stream is {codec}, not H.264"),
            Failure::Error(message) => f.write_str(message),
        }
    }
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Failure::Error(message)
    }
}

fn poll_fds(fds: &mut [libc::pollfd], timeout: Duration) {
    // SAFETY: `fds` is a valid slice of pollfd for the duration of the call.
    unsafe {
        libc::poll(
            fds.as_mut_ptr(),
            fds.len() as libc::nfds_t,
            timeout.as_millis() as libc::c_int,
        )
    };
}

/// Run the pipeline until `stop` is set, the source ends, or `sink` returns
/// false. `expected` is the stream size the camera was asked for; the decoder
/// corrects it by event if it differs. `assume_h264` skips waiting for the
/// stream's PMT (webcam mode is always H.264).
pub fn run(
    source: &mut dyn Source,
    expected: (u32, u32),
    assume_h264: bool,
    stop: &AtomicBool,
    sink: &mut dyn FnMut(&[u8]) -> bool,
) -> Result<Stats, Failure> {
    let mut demux = TsDemux::new();
    let mut stats = Stats::default();
    let mut chunk = vec![0u8; 188 * 256];
    let mut eof = false;
    let mut last_data = Instant::now();

    // The hardware is only opened once the stream is known to be H.264.
    let wait_started = Instant::now();
    loop {
        if stop.load(Ordering::Relaxed) {
            return Ok(stats);
        }
        match demux.codec() {
            Some(Codec::H264) => break,
            Some(other) => return Err(Failure::UnsupportedCodec(format!("{other:?}"))),
            None if assume_h264 && demux.pending() > 0 => break,
            None => {}
        }
        if wait_started.elapsed() > Duration::from_secs(8) {
            return Err(Failure::Error("no video in the stream".into()));
        }
        let mut fd = [libc::pollfd {
            fd: source.raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        }];
        poll_fds(&mut fd, Duration::from_millis(100));
        match source.read(&mut chunk) {
            Ok(0) => return Err(Failure::Error("the stream ended before any video".into())),
            Ok(n) => demux.feed(&chunk[..n]),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(Failure::Error(format!("read stream: {e}"))),
        }
    }

    let mut pipeline = Pipeline::open(expected.0, expected.1)?;
    let mut eof_at: Option<Instant> = None;
    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        pipeline.feed(&mut demux, &mut stats)?;

        let mut fds = [
            libc::pollfd {
                fd: source.raw_fd(),
                events: if !eof && demux.pending() < 4 {
                    libc::POLLIN
                } else {
                    0
                },
                revents: 0,
            },
            libc::pollfd {
                fd: pipeline.dec.fd(),
                events: libc::POLLIN | libc::POLLPRI,
                revents: 0,
            },
            libc::pollfd {
                fd: pipeline.isp.dev.fd(),
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        poll_fds(&mut fds, Duration::from_millis(20));

        if fds[0].revents & (libc::POLLIN | libc::POLLHUP) != 0 {
            // Drain what is there: a keyframe is many datagrams.
            for _ in 0..64 {
                match source.read(&mut chunk) {
                    Ok(0) => {
                        eof = true;
                        eof_at = Some(Instant::now());
                        demux.flush();
                        break;
                    }
                    Ok(n) => {
                        demux.feed(&chunk[..n]);
                        last_data = Instant::now();
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(e) => return Err(Failure::Error(format!("read stream: {e}"))),
                }
            }
        } else if !eof && demux.has_open() && last_data.elapsed() > Duration::from_millis(20) {
            demux.flush(); // quiet: the picture being assembled is complete
        }

        pipeline.handle_events(&mut stats)?;
        if !pipeline.dequeue_all(sink, &mut stats)? {
            break;
        }
        if let Some(at) = eof_at {
            if demux.pending() == 0 && at.elapsed() > Duration::from_secs(1) {
                break; // input ended; the hardware has had a second to finish
            }
        }
    }
    Ok(stats)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kernel_struct_layout_matches_videodev2() {
        assert_eq!(std::mem::size_of::<Format>(), 208);
        assert_eq!(std::mem::size_of::<Buffer>(), 88);
        assert_eq!(std::mem::size_of::<Plane>(), 64);
        assert_eq!(std::mem::size_of::<Event>(), 136);
        // Field offsets the kernel reads by.
        let buf: Buffer = zeroed();
        let base = &buf as *const Buffer as usize;
        assert_eq!(&buf.timestamp as *const _ as usize - base, 24);
        assert_eq!(&buf.memory as *const _ as usize - base, 60);
        assert_eq!(&buf.m as *const _ as usize - base, 64);
        assert_eq!(&buf.length as *const _ as usize - base, 72);
        let plane: Plane = zeroed();
        let base = &plane as *const Plane as usize;
        assert_eq!(&plane.m as *const _ as usize - base, 8);
        assert_eq!(&plane.data_offset as *const _ as usize - base, 16);
        let ev: Event = zeroed();
        let base = &ev as *const Event as usize;
        assert_eq!(&ev.pending as *const _ as usize - base, 72);
        let f: Format = zeroed();
        let base = &f as *const Format as usize;
        assert_eq!(&f.fmt as *const _ as usize - base, 8);
    }

    #[test]
    fn ioctl_numbers_encode_size_and_direction() {
        // _IOC(dir, 'V', nr, size): dir in bits 30-31, size in 16-29.
        fn ioc(dir: u64, nr: u64, size: usize) -> u64 {
            (dir << 30) | ((size as u64) << 16) | (u64::from(b'V') << 8) | nr
        }
        const R: u64 = 2;
        const W: u64 = 1;
        assert_eq!(
            VIDIOC_QUERYCAP,
            ioc(R, 0, std::mem::size_of::<Capability>())
        );
        assert_eq!(VIDIOC_G_FMT, ioc(R | W, 4, std::mem::size_of::<Format>()));
        assert_eq!(VIDIOC_S_FMT, ioc(R | W, 5, std::mem::size_of::<Format>()));
        assert_eq!(
            VIDIOC_REQBUFS,
            ioc(R | W, 8, std::mem::size_of::<RequestBuffers>())
        );
        assert_eq!(
            VIDIOC_QUERYBUF,
            ioc(R | W, 9, std::mem::size_of::<Buffer>())
        );
        assert_eq!(VIDIOC_QBUF, ioc(R | W, 15, std::mem::size_of::<Buffer>()));
        assert_eq!(
            VIDIOC_EXPBUF,
            ioc(R | W, 16, std::mem::size_of::<ExportBuffer>())
        );
        assert_eq!(VIDIOC_DQBUF, ioc(R | W, 17, std::mem::size_of::<Buffer>()));
        assert_eq!(VIDIOC_STREAMON, ioc(W, 18, 4));
        assert_eq!(VIDIOC_STREAMOFF, ioc(W, 19, 4));
        assert_eq!(
            VIDIOC_G_CTRL,
            ioc(R | W, 27, std::mem::size_of::<Control>())
        );
        assert_eq!(VIDIOC_DQEVENT, ioc(R, 89, std::mem::size_of::<Event>()));
        assert_eq!(
            VIDIOC_SUBSCRIBE_EVENT,
            ioc(W, 90, std::mem::size_of::<EventSubscription>())
        );
    }

    #[test]
    fn picture_fits_the_panel_keeping_its_aspect() {
        assert_eq!(fit(1280, 720), (302, 170)); // 16:9 is narrower than the panel
        assert_eq!(fit(1920, 1080), (302, 170));
        assert_eq!(fit(640, 170), (320, 85 & !1)); // very wide: width limited
        let (w, h) = fit(960, 720); // 4:3
        assert_eq!(h, 170);
        assert!(w % 2 == 0 && w <= 320);
    }

    #[test]
    fn compose_centres_the_picture_on_black() {
        let (w, h) = (4u32, 2u32);
        let stride = 16; // wider than the picture, as hardware strides are
        let mut src = vec![0u8; stride * h as usize];
        for row in 0..h as usize {
            for x in 0..w as usize * 2 {
                src[row * stride + x] = 0xff;
            }
        }
        let mut frame = vec![0u8; (FRAME_W * FRAME_H * 2) as usize];
        compose(&mut frame, &src, w, h, stride);
        let x0 = (FRAME_W - w) as usize / 2;
        let y0 = (FRAME_H - h) as usize / 2;
        let at = |x: usize, y: usize| frame[(y * FRAME_W as usize + x) * 2];
        assert_eq!(at(x0, y0), 0xff);
        assert_eq!(at(x0 + 3, y0 + 1), 0xff);
        assert_eq!(at(x0 - 1, y0), 0);
        assert_eq!(at(x0 + 4, y0), 0);
        assert_eq!(at(x0, y0 + 2), 0);
    }
}
