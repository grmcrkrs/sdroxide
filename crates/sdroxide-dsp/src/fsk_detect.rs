//! Blind FSK parameter estimation for RTTY: find a signal's two tones, then
//! its keying speed, so a utility station can be read without knowing its
//! shift and baud beforehand.
//!
//! Tones: averaged Goertzel power scan, strongest peak plus the best partner
//! peak at a plausible spacing. Speed: mark/space envelope detectors whose
//! boxcar length is one period of the shift (so each nulls the other tone),
//! then the shortest common run between transitions is one bit.

use std::f32::consts::TAU;

/// What [`estimate_fsk`] found.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FskEstimate {
    pub center_hz: f32,
    pub shift_hz: f32,
    pub baud: f32,
}

const SHIFTS: [f32; 11] =
    [85.0, 170.0, 200.0, 340.0, 400.0, 425.0, 450.0, 500.0, 540.0, 850.0, 1000.0];
const BAUDS: [f32; 7] = [45.45, 50.0, 75.0, 100.0, 150.0, 200.0, 300.0];
const STEP_HZ: f32 = 5.0;

/// Estimate centre, shift and baud of the strongest FSK signal between
/// `lo_hz` and `hi_hz`. Needs a few seconds of audio; `None` when nothing
/// looks like two keyed tones.
pub fn estimate_fsk(audio: &[f32], rate: f64, lo_hz: f32, hi_hz: f32) -> Option<FskEstimate> {
    let rate_f = rate as f32;
    let block = (rate / 10.0) as usize;
    if block == 0 || audio.len() < block * 10 || hi_hz <= lo_hz {
        return None;
    }
    let nb = ((hi_hz - lo_hz) / STEP_HZ) as usize + 1;
    let freq = |i: usize| lo_hz + i as f32 * STEP_HZ;
    let pow: Vec<f32> = (0..nb)
        .map(|i| {
            let c = 2.0 * (TAU * freq(i) / rate_f).cos();
            audio
                .chunks_exact(block)
                .map(|blk| {
                    let (mut s1, mut s2) = (0.0f32, 0.0f32);
                    for &x in blk {
                        let s = x + c * s1 - s2;
                        s2 = s1;
                        s1 = s;
                    }
                    s1 * s1 + s2 * s2 - c * s1 * s2
                })
                .sum()
        })
        .collect();
    let mut sorted = pow.clone();
    sorted.sort_by(f32::total_cmp);
    let median = sorted[nb / 2].max(f32::MIN_POSITIVE);
    let peak = |i: usize| (i == 0 || pow[i] >= pow[i - 1]) && (i + 1 == nb || pow[i] >= pow[i + 1]);
    let p1 = (0..nb).max_by(|&a, &b| pow[a].total_cmp(&pow[b]))?;
    let p2 = (0..nb)
        .filter(|&i| peak(i))
        .filter(|&i| (60.0..=1100.0).contains(&(freq(i) - freq(p1)).abs()))
        .max_by(|&a, &b| pow[a].total_cmp(&pow[b]))?;
    if pow[p1] < 8.0 * median || pow[p2] < 4.0 * median || pow[p2] < pow[p1] / 10.0 {
        return None;
    }
    let center = (freq(p1) + freq(p2)) / 2.0;
    let raw = (freq(p1) - freq(p2)).abs();
    let shift = SHIFTS
        .iter()
        .copied()
        .filter(|s| (s - raw).abs() <= (0.06 * s).max(10.0))
        .min_by(|a, b| (a - raw).abs().total_cmp(&(b - raw).abs()))
        .unwrap_or((raw / 5.0).round() * 5.0);

    let baud = estimate_baud(audio, rate_f, center, shift)?;
    Some(FskEstimate { center_hz: center, shift_hz: shift, baud })
}

fn estimate_baud(audio: &[f32], rate: f32, center: f32, shift: f32) -> Option<f32> {
    let n = ((rate / shift).round() as usize).max(2);
    let env = |f: f32| -> Vec<f32> {
        let w = TAU * f / rate;
        let mixed: Vec<(f32, f32)> = audio
            .iter()
            .enumerate()
            .map(|(k, &x)| {
                let ph = (w * k as f32) % TAU;
                (x * ph.cos(), -x * ph.sin())
            })
            .collect();
        let (mut re, mut im) = (0.0f32, 0.0f32);
        let mut out = Vec::with_capacity(mixed.len());
        for k in 0..mixed.len() {
            re += mixed[k].0;
            im += mixed[k].1;
            if k >= n {
                re -= mixed[k - n].0;
                im -= mixed[k - n].1;
            }
            out.push((re * re + im * im).sqrt());
        }
        out
    };
    let mark = env(center + shift / 2.0);
    let space = env(center - shift / 2.0);
    let d: Vec<f32> = mark.iter().zip(&space).map(|(m, s)| m - s).collect();
    let thr = 0.3 * d.iter().map(|v| v.abs()).sum::<f32>() / d.len() as f32;
    let mut state = d.first().copied().unwrap_or(0.0) > 0.0;
    let mut last: Option<usize> = None;
    let mut runs = Vec::new();
    for (k, &v) in d.iter().enumerate() {
        let flip = if state { v < -thr } else { v > thr };
        if flip {
            state = !state;
            if let Some(l) = last
                && k - l >= n
            {
                runs.push((k - l) as f32);
            }
            last = Some(k);
        }
    }
    if runs.len() < 20 {
        return None;
    }
    runs.sort_by(f32::total_cmp);
    let bit = runs[runs.len() / 10];
    let raw = rate / bit;
    BAUDS
        .iter()
        .copied()
        .min_by(|a, b| (a / raw).ln().abs().total_cmp(&(b / raw).ln().abs()))
        .filter(|b| (b / raw).ln().abs() < 0.25)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RttyTx;

    fn fsk(baud: f64, shift: f64, center: f64, noise: f32) -> Vec<f32> {
        let mut tx = RttyTx::new(8000.0, center, baud, shift);
        tx.push_text(&"CQ CQ DE DDK9 RYRYRY THE QUICK BROWN FOX 0123456789 ".repeat(12));
        let mut out = vec![0.0f32; 8000 * 4];
        let mut at = 0;
        while at < out.len() {
            let n = tx.next_block(&mut out[at..]);
            if n == 0 {
                break;
            }
            at += n;
        }
        let mut seed = 12345u32;
        for s in &mut out {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            *s = *s * 0.5 + noise * ((seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5);
        }
        out
    }

    #[test]
    fn finds_common_utility_and_amateur_settings() {
        for (baud, shift, center) in [
            (45.45, 170.0, 2210.0),
            (50.0, 450.0, 1500.0),
            (75.0, 850.0, 1700.0),
            (100.0, 850.0, 1500.0),
            (50.0, 425.0, 1000.0),
        ] {
            let e = estimate_fsk(&fsk(baud, shift, center, 0.3), 8000.0, 300.0, 3300.0)
                .unwrap_or_else(|| panic!("nothing found for {baud}/{shift}"));
            assert_eq!(e.shift_hz, shift as f32, "{baud}/{shift}: {e:?}");
            assert!((e.baud - baud as f32).abs() < 0.5, "{baud}/{shift}: {e:?}");
            assert!((e.center_hz - center as f32).abs() <= 10.0, "{baud}/{shift}: {e:?}");
        }
    }

    #[test]
    fn noise_alone_finds_nothing() {
        let mut seed = 7u32;
        let noise: Vec<f32> = (0..32_000)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5
            })
            .collect();
        assert_eq!(estimate_fsk(&noise, 8000.0, 300.0, 3300.0), None);
    }
}
