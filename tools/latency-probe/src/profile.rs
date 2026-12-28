//! What each run measures.

use nx_media::EncoderKind;
use nx_transport::TestNet;
use serde::Serialize;

pub type Rgb = [u8; 3];

#[derive(Clone, Copy)]
pub struct Profile {
    pub name: &'static str,
    pub encoder: EncoderKind,
    pub delay_ms: u32,
    pub loss_pct: f32,
    /// Capacity of the network. `None` for as much as there is.
    pub rate_bps: Option<u32>,
    /// Something moves on the screen all the time, so that the video runs at
    /// the rate of the monitor.
    pub moving: bool,
    /// Compares colours instead of taking times.
    pub colours: bool,
}

const LAN: Profile = Profile {
    name: "lan",
    encoder: EncoderKind::Hardware,
    delay_ms: 0,
    loss_pct: 0.0,
    rate_bps: None,
    moving: true,
    colours: false,
};

pub const PROFILES: [Profile; 7] = [
    LAN,
    Profile {
        name: "internet",
        delay_ms: 20,
        ..LAN
    },
    Profile {
        name: "loss",
        delay_ms: 20,
        loss_pct: 2.0,
        ..LAN
    },
    Profile {
        name: "slow",
        delay_ms: 40,
        rate_bps: Some(1_500_000),
        ..LAN
    },
    Profile {
        name: "software",
        encoder: EncoderKind::Software,
        ..LAN
    },
    Profile {
        name: "colours",
        moving: false,
        colours: true,
        ..LAN
    },
    Profile {
        name: "colours-software",
        encoder: EncoderKind::Software,
        moving: false,
        colours: true,
        ..LAN
    },
];

const COLOURS: [Rgb; 14] = [
    [0, 0, 0],
    [64, 64, 64],
    [128, 128, 128],
    [192, 192, 192],
    [255, 255, 255],
    [255, 0, 0],
    [0, 255, 0],
    [0, 0, 255],
    [255, 255, 0],
    [0, 255, 255],
    [255, 0, 255],
    [200, 100, 50],
    [60, 120, 180],
    [230, 180, 150],
];

impl Profile {
    pub fn net(&self) -> TestNet {
        TestNet {
            delay_ms: self.delay_ms,
            loss_pct: self.loss_pct,
            rate_bps: self.rate_bps,
            loopback_only: true,
            relay_only: false,
            relay_ca: None,
            cut: None,
        }
    }

    pub fn plan(&self, target: [u16; 2]) -> Plan {
        Plan {
            samples: 200,
            warm_up_ms: 3000,
            timeout_ms: 2000,
            budget_ms: 52_000,
            gap_ms: [40, 160],
            target,
            colours: if self.colours { &COLOURS } else { &[] },
        }
    }
}

/// Orders for the page. `probe.ts` explains each one.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub samples: usize,
    pub warm_up_ms: u32,
    pub timeout_ms: u32,
    pub budget_ms: u32,
    pub gap_ms: [u32; 2],
    pub target: [u16; 2],
    pub colours: &'static [Rgb],
}

/// Colour of the window after that many clicks: one bit of the count, modulo
/// 8, for each component. They are far apart, so no loss of quality can turn
/// one into another.
pub fn colour_after(clicks: usize) -> Rgb {
    [4, 2, 1].map(|bit| if clicks & bit == 0 { 40 } else { 215 })
}
