//! Manual notch bank — SDR#-style operator-placed tone killers.
//!
//! A cascade of independent biquad notches, each with its own centre
//! frequency, width and depth. Unlike the adaptive auto-notch (which finds
//! constant tones itself but also eats sustained programme content), these
//! sit exactly where the operator put them and touch nothing else — the right
//! tool for whistles the ANC misses or music the ANC would eat.
//!
//! Depth is implemented as a dry/notched mix per stage rather than a shallower
//! biquad: the RBJ notch's rejection at its centre is infinite by design, so
//! partial depth is most honestly a wet/dry blend, and the width control then
//! means the same thing at every depth.

use std::f64::consts::PI;

/// One operator-placed notch: centre frequency, width and depth.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NotchSpec {
    /// Centre frequency in Hz, in the audio the bank runs on.
    pub freq_hz: f64,
    /// Width in Hz at the notch's half-power edges.
    pub width_hz: f64,
    /// 0.0 (no effect) to 1.0 (full depth).
    pub depth: f32,
}

/// A single biquad notch with a dry/wet mix for depth.
#[derive(Clone, Copy)]
struct Stage {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    x1: f32,
    x2: f32,
    y1: f32,
    y2: f32,
    depth: f32,
}

impl Stage {
    fn new(rate: f64, spec: &NotchSpec) -> Self {
        let width = spec.width_hz.max(5.0).min(rate / 4.0);
        let f0 = spec.freq_hz.clamp(width / 2.0, rate / 2.0 - width);
        let w0 = 2.0 * PI * f0 / rate;
        // Q from width: the -3 dB edges of an RBJ notch sit at f0/Q apart.
        let q = (f0 / width).max(0.5);
        let alpha = w0.sin() / (2.0 * q);
        let a0 = 1.0 + alpha;
        Stage {
            b0: (1.0 / a0) as f32,
            b1: (-2.0 * w0.cos() / a0) as f32,
            b2: (1.0 / a0) as f32,
            a1: (-2.0 * w0.cos() / a0) as f32,
            a2: ((1.0 - alpha) / a0) as f32,
            x1: 0.0,
            x2: 0.0,
            y1: 0.0,
            y2: 0.0,
            depth: spec.depth.clamp(0.0, 1.0),
        }
    }

    #[inline]
    fn tick(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.b1 * self.x1 + self.b2 * self.x2
            - self.a1 * self.y1
            - self.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = y;
        x * (1.0 - self.depth) + y * self.depth
    }
}

/// The bank: as many notches as the operator places, retuned without clicks
/// by rebuilding coefficients — the state (delay lines) survives a retune
/// because the tones being killed are continuous anyway.
pub struct NotchBank {
    rate: f64,
    specs: Vec<NotchSpec>,
    stages: Vec<Stage>,
}

impl NotchBank {
    pub fn new(rate: f64) -> Self {
        NotchBank { rate, specs: Vec::new(), stages: Vec::new() }
    }

    pub fn set_rate(&mut self, rate: f64) {
        if (rate - self.rate).abs() > 0.5 {
            self.rate = rate;
            let specs = self.specs.clone();
            self.set(&specs);
        }
    }

    /// Replace the notch list. Empty is the common case and costs nothing.
    pub fn set(&mut self, specs: &[NotchSpec]) {
        let mut stages = Vec::with_capacity(specs.len());
        for spec in specs {
            // A notch whose spec is untouched keeps its delay lines, so edits
            // to other notches don't click. The spec carries every parameter,
            // so equality is the whole test.
            match self.specs.iter().zip(self.stages.iter()).find(|(s, _)| *s == spec) {
                Some((_, st)) => stages.push(*st),
                None => stages.push(Stage::new(self.rate, spec)),
            }
        }
        self.specs = specs.to_vec();
        self.stages = stages;
    }

    pub fn is_empty(&self) -> bool {
        self.stages.is_empty()
    }

    /// Run the cascade over `audio` in place.
    pub fn process(&mut self, audio: &mut [f32]) {
        for stage in self.stages.iter_mut() {
            for s in audio.iter_mut() {
                *s = stage.tick(*s);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(rate: f64, freq: f64, n: usize) -> Vec<f32> {
        (0..n).map(|i| (2.0 * PI * freq * i as f64 / rate).sin() as f32).collect()
    }

    fn power(x: &[f32]) -> f32 {
        (x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32).sqrt()
    }

    #[test]
    fn a_full_depth_notch_removes_its_tone() {
        let rate = 48_000.0;
        let mut audio = tone(rate, 1000.0, 48000);
        let mut bank = NotchBank::new(rate);
        bank.set(&[NotchSpec { freq_hz: 1000.0, width_hz: 50.0, depth: 1.0 }]);
        bank.process(&mut audio);
        // Skip the first 200 ms for the filter to settle.
        let tail = &audio[9600..];
        assert!(power(tail) < 0.02, "residual power {}", power(tail));
    }

    #[test]
    fn a_notch_leaves_other_tones_alone() {
        let rate = 48_000.0;
        let mut audio = tone(rate, 2000.0, 48000);
        let before = power(&audio[9600..]);
        let mut bank = NotchBank::new(rate);
        bank.set(&[NotchSpec { freq_hz: 1000.0, width_hz: 50.0, depth: 1.0 }]);
        bank.process(&mut audio);
        let after = power(&audio[9600..]);
        assert!((after - before).abs() / before < 0.05, "power changed {}", after / before);
    }

    #[test]
    fn half_depth_leaves_half_the_tone() {
        let rate = 48_000.0;
        let mut audio = tone(rate, 1000.0, 48000);
        let mut bank = NotchBank::new(rate);
        bank.set(&[NotchSpec { freq_hz: 1000.0, width_hz: 50.0, depth: 0.5 }]);
        bank.process(&mut audio);
        let tail = &audio[9600..];
        let p = power(tail);
        // RMS of a unit tone is 0.707; half-depth should leave roughly half.
        assert!(p > 0.25 && p < 0.45, "residual power {p}");
    }
}
