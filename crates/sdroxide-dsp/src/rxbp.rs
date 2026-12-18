//! Receive speaker-audio bandpass (see `sdroxide_types::AfBandpass`): a
//! two-pole high-pass cascaded with a two-pole low-pass on the listener
//! audio, behind everything else in the chain. SDR# popularised the control:
//! the demodulator's IF filter is a brick-wall FIR — sharp edges, and sharp
//! edges ring — while this pair of biquads has gentle twelve-dB slopes, so it
//! trims rumble and hiss without adding the edge response back.
//!
//! Butterworth Q (0.707) keeps the passband flat; there is no resonance peak
//! at either corner. Voice and broadcast modes only, by the operator's choice
//! of where the engine applies it — a digital mode's decoder wants the
//! passband exactly as it arrived.

use crate::eq::Biquad;
use sdroxide_types::BiquadCoeffs;

/// One channel's high-pass + low-pass cascade. The coefficients are retuned
/// in place ([`Biquad::set`]), so the operator can click through the presets
/// mid-QSO without the click a rebuilt filter would make.
struct Channel {
    hp: Biquad,
    lp: Biquad,
}

impl Channel {
    fn new() -> Self {
        Channel { hp: Biquad::new(), lp: Biquad::new() }
    }

    fn configure(&mut self, lo_hz: f32, hi_hz: f32, rate: f64) {
        const BUTTERWORTH_Q: f64 = std::f64::consts::FRAC_1_SQRT_2;
        self.hp.set(BiquadCoeffs::highpass(lo_hz as f64, BUTTERWORTH_Q, rate));
        self.lp.set(BiquadCoeffs::lowpass(hi_hz as f64, BUTTERWORTH_Q, rate));
    }

    fn reset(&mut self) {
        self.hp.reset();
        self.lp.reset();
    }

    fn process(&mut self, audio: &mut [f32]) {
        for s in audio.iter_mut() {
            *s = self.lp.process(self.hp.process(*s));
        }
    }
}

/// The stereo-capable pair. Mono audio uses the left channel alone.
pub struct RxBandpass {
    left: Channel,
    right: Channel,
    /// The (lo, hi, rate) the channels are currently tuned for: retuning is
    /// cheap but pointless when nothing moved, and the engine offers a new
    /// configuration every block.
    tuned: Option<(f32, f32, f64)>,
}

impl RxBandpass {
    pub fn new() -> Self {
        RxBandpass { left: Channel::new(), right: Channel::new(), tuned: None }
    }

    /// Run `audio` (and `side` when stereo) through the filter, retuning only
    /// when the edges or the rate changed since the last block.
    pub fn process(
        &mut self,
        audio: &mut [f32],
        side: Option<&mut [f32]>,
        lo_hz: f32,
        hi_hz: f32,
        rate: f64,
    ) {
        let want = (lo_hz, hi_hz, rate);
        if self.tuned != Some(want) {
            self.left.configure(lo_hz, hi_hz, rate);
            self.right.configure(lo_hz, hi_hz, rate);
            self.tuned = Some(want);
        }
        self.left.process(audio);
        if let Some(s) = side {
            self.right.process(s);
        }
    }

    /// Forget both channels' delay lines — a mode switch or a fresh tune
    /// should not carry the ring-out of what the receiver was doing before.
    pub fn reset(&mut self) {
        self.left.reset();
        self.right.reset();
    }
}

impl Default for RxBandpass {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(freq: f64, rate: f64, n: usize) -> Vec<f32> {
        (0..n)
            .map(|i| (2.0 * std::f64::consts::PI * freq * i as f64 / rate).sin() as f32)
            .collect()
    }

    fn rms(audio: &[f32]) -> f32 {
        (audio.iter().map(|s| s * s).sum::<f32>() / audio.len() as f32).sqrt()
    }

    #[test]
    fn passband_keeps_midband_kills_edges() {
        let rate = 48_000.0;
        let (lo, hi) = (200.0, 3000.0);
        let n = 9600;
        // Skip the transient: measure the second half of each block.
        let half = n / 2;

        let mut bp = RxBandpass::new();

        let mut mid = tone(1000.0, rate, n);
        bp.process(&mut mid, None, lo, hi, rate);
        let mid_rms = rms(&mid[half..]);

        let mut low = tone(50.0, rate, n);
        bp.process(&mut low, None, lo, hi, rate);
        let low_rms = rms(&low[half..]);

        let mut high = tone(8000.0, rate, n);
        bp.process(&mut high, None, lo, hi, rate);
        let high_rms = rms(&high[half..]);

        assert!(mid_rms > 0.6, "midband passes: {mid_rms}");
        assert!(low_rms < mid_rms * 0.1, "50 Hz is cut: {low_rms} vs {mid_rms}");
        assert!(high_rms < mid_rms * 0.1, "8 kHz is cut: {high_rms} vs {mid_rms}");
    }
}
