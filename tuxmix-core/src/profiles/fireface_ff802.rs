// SPDX-License-Identifier: MIT AND ISC
// Copyright (c) 2026 Ismaïl Bahloul
// Channel table derived from oscmix `device_ff802.c`:
// Copyright (c) 2023-2024 Michael Forney, ISC license (see
// `LICENSES/oscmix-ISC.txt`).
// Taken from the charlysound/oscmix-ufxplus-linux fork of oscmix.

//! Fireface 802 channel topology, for the simulation and the
//! experimental class-compliant backend (`crate::cc_device`). Generated from oscmix's table for the unit (the charlysound fork: upstream's table for this unit gives no gain or reference-level ranges),
//! by `tools/profiles/gen_oscmix_profiles.py`; edit the generator, not
//! this file. Not checked on a unit.
//!
//! USB IDs: bsteinheber/fireface802-cc, seen on an original 802 (the 802 FS
//! has others). AN1-8 also have a reference level switch, left out because
//! the sources disagree on its order (see `crate::cc_device`).

use crate::channel::ChannelType;
use crate::profile::{
    ControlProtocol, DeviceFeatures, DeviceProfile, GainRange, InputCaps, InputSpec,
    OutputPairSpec, Support, UsbIdentity,
};

pub const PROFILE: DeviceProfile = DeviceProfile {
    id: "ff802",
    card_substring: "Fireface 802",
    model_name: "Fireface 802",
    inputs: &[
        InputSpec::new(
            "AN1",
            ChannelType::Line,
            InputCaps {
                gain: Some(GainRange::db(0, 12)),
                eq: true,
                ..InputCaps::NONE
            },
        ),
        InputSpec::new(
            "AN2",
            ChannelType::Line,
            InputCaps {
                gain: Some(GainRange::db(0, 12)),
                eq: true,
                ..InputCaps::NONE
            },
        ),
        InputSpec::new(
            "AN3",
            ChannelType::Line,
            InputCaps {
                gain: Some(GainRange::db(0, 12)),
                eq: true,
                ..InputCaps::NONE
            },
        ),
        InputSpec::new(
            "AN4",
            ChannelType::Line,
            InputCaps {
                gain: Some(GainRange::db(0, 12)),
                eq: true,
                ..InputCaps::NONE
            },
        ),
        InputSpec::new(
            "AN5",
            ChannelType::Line,
            InputCaps {
                gain: Some(GainRange::db(0, 12)),
                eq: true,
                ..InputCaps::NONE
            },
        ),
        InputSpec::new(
            "AN6",
            ChannelType::Line,
            InputCaps {
                gain: Some(GainRange::db(0, 12)),
                eq: true,
                ..InputCaps::NONE
            },
        ),
        InputSpec::new(
            "AN7",
            ChannelType::Line,
            InputCaps {
                gain: Some(GainRange::db(0, 12)),
                eq: true,
                ..InputCaps::NONE
            },
        ),
        InputSpec::new(
            "AN8",
            ChannelType::Line,
            InputCaps {
                gain: Some(GainRange::db(0, 12)),
                eq: true,
                ..InputCaps::NONE
            },
        ),
        InputSpec::new(
            "AN9",
            ChannelType::Mic,
            InputCaps {
                phantom: true,
                hi_z: true,
                eq: true,
                ..InputCaps::NONE
            },
        ),
        InputSpec::new(
            "AN10",
            ChannelType::Mic,
            InputCaps {
                phantom: true,
                hi_z: true,
                eq: true,
                ..InputCaps::NONE
            },
        ),
        InputSpec::new(
            "AN11",
            ChannelType::Mic,
            InputCaps {
                phantom: true,
                hi_z: true,
                eq: true,
                ..InputCaps::NONE
            },
        ),
        InputSpec::new(
            "AN12",
            ChannelType::Mic,
            InputCaps {
                phantom: true,
                hi_z: true,
                eq: true,
                ..InputCaps::NONE
            },
        ),
        InputSpec::new(
            "AES L",
            ChannelType::AES,
            InputCaps {
                eq: true,
                ..InputCaps::NONE
            },
        ),
        InputSpec::new(
            "AES R",
            ChannelType::AES,
            InputCaps {
                eq: true,
                ..InputCaps::NONE
            },
        ),
        InputSpec::new(
            "ADAT1",
            ChannelType::ADAT,
            InputCaps {
                eq: true,
                ..InputCaps::NONE
            },
        ),
        InputSpec::new(
            "ADAT2",
            ChannelType::ADAT,
            InputCaps {
                eq: true,
                ..InputCaps::NONE
            },
        ),
        InputSpec::new(
            "ADAT3",
            ChannelType::ADAT,
            InputCaps {
                eq: true,
                ..InputCaps::NONE
            },
        ),
        InputSpec::new(
            "ADAT4",
            ChannelType::ADAT,
            InputCaps {
                eq: true,
                ..InputCaps::NONE
            },
        ),
        InputSpec::new(
            "ADAT5",
            ChannelType::ADAT,
            InputCaps {
                eq: true,
                ..InputCaps::NONE
            },
        ),
        InputSpec::new(
            "ADAT6",
            ChannelType::ADAT,
            InputCaps {
                eq: true,
                ..InputCaps::NONE
            },
        ),
        InputSpec::new(
            "ADAT7",
            ChannelType::ADAT,
            InputCaps {
                eq: true,
                ..InputCaps::NONE
            },
        ),
        InputSpec::new(
            "ADAT8",
            ChannelType::ADAT,
            InputCaps {
                eq: true,
                ..InputCaps::NONE
            },
        ),
        InputSpec::new(
            "ADAT9",
            ChannelType::ADAT,
            InputCaps {
                eq: true,
                ..InputCaps::NONE
            },
        ),
        InputSpec::new(
            "ADAT10",
            ChannelType::ADAT,
            InputCaps {
                eq: true,
                ..InputCaps::NONE
            },
        ),
        InputSpec::new(
            "ADAT11",
            ChannelType::ADAT,
            InputCaps {
                eq: true,
                ..InputCaps::NONE
            },
        ),
        InputSpec::new(
            "ADAT12",
            ChannelType::ADAT,
            InputCaps {
                eq: true,
                ..InputCaps::NONE
            },
        ),
        InputSpec::new(
            "ADAT13",
            ChannelType::ADAT,
            InputCaps {
                eq: true,
                ..InputCaps::NONE
            },
        ),
        InputSpec::new(
            "ADAT14",
            ChannelType::ADAT,
            InputCaps {
                eq: true,
                ..InputCaps::NONE
            },
        ),
        InputSpec::new(
            "ADAT15",
            ChannelType::ADAT,
            InputCaps {
                eq: true,
                ..InputCaps::NONE
            },
        ),
        InputSpec::new(
            "ADAT16",
            ChannelType::ADAT,
            InputCaps {
                eq: true,
                ..InputCaps::NONE
            },
        ),
    ],
    outputs: &[
        OutputPairSpec::with_ref_levels("AN1", "AN2", "AN1/2", &["-10dBV", "+4dBu", "Hi Gain"]),
        OutputPairSpec::with_ref_levels("AN3", "AN4", "AN3/4", &["-10dBV", "+4dBu", "Hi Gain"]),
        OutputPairSpec::with_ref_levels("AN5", "AN6", "AN5/6", &["-10dBV", "+4dBu", "Hi Gain"]),
        OutputPairSpec::with_ref_levels("AN7", "AN8", "AN7/8", &["-10dBV", "+4dBu", "Hi Gain"]),
        OutputPairSpec::new("PH9", "PH10", "PH9/10"),
        OutputPairSpec::new("PH11", "PH12", "PH11/12"),
        OutputPairSpec::new("AES L", "AES R", "AES"),
        OutputPairSpec::new("ADAT1", "ADAT2", "ADAT1/2"),
        OutputPairSpec::new("ADAT3", "ADAT4", "ADAT3/4"),
        OutputPairSpec::new("ADAT5", "ADAT6", "ADAT5/6"),
        OutputPairSpec::new("ADAT7", "ADAT8", "ADAT7/8"),
        OutputPairSpec::new("ADAT9", "ADAT10", "ADAT9/10"),
        OutputPairSpec::new("ADAT11", "ADAT12", "ADAT11/12"),
        OutputPairSpec::new("ADAT13", "ADAT14", "ADAT13/14"),
        OutputPairSpec::new("ADAT15", "ADAT16", "ADAT15/16"),
    ],
    // TotalMix's Main is not documented in the source table; the first
    // pair stands in for it.
    main_pair: Some(0),
    usb: &[
        UsbIdentity::vendor_mode(0x2a39, 0x3fcd),
        UsbIdentity::class_compliant(0x0424, 0x3fdd),
    ],
    protocol: ControlProtocol::Latter { refresh: 0x0812 },
    features: DeviceFeatures {
        durec: false,
        room_eq: false,
        mix_volume_only: true,
    },
    support: Support::SimulationOnly,
    source: "oscmix device_ff802.c (https://github.com/charlysound/oscmix-ufxplus-linux)",
};
