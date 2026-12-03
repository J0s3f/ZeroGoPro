// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright © 2026 Josef H.B. Schneider <git@netpage.dk>
//! ZeroGoPro — a keyboard-driven GoPro remote for the Cardputer Zero.
//!
//! The crate is split so every non-hardware layer (HTTP, camera model, config,
//! UI layout) is testable on a normal desktop. Hardware access (framebuffer,
//! evdev) is Linux-only and lives in [`platform`].

pub mod api;
pub mod config;
pub mod http;
pub mod keymap;
pub mod model;
pub mod png;
pub mod ts;
pub mod ui;

#[cfg(target_os = "linux")]
pub mod ble;

#[cfg(target_os = "linux")]
pub mod platform;

#[cfg(target_os = "linux")]
pub mod preview;

#[cfg(all(target_os = "linux", target_pointer_width = "64"))]
pub mod v4l2;

#[cfg(target_os = "linux")]
pub mod worker;

#[cfg(target_os = "linux")]
pub mod runtime;

pub mod app;
