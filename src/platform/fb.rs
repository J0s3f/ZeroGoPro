// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright © 2026 Josef H.B. Schneider <git@netpage.dk>
//! Linux framebuffer (RGB565) with a software back buffer.
//!
//! Cardputer Zero: 320x170, 16 bpp, 640-byte stride, `/dev/fb_lcd`.

use std::ffi::CString;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

const FBIOGET_VSCREENINFO: libc::c_ulong = 0x4600;
const FBIOGET_FSCREENINFO: libc::c_ulong = 0x4602;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct FbBitfield {
    offset: u32,
    length: u32,
    msb_right: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct FbVarScreeninfo {
    xres: u32,
    yres: u32,
    xres_virtual: u32,
    yres_virtual: u32,
    xoffset: u32,
    yoffset: u32,
    bits_per_pixel: u32,
    grayscale: u32,
    red: FbBitfield,
    green: FbBitfield,
    blue: FbBitfield,
    transp: FbBitfield,
    nonstd: u32,
    activate: u32,
    height: u32,
    width: u32,
    accel_flags: u32,
    pixclock: u32,
    left_margin: u32,
    right_margin: u32,
    upper_margin: u32,
    lower_margin: u32,
    hsync_len: u32,
    vsync_len: u32,
    sync: u32,
    vmode: u32,
    rotate: u32,
    colorspace: u32,
    reserved: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct FbFixScreeninfo {
    id: [u8; 16],
    smem_start: libc::c_ulong,
    smem_len: u32,
    type_: u32,
    type_aux: u32,
    visual: u32,
    xpanstep: u16,
    ypanstep: u16,
    ywrapstep: u16,
    line_length: u32,
    mmio_start: libc::c_ulong,
    mmio_len: u32,
    accel: u32,
    capabilities: u16,
    reserved: [u16; 2],
}

impl Default for FbFixScreeninfo {
    fn default() -> Self {
        // SAFETY: all fields are plain integers and byte arrays; zero is valid.
        unsafe { std::mem::zeroed() }
    }
}

pub struct Framebuffer {
    fd: libc::c_int,
    ptr: *mut u8,
    mapped_len: usize,
    pub width: usize,
    pub height: usize,
    stride_pixels: usize,
    device: PathBuf,
    back: Vec<u16>,
}

impl Framebuffer {
    pub fn open(path: Option<&Path>) -> io::Result<Self> {
        let device = path.map(Path::to_path_buf).unwrap_or_else(default_device);
        let c_path = CString::new(device.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "bad framebuffer path"))?;
        let fd = unsafe { libc::open(c_path.as_ptr(), libc::O_RDWR) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let mut var = FbVarScreeninfo::default();
        let mut fix = FbFixScreeninfo::default();
        if unsafe { libc::ioctl(fd, FBIOGET_VSCREENINFO, &mut var) } < 0 {
            let error = io::Error::last_os_error();
            unsafe { libc::close(fd) };
            return Err(error);
        }
        if unsafe { libc::ioctl(fd, FBIOGET_FSCREENINFO, &mut fix) } < 0 {
            let error = io::Error::last_os_error();
            unsafe { libc::close(fd) };
            return Err(error);
        }
        if var.bits_per_pixel != 16 {
            let error = io::Error::new(
                io::ErrorKind::Unsupported,
                format!(
                    "{} is {} bpp; ZeroGoPro needs a 16 bpp RGB565 framebuffer",
                    device.display(),
                    var.bits_per_pixel
                ),
            );
            unsafe { libc::close(fd) };
            return Err(error);
        }
        if var.red.offset != 11 || var.green.offset != 5 || var.blue.offset != 0 {
            let error = io::Error::new(
                io::ErrorKind::Unsupported,
                format!(
                    "{} is not RGB565 (R{} G{} B{})",
                    device.display(),
                    var.red.offset,
                    var.green.offset,
                    var.blue.offset
                ),
            );
            unsafe { libc::close(fd) };
            return Err(error);
        }
        let width = var.xres as usize;
        let height = var.yres as usize;
        let mapped_len = (fix.line_length as usize).saturating_mul(var.yres_virtual as usize);
        if width == 0 || height == 0 || mapped_len == 0 {
            unsafe { libc::close(fd) };
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "framebuffer reports a zero size",
            ));
        }
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                mapped_len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd,
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            let error = io::Error::last_os_error();
            unsafe { libc::close(fd) };
            return Err(error);
        }
        let stride_pixels = fix.line_length as usize / 2;
        Ok(Self {
            fd,
            ptr: ptr as *mut u8,
            mapped_len,
            width,
            height,
            stride_pixels,
            device,
            back: vec![0; width * height],
        })
    }

    pub fn device(&self) -> &Path {
        &self.device
    }

    pub fn back_buffer(&self) -> &[u16] {
        &self.back
    }

    pub fn back_buffer_mut(&mut self) -> &mut [u16] {
        &mut self.back
    }

    /// Copy the complete back buffer to the panel. One memcpy per row keeps
    /// tearing down without needing double buffering in the driver.
    pub fn present(&mut self) {
        if self.stride_pixels == self.width {
            let bytes = self.back.len() * 2;
            unsafe {
                std::ptr::copy_nonoverlapping(
                    self.back.as_ptr() as *const u8,
                    self.ptr,
                    bytes.min(self.mapped_len),
                );
            }
            return;
        }
        for row in 0..self.height {
            let src = row * self.width;
            let dst_row = row.min((self.mapped_len / (self.stride_pixels * 2)).saturating_sub(1));
            let dst = dst_row * self.stride_pixels * 2;
            let bytes = self.width * 2;
            if dst + bytes <= self.mapped_len {
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        self.back.as_ptr().add(src) as *const u8,
                        self.ptr.add(dst),
                        bytes,
                    );
                }
            }
        }
    }
}

impl Drop for Framebuffer {
    fn drop(&mut self) {
        unsafe {
            if !self.ptr.is_null() {
                libc::munmap(self.ptr as *mut libc::c_void, self.mapped_len);
            }
            if self.fd >= 0 {
                libc::close(self.fd);
            }
        }
    }
}

fn default_device() -> PathBuf {
    for candidate in ["/dev/fb_lcd", "/dev/fb0"] {
        if Path::new(candidate).exists() {
            return PathBuf::from(candidate);
        }
    }
    PathBuf::from("/dev/fb0")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn struct_sizes_match_linux_fb() {
        // These are the ABI layouts consumed by the kernel ioctls.
        assert_eq!(std::mem::size_of::<FbVarScreeninfo>(), 160);
        assert_eq!(std::mem::size_of::<FbFixScreeninfo>(), 80);
    }
}
