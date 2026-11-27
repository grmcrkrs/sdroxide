//! Utility RTTY broadcasts: stations outside the amateur service whose
//! shift, speed and polarity differ from ham RTTY, so picking one sets all of
//! them along with the dial.
//!
//! Only long-standing, publicly scheduled services are listed. Deutscher
//! Wetterdienst (Pinneberg) has broadcast marine weather in 50 baud, 450 Hz
//! RTTY on these frequencies for decades, as given in its published radio
//! schedule. Frequencies are the assigned (centre) frequency; polarity can
//! still vary with the receiver, which is what RV and AUTO are for.

/// One utility RTTY transmitter on one frequency.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UtilityRttyStation {
    pub call: &'static str,
    pub name: &'static str,
    /// ISO 3166 alpha-3 country code.
    pub country: &'static str,
    /// Assigned (centre) frequency, kHz.
    pub khz: f64,
    pub baud: f32,
    pub shift_hz: f32,
    /// Start with mark and space swapped.
    pub reverse: bool,
    pub note: &'static str,
}

impl UtilityRttyStation {
    /// The USB dial that puts the centre on the standard RTTY tone pair.
    pub fn dial_hz(&self) -> f64 {
        self.khz * 1000.0 - f64::from(crate::RTTY_CENTER_HZ)
    }
}

const fn dwd(call: &'static str, khz: f64) -> UtilityRttyStation {
    UtilityRttyStation {
        call,
        name: "DWD Pinneberg",
        country: "DEU",
        khz,
        baud: 50.0,
        shift_hz: 450.0,
        reverse: false,
        note: "Deutscher Wetterdienst marine weather, around the clock",
    }
}

/// ZSJ, the South African meteorological broadcast from Cape Town: 75 baud
/// with a narrow 170 Hz shift, on a twice-daily schedule rather than around
/// the clock, as given in William Hepburn's worldwide RATT list at the DX
/// Info Centre.
const fn zsj(khz: f64, note: &'static str) -> UtilityRttyStation {
    UtilityRttyStation {
        call: "ZSJ",
        name: "Cape Town",
        country: "ZAF",
        khz,
        baud: 75.0,
        shift_hz: 170.0,
        reverse: false,
        note,
    }
}

pub const UTILITY_RTTY_STATIONS: &[UtilityRttyStation] = &[
    dwd("DDH47", 147.3),
    dwd("DDK2", 4583.0),
    dwd("DDH7", 7646.0),
    dwd("DDK9", 10_100.8),
    dwd("DDH9", 11_039.0),
    dwd("DDH8", 14_467.3),
    zsj(4_014.0, "South African meteo broadcast, 1700 UTC"),
    zsj(7_508.0, "South African meteo broadcast, 0915 and 1700 UTC"),
    zsj(13_538.0, "South African meteo broadcast, 0915 and 1700 UTC"),
    zsj(18_238.0, "South African meteo broadcast, 0915 UTC"),
];
