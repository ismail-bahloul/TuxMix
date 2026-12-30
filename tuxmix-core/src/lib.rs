// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Ismaïl Bahloul

//! `tuxmix-core` — Abstraction layer for RME audio interfaces on Linux.
//!
//! This crate provides a hardware-agnostic interface for controlling
//! RME audio interfaces through ALSA mixer controls.
//!
//! # Design
//!
//! The main entrypoint is the [`RmeDevice`] trait, implemented by each
//! supported RME interface (e.g. [`BabyfacePro`]).
//!
//! A device exposes:
//! - [`InputChannel`]s (physical hardware inputs)
//! - [`PlaybackChannel`]s (software playback streams)
//! - Global [`DeviceSettings`] (clock, SPDIF, etc.)

#[cfg(feature = "alsa")]
pub mod babyface;
pub mod babyface_meters;
#[cfg(feature = "alsa")]
pub(crate) mod capture_meter;
pub mod cc_device;
pub mod cc_sysex;
pub mod channel;
pub(crate) mod curves;
pub mod cpu_awake;
pub mod device;
#[cfg(feature = "alsa")]
mod driver_meters;
pub mod eq_presets;
pub mod host_fx;
pub mod error;
pub mod latter;
#[cfg(feature = "alsa")]
pub mod mixer;
pub mod mock;
pub mod panel;
pub mod profile;
pub mod profiles;
pub mod pw_clock;
pub mod pw_meter;
#[cfg(feature = "alsa")]
pub mod replug;
pub mod scene;
pub mod ucx_device;
pub mod ucx_hwdep;
#[cfg(feature = "alsa")]
mod unit_meters;
#[cfg(feature = "usb")]
pub mod usb;
pub mod usb_ids;

#[cfg(feature = "alsa")]
pub use babyface::BabyfacePro;
pub use channel::{
    ChannelId, ChannelType, InputChannel, OutputChannel, PlaybackChannel, Sensitivity,
};
pub use device::{DeviceSettings, PanelSelect, RmeDevice};
pub use error::Error;
#[cfg(feature = "alsa")]
pub use mixer::AlsaMixer;
pub use mock::MockBabyfacePro;
pub use scene::Scene;
pub use ucx_device::FirefaceUcx;
#[cfg(feature = "usb")]
pub use usb::BabyfaceProUsb;
