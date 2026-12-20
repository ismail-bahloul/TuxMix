// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Ismaïl Bahloul

use thiserror::Error;

use crate::profiles::babyface_pro::eq_slots;

/// Errors that can occur during device discovery or control.
#[derive(Error, Debug)]
pub enum Error {
    #[error("No RME device found matching: {model}")]
    DeviceNotFound { model: String },

    #[error("ALSA error: {0}")]
    #[cfg(feature = "alsa")]
    Alsa(#[from] alsa::Error),

    #[error("USB error: {0}")]
    #[cfg(feature = "usb")]
    Usb(#[from] tuxmix_usb::DeviceError),

    #[error("Mixer element not found: {0}")]
    MixerElementNotFound(String),

    /// A card was found whose name matched, but whose mixer is neither
    /// grammar the ALSA backend knows — neither `snd-usb-babyface-pro`
    /// (proprietary) nor stock `snd-usb-audio` on the class-compliant
    /// personality. Both are supported, so in practice this means some
    /// *other* card whose name happens to contain the profile's
    /// `card_substring`, or a driver too old to expose the sentinel
    /// controls. Distinct from [`Error::DeviceNotFound`] so the UI can
    /// say what to actually do about it.
    #[error(
        "{card}: found, but its mixer matches neither grammar TuxMix \
             knows (missing: {missing}). If this really is a Babyface Pro, \
             try switching personality — hold SELECT + DIM while plugging \
             power toggles between proprietary and Class Compliant mode."
    )]
    UnsupportedDeviceMode { card: String, missing: String },

    /// The backend shows the unit and writes nothing to it.
    #[error("{model} is read-only for now: TuxMix shows it and writes nothing to it")]
    ReadOnly { model: String },

    #[error("Invalid channel: {0}")]
    InvalidChannel(String),

    /// The unit has no DSP room for another EQ: the kernel driver answers
    /// ENOSPC. The EQ stays off. The message gives the limit of every rate:
    /// the ALSA backend does not know which one the unit runs at.
    #[error(
        "No room for this EQ: the unit runs {} mono EQs up to 48 kHz, {} up to 96 kHz, {} above, \
         and a stereo channel takes two. Switch another one off first.",
        eq_slots(48_000),
        eq_slots(96_000),
        eq_slots(192_000)
    )]
    EqNoRoom,

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Scene captured on '{scene_model}' cannot be applied to '{device_model}'")]
    SceneModelMismatch {
        scene_model: String,
        device_model: String,
    },
}
