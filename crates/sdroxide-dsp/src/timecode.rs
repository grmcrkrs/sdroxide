//! Time-signal decoder: WWV and WWVH on shortwave, WWVB on 60 kHz, and CHU.
//!
//! Written for sdroxide from the stations' published formats — NIST Special
//! Publication 250-67 for WWV, WWVH and WWVB, and the NRC's description of
//! CHU's Bell 103 code. No code is ported. The approach is the long-standing
//! one David L. Mills describes for the NTP WWV and CHU audio drivers: average
//! the once-a-second pulse over many seconds to find where the second starts,
//! then read each second's pulse width. CHU's digit order within a character
//! and the meaning of its format B digits follow the comments in NTP's
//! `refclock_chu.c` (Mills, University of Delaware).
//!
//! # Signals
//!
//! * **WWV / WWVH** — a 100 Hz subcarrier inside the AM audio. Every second but
//!   the first of the minute it rises 30 ms after the second and drops back
//!   200 ms (a 0), 500 ms (a 1) or 800 ms (a marker) after it. The two
//!   stations send the same code, and are told apart by their seconds ticks:
//!   1000 Hz from WWV, 1200 Hz from WWVH.
//! * **WWVB** — the 60 kHz carrier itself drops 17 dB at the start of every
//!   second for the same three widths. The AM detector hands this decoder
//!   that envelope with its DC block applied, so the decoder undoes the block
//!   (see [`crate::demod::AM_DC_BLOCK_HZ`]) to get the envelope back.
//! * **CHU** — 300-baud Bell 103 FSK (2225 Hz mark, 2025 Hz space) in seconds
//!   31 to 39, each burst ten characters that end exactly half a second after
//!   the second. CHU closed on 22 June 2026; the decoder is kept for
//!   recordings and in case it returns.

use std::collections::VecDeque;
use std::f64::consts::TAU;

use crate::demod::AM_DC_BLOCK_HZ;

/// CHU's three carriers. A dial within 5 kHz of one is taken to be CHU.
pub const CHU_HZ: [f64; 3] = [3_330_000.0, 7_850_000.0, 14_670_000.0];

/// Which code the decoder reads, chosen from the dial.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimeSource {
    Wwv,
    Wwvb,
    Chu,
}

impl TimeSource {
    /// WWVB below 300 kHz, CHU on its three channels, WWV/WWVH anywhere else.
    pub fn for_dial(hz: f64) -> Self {
        if hz < 300_000.0 {
            TimeSource::Wwvb
        } else if CHU_HZ.iter().any(|f| (hz - f).abs() < 5_000.0) {
            TimeSource::Chu
        } else {
            TimeSource::Wwv
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            TimeSource::Wwv => "WWV/WWVH",
            TimeSource::Wwvb => "WWVB",
            TimeSource::Chu => "CHU",
        }
    }
}

/// One decoded time: the UTC second that began at sample `at_sample`.
#[derive(Clone, Debug, PartialEq)]
pub struct TimeFix {
    /// Who was heard: "WWV", "WWVH", "WWV + WWVH", "WWVB" or "CHU".
    pub station: String,
    /// Unix time (UTC) of the second beginning at `at_sample`.
    pub unix: i64,
    /// Index into the audio this decoder has been given, counting from zero.
    pub at_sample: u64,
    /// Daylight-saving status as the station announces it.
    pub dst: Option<&'static str>,
    /// A leap second is announced for the end of the month.
    pub leap_warning: bool,
    /// UT1 − UTC in seconds, when the code carries it.
    pub dut1: Option<f32>,
    /// False when the year came from the computer's clock rather than the
    /// signal (CHU before its second-31 burst has been heard).
    pub year_from_signal: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TimeEvent {
    Fix(TimeFix),
    /// A minute's code that should have completed and did not check out.
    Bad,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sym {
    Hole,
    Zero,
    One,
    Marker,
    Unknown,
}

impl Sym {
    fn ch(self) -> char {
        match self {
            Sym::Hole => '-',
            Sym::Zero => '0',
            Sym::One => '1',
            Sym::Marker => 'M',
            Sym::Unknown => '?',
        }
    }
}

/// A quadrature oscillator stepped by rotation rather than by `sin`/`cos`.
#[derive(Clone, Copy)]
pub(crate) struct Osc {
    c: f64,
    s: f64,
    dc: f64,
    ds: f64,
}

impl Osc {
    pub(crate) fn new(hz: f64, rate: f64) -> Self {
        let w = TAU * hz / rate;
        Osc { c: 1.0, s: 0.0, dc: w.cos(), ds: w.sin() }
    }

    #[inline]
    pub(crate) fn mix(&mut self, x: f32) -> (f32, f32) {
        let out = (x * self.c as f32, -x * self.s as f32);
        let (c, s) = (self.c * self.dc - self.s * self.ds, self.s * self.dc + self.c * self.ds);
        self.c = c;
        self.s = s;
        out
    }

    pub(crate) fn renorm(&mut self) {
        let m = (self.c * self.c + self.s * self.s).sqrt();
        self.c /= m;
        self.s /= m;
    }
}

/// Sum of the last `len` complex values pushed.
struct Boxcar {
    ring: VecDeque<(f32, f32)>,
    len: usize,
}

impl Boxcar {
    fn new(len: usize) -> Self {
        Boxcar { ring: VecDeque::with_capacity(len + 1), len }
    }

    fn push(&mut self, z: (f32, f32)) -> f32 {
        self.ring.push_back(z);
        if self.ring.len() > self.len {
            self.ring.pop_front();
        }
        let (re, im) = self.ring.iter().fold((0.0, 0.0), |a, z| (a.0 + z.0, a.1 + z.1));
        (re * re + im * im).sqrt() / self.len as f32
    }
}

const FOLD_ALPHA: f32 = 0.1;
/// The 100 Hz and envelope boxcars are 10 ms long, so what they report at a
/// bin is centred 5 ms earlier.
const BOX_DELAY_MS: u64 = 5;

pub struct TimeRx {
    rate: f64,
    source: TimeSource,
    n: u64,
    o100: Osc,
    o1000: Osc,
    o1200: Osc,
    acc100: (f32, f32),
    acc1000: (f32, f32),
    acc1200: (f32, f32),
    acc_env: f32,
    acc_n: u32,
    bin: u64,
    dc_r: f32,
    leak: f32,
    y1: f32,
    env: f32,
    b100: Boxcar,
    b1000: Boxcar,
    b1200: Boxcar,
    benv: VecDeque<f32>,
    /// Pulse values by bin; `pulse[0]` is bin `pulse_base`.
    pulse: VecDeque<f32>,
    pulse_base: u64,
    fold: Vec<f32>,
    fold_t1000: Vec<f32>,
    fold_t1200: Vec<f32>,
    phase: Option<u64>,
    last_start: Option<u64>,
    syms: VecDeque<Sym>,
    sym_count: u64,
    /// The symbol count at which the next minute's code should complete.
    expect_end: Option<u64>,
    level: f32,
    frames: u64,
    bad: u64,
    heard: String,
    year_hint: i32,
    chu: Chu,
}

impl TimeRx {
    pub fn new(rate: f64) -> Self {
        TimeRx {
            rate,
            source: TimeSource::Wwv,
            n: 0,
            o100: Osc::new(100.0, rate),
            o1000: Osc::new(1000.0, rate),
            o1200: Osc::new(1200.0, rate),
            acc100: (0.0, 0.0),
            acc1000: (0.0, 0.0),
            acc1200: (0.0, 0.0),
            acc_env: 0.0,
            acc_n: 0,
            bin: 0,
            dc_r: (1.0 - TAU * AM_DC_BLOCK_HZ / rate).clamp(0.9, 0.999_999) as f32,
            leak: (1.0 - TAU * 0.02 / rate) as f32,
            y1: 0.0,
            env: 0.0,
            b100: Boxcar::new(10),
            b1000: Boxcar::new(5),
            b1200: Boxcar::new(5),
            benv: VecDeque::with_capacity(11),
            pulse: VecDeque::with_capacity(3100),
            pulse_base: 0,
            fold: vec![0.0; 1000],
            fold_t1000: vec![0.0; 1000],
            fold_t1200: vec![0.0; 1000],
            phase: None,
            last_start: None,
            syms: VecDeque::with_capacity(61),
            sym_count: 0,
            expect_end: None,
            level: 0.0,
            frames: 0,
            bad: 0,
            heard: String::new(),
            year_hint: 2026,
            chu: Chu::new(rate),
        }
    }

    pub fn source(&self) -> TimeSource {
        self.source
    }

    /// Switch codes. Everything learned about the old signal is dropped.
    pub fn set_source(&mut self, source: TimeSource) {
        if source != self.source {
            let (rate, n, year) = (self.rate, self.n, self.year_hint);
            *self = TimeRx::new(rate);
            self.source = source;
            self.n = n;
            self.bin = (n as f64 * 1000.0 / rate) as u64;
            self.pulse_base = self.bin;
            self.year_hint = year;
            self.chu.n = n;
        }
    }

    /// The year to assume when the signal has not said (CHU's time bursts
    /// carry only the day of the year).
    pub fn set_year_hint(&mut self, year: i32) {
        self.year_hint = year;
    }

    pub fn level(&self) -> f32 {
        self.level
    }

    pub fn frames(&self) -> u64 {
        self.frames
    }

    pub fn bad(&self) -> u64 {
        self.bad
    }

    /// Samples consumed so far.
    pub fn samples(&self) -> u64 {
        self.n
    }

    pub fn rate(&self) -> f64 {
        self.rate
    }

    /// The last minute of pulses as read: `0`, `1`, `M` (marker), `-` (the
    /// minute's empty first second on WWV) and `?`. Empty for CHU.
    pub fn symbols(&self) -> String {
        self.syms.iter().map(|s| s.ch()).collect()
    }

    pub fn process(&mut self, audio: &[f32], out: &mut Vec<TimeEvent>) {
        let bin_len = self.rate / 1000.0;
        for &x in audio {
            self.level += (x.abs() - self.level) * 0.0005;
            if self.source == TimeSource::Chu {
                if let Some(fix) = self.chu.push(x, self.year_hint) {
                    self.frames += 1;
                    out.push(TimeEvent::Fix(fix));
                }
                self.n += 1;
                continue;
            }
            let a = self.o100.mix(x);
            self.acc100.0 += a.0;
            self.acc100.1 += a.1;
            let a = self.o1000.mix(x);
            self.acc1000.0 += a.0;
            self.acc1000.1 += a.1;
            let a = self.o1200.mix(x);
            self.acc1200.0 += a.0;
            self.acc1200.1 += a.1;
            // Undo the detector's DC block: y[n] = e[n] − e[n−1] + r·y[n−1],
            // so e[n] = e[n−1] + y[n] − r·y[n−1], with a slow leak so that
            // nothing integrates without bound.
            self.env = self.leak * self.env + x - self.dc_r * self.y1;
            self.y1 = x;
            self.acc_env += self.env;
            self.acc_n += 1;
            self.n += 1;
            if self.n as f64 >= (self.bin + 1) as f64 * bin_len {
                self.end_bin(out);
            }
        }
    }

    fn end_bin(&mut self, out: &mut Vec<TimeEvent>) {
        let k = self.acc_n.max(1) as f32;
        let p100 = self.b100.push((self.acc100.0 / k, self.acc100.1 / k));
        let t1000 = self.b1000.push((self.acc1000.0 / k, self.acc1000.1 / k));
        let t1200 = self.b1200.push((self.acc1200.0 / k, self.acc1200.1 / k));
        self.benv.push_back(self.acc_env / k);
        if self.benv.len() > 10 {
            self.benv.pop_front();
        }
        let env = self.benv.iter().sum::<f32>() / self.benv.len() as f32;
        self.acc100 = (0.0, 0.0);
        self.acc1000 = (0.0, 0.0);
        self.acc1200 = (0.0, 0.0);
        self.acc_env = 0.0;
        self.acc_n = 0;
        self.o100.renorm();
        self.o1000.renorm();
        self.o1200.renorm();

        // The pulse, as "high while the pulse lasts" for both codes: WWV's
        // subcarrier is up during it, WWVB's carrier is down.
        let p = match self.source {
            TimeSource::Wwvb => -env,
            _ => p100,
        };
        let i = (self.bin % 1000) as usize;
        self.fold[i] += (p - self.fold[i]) * FOLD_ALPHA;
        self.fold_t1000[i] += (t1000 - self.fold_t1000[i]) * FOLD_ALPHA;
        self.fold_t1200[i] += (t1200 - self.fold_t1200[i]) * FOLD_ALPHA;
        self.pulse.push_back(p);
        if self.pulse.len() > 3000 {
            self.pulse.pop_front();
            self.pulse_base += 1;
        }
        self.bin += 1;
        if self.bin.is_multiple_of(1000) && self.bin >= 3000 {
            self.find_phase();
        }
        self.classify(out);
    }

    /// Where the second starts, modulo 1000 bins: the steepest rise in the
    /// folded pulse, less where in the second that rise belongs.
    fn find_phase(&mut self) {
        let f = &self.fold;
        let at = |k: i64| f[k.rem_euclid(1000) as usize];
        let mut best = (f32::MIN, 0i64);
        for k in 0..1000i64 {
            let after: f32 = (0..10).map(|i| at(k + i)).sum();
            let before: f32 = (1..=10).map(|i| at(k - i)).sum();
            if after - before > best.0 {
                best = (after - before, k);
            }
        }
        let edge = match self.source {
            TimeSource::Wwv => 30,
            _ => 0,
        };
        self.phase = Some((best.1 - BOX_DELAY_MS as i64 - edge).rem_euclid(1000) as u64);
    }

    fn mean_fold(&self, ph: u64, a: u64, b: u64) -> f32 {
        let s: f32 = (a..b).map(|t| self.fold[((ph + t + BOX_DELAY_MS) % 1000) as usize]).sum();
        s / (b - a) as f32
    }

    fn mean_pulse(&self, start: u64, a: u64, b: u64) -> f32 {
        let s: f32 =
            (a..b).map(|t| self.pulse[(start + t + BOX_DELAY_MS - self.pulse_base) as usize]).sum();
        s / (b - a) as f32
    }

    fn classify(&mut self, out: &mut Vec<TimeEvent>) {
        let Some(ph) = self.phase else { return };
        let next = match self.last_start {
            Some(l) => {
                let target = l + 1000;
                let cand = target - (target % 1000) + ph;
                // The nearest start to a second after the last, within reach
                // of a slowly moving estimate; otherwise wherever it now is.
                [cand.wrapping_sub(1000), cand, cand + 1000]
                    .into_iter()
                    .filter(|&c| c > l + 500)
                    .min_by_key(|&c| c.abs_diff(target))
                    .unwrap_or(target)
            }
            None => {
                let b = self.pulse_base + 20;
                let c = b - (b % 1000) + ph;
                if c < b { c + 1000 } else { c }
            }
        };
        if next < self.pulse_base || next + 1000 + BOX_DELAY_MS > self.bin {
            return;
        }
        self.last_start = Some(next);

        let a0 = if self.source == TimeSource::Wwv { 40 } else { 20 };
        let hi = self.mean_fold(ph, a0, 170);
        let lo = self.mean_fold(ph, 840, 980);
        let th = (hi + lo) / 2.0;
        let a = self.mean_pulse(next, a0, 170);
        let b = self.mean_pulse(next, 240, 460);
        let c = self.mean_pulse(next, 540, 760);
        let sym = if hi <= lo {
            Sym::Unknown
        } else if a < th {
            if self.source == TimeSource::Wwv { Sym::Hole } else { Sym::Unknown }
        } else if b < th {
            Sym::Zero
        } else if c < th {
            Sym::One
        } else {
            Sym::Marker
        };
        self.syms.push_back(sym);
        if self.syms.len() > 60 {
            self.syms.pop_front();
        }
        self.sym_count += 1;

        if self.syms.len() == 60 {
            let f: Vec<Sym> = self.syms.iter().copied().collect();
            let decoded = match self.source {
                TimeSource::Wwv => decode_wwv(&f),
                _ => decode_wwvb(&f),
            };
            if let Some(mut fix) = decoded {
                // The code names the minute it began; this second, the one
                // after its last, is the next minute's first.
                fix.unix += 60;
                let start = next + 1000;
                fix.at_sample = (start as f64 * self.rate / 1000.0).round() as u64;
                fix.station = match self.source {
                    TimeSource::Wwv => self.wwv_station(ph),
                    _ => "WWVB".into(),
                };
                self.heard = fix.station.clone();
                self.frames += 1;
                self.expect_end = Some(self.sym_count + 60);
                out.push(TimeEvent::Fix(fix));
            } else if self.expect_end == Some(self.sym_count) {
                self.bad += 1;
                self.expect_end = Some(self.sym_count + 60);
                out.push(TimeEvent::Bad);
            }
        }
    }

    /// WWV ticks at 1000 Hz, WWVH at 1200 Hz; on 2.5–15 MHz both can be in.
    fn wwv_station(&self, ph: u64) -> String {
        let peak = |f: &[f32]| (0..20).map(|t| f[((ph + t) % 1000) as usize]).fold(0.0, f32::max);
        let floor =
            |f: &[f32]| (50..150).map(|t| f[((ph + t) % 1000) as usize]).sum::<f32>() / 100.0;
        let (p0, p1) = (peak(&self.fold_t1000), peak(&self.fold_t1200));
        let (n0, n1) = (floor(&self.fold_t1000), floor(&self.fold_t1200));
        let wwv = p0 > 3.0 * n0.max(1e-9);
        let wwvh = p1 > 3.0 * n1.max(1e-9);
        if p0 > 2.0 * p1 {
            "WWV".into()
        } else if p1 > 2.0 * p0 {
            "WWVH".into()
        } else if wwv && wwvh {
            "WWV + WWVH".into()
        } else {
            "WWV/WWVH".into()
        }
    }

    /// Who was heard last, for the status line.
    pub fn heard(&self) -> &str {
        if self.heard.is_empty() { self.source.label() } else { &self.heard }
    }
}

fn bit(f: &[Sym], i: usize) -> u32 {
    (f[i] == Sym::One) as u32
}

fn weigh(f: &[Sym], w: &[(usize, u32)]) -> u32 {
    w.iter().map(|&(i, v)| bit(f, i) * v).sum()
}

fn dst_text(at_start: bool, at_end: bool) -> &'static str {
    match (at_start, at_end) {
        (false, false) => "standard time",
        (true, true) => "daylight time",
        (false, true) => "daylight time begins today",
        (true, false) => "daylight time ends today",
    }
}

fn framed(f: &[Sym], first: Sym, unused: &[usize]) -> bool {
    f[0] == first
        && [9, 19, 29, 39, 49, 59].iter().all(|&i| f[i] == Sym::Marker)
        && (1..59).filter(|i| i % 10 != 9).all(|i| matches!(f[i], Sym::Zero | Sym::One))
        && unused.iter().all(|&i| f[i] == Sym::Zero)
}

fn is_leap(y: i32) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

/// Days from 1970-01-01 to the given date — Howard Hinnant's public-domain
/// `days_from_civil`.
pub fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y } as i64;
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = m as i64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[allow(clippy::too_many_arguments)]
fn assemble(
    digits: &[u32],
    year: i32,
    day: u32,
    hour: u32,
    minute: u32,
    dst: Option<&'static str>,
    leap_warning: bool,
    dut1: Option<f32>,
) -> Option<TimeFix> {
    let days = if is_leap(year) { 366 } else { 365 };
    if digits.iter().any(|&d| d > 9) || minute > 59 || hour > 23 || day == 0 || day > days {
        return None;
    }
    let unix = (days_from_civil(year, 1, 1) + day as i64 - 1) * 86_400
        + hour as i64 * 3600
        + minute as i64 * 60;
    Some(TimeFix {
        station: String::new(),
        unix,
        at_sample: 0,
        dst,
        leap_warning,
        dut1,
        year_from_signal: true,
    })
}

/// WWV/WWVH: least significant bit first, fields as NIST SP 250-67 lays out.
fn decode_wwv(f: &[Sym]) -> Option<TimeFix> {
    let unused = [1, 8, 14, 18, 24, 27, 28, 34, 42, 43, 44, 45, 46, 47, 48];
    if !framed(f, Sym::Hole, &unused) {
        return None;
    }
    let min_u = weigh(f, &[(10, 1), (11, 2), (12, 4), (13, 8)]);
    let min_t = weigh(f, &[(15, 1), (16, 2), (17, 4)]);
    let hr_u = weigh(f, &[(20, 1), (21, 2), (22, 4), (23, 8)]);
    let hr_t = weigh(f, &[(25, 1), (26, 2)]);
    let day_u = weigh(f, &[(30, 1), (31, 2), (32, 4), (33, 8)]);
    let day_t = weigh(f, &[(35, 1), (36, 2), (37, 4), (38, 8)]);
    let day_h = weigh(f, &[(40, 1), (41, 2)]);
    let yr_u = weigh(f, &[(4, 1), (5, 2), (6, 4), (7, 8)]);
    let yr_t = weigh(f, &[(51, 1), (52, 2), (53, 4), (54, 8)]);
    let dut = weigh(f, &[(56, 1), (57, 2), (58, 4)]) as f32 / 10.0;
    let dut1 = if bit(f, 50) == 1 { dut } else { -dut };
    assemble(
        &[min_u, hr_u, day_u, day_t, yr_u, yr_t],
        2000 + (yr_t * 10 + yr_u) as i32,
        day_h * 100 + day_t * 10 + day_u,
        hr_t * 10 + hr_u,
        min_t * 10 + min_u,
        Some(dst_text(bit(f, 2) == 1, bit(f, 55) == 1)),
        bit(f, 3) == 1,
        Some(dut1),
    )
}

/// WWVB: most significant bit first, a marker rather than a gap at :00.
fn decode_wwvb(f: &[Sym]) -> Option<TimeFix> {
    let unused = [4, 10, 11, 14, 20, 21, 24, 34, 35, 44, 54];
    if !framed(f, Sym::Marker, &unused) {
        return None;
    }
    let min_t = weigh(f, &[(1, 4), (2, 2), (3, 1)]);
    let min_u = weigh(f, &[(5, 8), (6, 4), (7, 2), (8, 1)]);
    let hr_t = weigh(f, &[(12, 2), (13, 1)]);
    let hr_u = weigh(f, &[(15, 8), (16, 4), (17, 2), (18, 1)]);
    let day_h = weigh(f, &[(22, 2), (23, 1)]);
    let day_t = weigh(f, &[(25, 8), (26, 4), (27, 2), (28, 1)]);
    let day_u = weigh(f, &[(30, 8), (31, 4), (32, 2), (33, 1)]);
    let yr_t = weigh(f, &[(45, 8), (46, 4), (47, 2), (48, 1)]);
    let yr_u = weigh(f, &[(50, 8), (51, 4), (52, 2), (53, 1)]);
    let dut = weigh(f, &[(40, 8), (41, 4), (42, 2), (43, 1)]);
    let sign = (bit(f, 36), bit(f, 37), bit(f, 38));
    let dut1 = match sign {
        (1, 0, 1) => Some(dut as f32 / 10.0),
        (0, 1, 0) => Some(-(dut as f32) / 10.0),
        _ => None,
    };
    let year = 2000 + (yr_t * 10 + yr_u) as i32;
    if (bit(f, 55) == 1) != is_leap(year) || dut > 9 {
        return None;
    }
    assemble(
        &[min_u, hr_u, day_t, day_u, yr_t, yr_u],
        year,
        day_h * 100 + day_t * 10 + day_u,
        hr_t * 10 + hr_u,
        min_t * 10 + min_u,
        Some(dst_text(bit(f, 58) == 1, bit(f, 57) == 1)),
        bit(f, 56) == 1,
        dut1,
    )
}

/// CHU's Bell 103 receiver: two sliding one-bit correlators, and a search at
/// every sample for a whole ten-character burst ending there.
struct Chu {
    rate: f64,
    nbit: usize,
    n: u64,
    om: Osc,
    os: Osc,
    ring: VecDeque<((f32, f32), (f32, f32))>,
    sm: (f64, f64),
    ss: (f64, f64),
    /// Mark-minus-space, normalised, one per sample; the newest last.
    d: VecDeque<f32>,
    best: Option<(f32, u64, [u8; 10])>,
    year: Option<(i32, u64)>,
    dut1: Option<f32>,
    leap: bool,
    /// Digit order inside a character, once a burst has settled it.
    low_first: Option<bool>,
}

impl Chu {
    fn new(rate: f64) -> Self {
        let nbit = (rate / 300.0).round() as usize;
        Chu {
            rate,
            nbit,
            n: 0,
            om: Osc::new(2225.0, rate),
            os: Osc::new(2025.0, rate),
            ring: VecDeque::with_capacity(nbit + 1),
            sm: (0.0, 0.0),
            ss: (0.0, 0.0),
            d: VecDeque::with_capacity(111 * nbit),
            best: None,
            year: None,
            dut1: None,
            leap: false,
            low_first: None,
        }
    }

    fn push(&mut self, x: f32, year_hint: i32) -> Option<TimeFix> {
        let m = self.om.mix(x);
        let s = self.os.mix(x);
        if self.n.is_multiple_of(1024) {
            self.om.renorm();
            self.os.renorm();
        }
        self.ring.push_back((m, s));
        self.sm.0 += m.0 as f64;
        self.sm.1 += m.1 as f64;
        self.ss.0 += s.0 as f64;
        self.ss.1 += s.1 as f64;
        if self.ring.len() > self.nbit {
            let (m, s) = self.ring.pop_front().unwrap();
            self.sm.0 -= m.0 as f64;
            self.sm.1 -= m.1 as f64;
            self.ss.0 -= s.0 as f64;
            self.ss.1 -= s.1 as f64;
        }
        let pm = self.sm.0 * self.sm.0 + self.sm.1 * self.sm.1;
        let ps = self.ss.0 * self.ss.0 + self.ss.1 * self.ss.1;
        let d = ((pm - ps) / (pm + ps + 1e-20)) as f32;
        self.d.push_back(d);
        let span = 110 * self.nbit;
        if self.d.len() > span {
            self.d.pop_front();
        }
        self.n += 1;

        let mut fix = None;
        if let Some((_, at, bytes)) = self.best
            && self.n > at + self.nbit as u64
        {
            self.best = None;
            fix = self.burst(&bytes, at, year_hint);
        }
        if self.d.len() == span
            && let Some((score, bytes)) = self.frame_here()
            && self.best.is_none_or(|b| score > b.0)
        {
            self.best = Some((score, self.n, bytes));
        }
        fix
    }

    /// The burst ending at the newest sample, if its 110 bits frame as ten
    /// characters of start, eight data and two stop bits.
    fn frame_here(&self) -> Option<(f32, [u8; 10])> {
        // The correlator spans one bit, so it reads bit k cleanly at that
        // bit's end.
        let at = |k: usize| self.d[(k + 1) * self.nbit - 1];
        let mut score = 0.0;
        for c in 0..10 {
            let (st, p1, p2) = (at(c * 11), at(c * 11 + 9), at(c * 11 + 10));
            if st > -0.3 || p1 < 0.3 || p2 < 0.3 {
                return None;
            }
            score += p1 + p2 - st;
        }
        let mut bytes = [0u8; 10];
        for (c, b) in bytes.iter_mut().enumerate() {
            for i in 0..8 {
                let v = at(c * 11 + 1 + i);
                if v.abs() < 0.2 {
                    return None;
                }
                score += v.abs();
                if v > 0.0 {
                    *b |= 1 << i;
                }
            }
        }
        Some((score, bytes))
    }

    fn burst(&mut self, bytes: &[u8; 10], end: u64, year_hint: i32) -> Option<TimeFix> {
        let (h1, h2) = (&bytes[..5], &bytes[5..]);
        let digits = |low_first: bool| -> Vec<u32> {
            h1.iter()
                .flat_map(|&b| {
                    let (lo, hi) = ((b & 0xF) as u32, (b >> 4) as u32);
                    if low_first { [lo, hi] } else { [hi, lo] }
                })
                .collect()
        };
        let orders: Vec<bool> = match self.low_first {
            Some(o) => vec![o],
            None => vec![true, false],
        };
        if h1.iter().zip(h2).all(|(a, b)| a == b) {
            // Format A, seconds 32–39: 6 ddd hh mm ss.
            for o in orders {
                let g = digits(o);
                if g[0] != 6 || g[8] != 3 || !(2..=9).contains(&g[9]) {
                    continue;
                }
                self.low_first = Some(o);
                let (year, from_signal) = match self.year {
                    Some((y, at)) if end.saturating_sub(at) < (self.rate * 120.0) as u64 => {
                        (y, true)
                    }
                    _ => (year_hint, false),
                };
                let mut fix = assemble(
                    &g[1..8],
                    year,
                    g[1] * 100 + g[2] * 10 + g[3],
                    g[4] * 10 + g[5],
                    g[6] * 10 + g[7],
                    None,
                    self.leap,
                    self.dut1,
                )?;
                fix.unix += 30 + g[9] as i64;
                fix.station = "CHU".into();
                fix.year_from_signal = from_signal;
                // The burst's last bit ends half a second into its second.
                fix.at_sample = end.saturating_sub((self.rate * 0.5).round() as u64);
                return Some(fix);
            }
        } else if h1.iter().zip(h2).all(|(a, b)| *a == !*b) {
            // Format B, second 31: x d yyyy tt aa.
            for o in orders {
                let g = digits(o);
                let year = (g[2] * 1000 + g[3] * 100 + g[4] * 10 + g[5]) as i32;
                let x = g[0];
                if !(2000..2100).contains(&year) || x.count_ones() % 2 != 0 || g[1] > 9 {
                    continue;
                }
                self.low_first = Some(o);
                self.year = Some((year, end));
                let dut = g[1] as f32 / 10.0;
                self.dut1 = Some(if x & 1 == 0 { dut } else { -dut });
                self.leap = x & 6 != 0;
                return None;
            }
        }
        None
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::demod::DcBlock;

    struct Noise(u32);
    impl Noise {
        fn next(&mut self) -> f32 {
            self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (self.0 >> 8) as f32 / (1u32 << 24) as f32 - 0.5
        }
    }

    fn civil(unix: i64) -> (i32, u32, u32, u32) {
        let days = unix.div_euclid(86_400);
        let secs = unix.rem_euclid(86_400);
        let mut y = 1970;
        let mut d = days;
        loop {
            let n = if is_leap(y) { 366 } else { 365 };
            if d < n {
                break;
            }
            d -= n;
            y += 1;
        }
        (y, d as u32 + 1, (secs / 3600) as u32, (secs % 3600 / 60) as u32)
    }

    fn set(f: &mut [Sym; 60], w: &[(usize, u32)], mut v: u32) {
        // Weights descend or ascend; fill greedily from the largest.
        let mut w = w.to_vec();
        w.sort_by_key(|&(_, wt)| std::cmp::Reverse(wt));
        for (i, wt) in w {
            if v >= wt {
                f[i] = Sym::One;
                v -= wt;
            }
        }
        assert_eq!(v, 0);
    }

    fn markers(f: &mut [Sym; 60]) {
        for i in [9, 19, 29, 39, 49, 59] {
            f[i] = Sym::Marker;
        }
    }

    fn wwv_frame(unix_minute: i64) -> [Sym; 60] {
        let (y, doy, h, m) = civil(unix_minute);
        let mut f = [Sym::Zero; 60];
        f[0] = Sym::Hole;
        markers(&mut f);
        let yy = (y - 2000) as u32;
        set(&mut f, &[(4, 1), (5, 2), (6, 4), (7, 8)], yy % 10);
        set(&mut f, &[(51, 1), (52, 2), (53, 4), (54, 8)], yy / 10);
        set(&mut f, &[(10, 1), (11, 2), (12, 4), (13, 8)], m % 10);
        set(&mut f, &[(15, 1), (16, 2), (17, 4)], m / 10);
        set(&mut f, &[(20, 1), (21, 2), (22, 4), (23, 8)], h % 10);
        set(&mut f, &[(25, 1), (26, 2)], h / 10);
        set(&mut f, &[(30, 1), (31, 2), (32, 4), (33, 8)], doy % 10);
        set(&mut f, &[(35, 1), (36, 2), (37, 4), (38, 8)], doy / 10 % 10);
        set(&mut f, &[(40, 1), (41, 2)], doy / 100);
        f[2] = Sym::One; // DST at 00:00
        f[55] = Sym::One; // and at 24:00
        f[50] = Sym::One; // DUT1 +0.3
        set(&mut f, &[(56, 1), (57, 2), (58, 4)], 3);
        f
    }

    fn wwvb_frame(unix_minute: i64) -> [Sym; 60] {
        let (y, doy, h, m) = civil(unix_minute);
        let mut f = [Sym::Zero; 60];
        f[0] = Sym::Marker;
        markers(&mut f);
        let yy = (y - 2000) as u32;
        set(&mut f, &[(1, 40), (2, 20), (3, 10)], m / 10 * 10);
        set(&mut f, &[(5, 8), (6, 4), (7, 2), (8, 1)], m % 10);
        set(&mut f, &[(12, 20), (13, 10)], h / 10 * 10);
        set(&mut f, &[(15, 8), (16, 4), (17, 2), (18, 1)], h % 10);
        set(&mut f, &[(22, 200), (23, 100)], doy / 100 * 100);
        set(&mut f, &[(25, 80), (26, 40), (27, 20), (28, 10)], doy / 10 % 10 * 10);
        set(&mut f, &[(30, 8), (31, 4), (32, 2), (33, 1)], doy % 10);
        set(&mut f, &[(45, 80), (46, 40), (47, 20), (48, 10)], yy / 10 * 10);
        set(&mut f, &[(50, 8), (51, 4), (52, 2), (53, 1)], yy % 10);
        f[37] = Sym::One; // DUT1 negative
        set(&mut f, &[(40, 8), (41, 4), (42, 2), (43, 1)], 2);
        if is_leap(y) {
            f[55] = Sym::One;
        }
        f
    }

    fn width(s: Sym) -> f64 {
        match s {
            Sym::Zero => 0.2,
            Sym::One => 0.5,
            Sym::Marker => 0.8,
            _ => 0.0,
        }
    }

    const RATE: f64 = 12_000.0;
    /// 2026-10-24 12:34:20 UTC — twenty seconds into a minute.
    const START: i64 = 1_792_845_260;

    fn run(rx: &mut TimeRx, audio: &[f32]) -> Vec<TimeFix> {
        let mut ev = Vec::new();
        for chunk in audio.chunks(480) {
            rx.process(chunk, &mut ev);
        }
        ev.into_iter()
            .filter_map(|e| if let TimeEvent::Fix(f) = e { Some(f) } else { None })
            .collect()
    }

    fn check(fixes: &[TimeFix], station: &str) {
        assert!(!fixes.is_empty(), "no fix");
        for f in fixes {
            let t = START as f64 + f.at_sample as f64 / RATE;
            assert!((f.unix as f64 - t).abs() < 0.02, "{} vs {t}", f.unix);
            assert_eq!(f.station, station);
        }
    }

    fn synth_wwv(seconds: usize, tick_hz: f64, noise: f32) -> Vec<f32> {
        let mut nz = Noise(7);
        let mut out = Vec::with_capacity((seconds as f64 * RATE) as usize);
        for i in 0..(seconds as f64 * RATE) as usize {
            let t = i as f64 / RATE;
            let abs = START as f64 + t;
            let sec = abs.floor() as i64;
            let frac = abs - sec as f64;
            let sym = wwv_frame(sec - sec.rem_euclid(60))[sec.rem_euclid(60) as usize];
            let sub = if sym == Sym::Hole || frac < 0.03 {
                0.0
            } else if frac < width(sym) {
                0.18
            } else {
                0.03
            };
            let mut x = sub * (TAU * 100.0 * abs).sin();
            if frac < 0.005 {
                x += 0.6 * (TAU * tick_hz * frac).sin();
            } else if frac > 0.04 && frac < 0.99 {
                x += 0.3 * (TAU * 600.0 * abs).sin();
            }
            out.push(x as f32 + noise * nz.next());
        }
        out
    }

    #[test]
    fn wwv_decodes_the_minute() {
        let mut rx = TimeRx::new(RATE);
        let fixes = run(&mut rx, &synth_wwv(200, 1000.0, 0.3));
        check(&fixes, "WWV");
        let f = &fixes[0];
        assert_eq!(f.dst, Some("daylight time"));
        assert_eq!(f.dut1, Some(0.3));
        assert!(rx.frames() >= 2);
        assert_eq!(rx.bad(), 0);
    }

    #[test]
    fn wwvh_is_told_by_its_tick() {
        let mut rx = TimeRx::new(RATE);
        check(&run(&mut rx, &synth_wwv(140, 1200.0, 0.1)), "WWVH");
    }

    #[test]
    fn noise_alone_decodes_nothing() {
        let mut nz = Noise(3);
        let audio: Vec<f32> = (0..(200.0 * RATE) as usize).map(|_| nz.next()).collect();
        let mut rx = TimeRx::new(RATE);
        assert!(run(&mut rx, &audio).is_empty());
    }

    #[test]
    fn wwvb_decodes_through_the_dc_block() {
        let mut nz = Noise(11);
        let mut dc = DcBlock::new(AM_DC_BLOCK_HZ, RATE);
        let audio: Vec<f32> = (0..(200.0 * RATE) as usize)
            .map(|i| {
                let abs = START as f64 + i as f64 / RATE;
                let sec = abs.floor() as i64;
                let frac = abs - sec as f64;
                let sym = wwvb_frame(sec - sec.rem_euclid(60))[sec.rem_euclid(60) as usize];
                let env = if frac < width(sym) { 0.141 } else { 1.0 };
                dc.run(0.5 * env as f32 + 0.05 * nz.next())
            })
            .collect();
        let mut rx = TimeRx::new(RATE);
        rx.set_source(TimeSource::Wwvb);
        let fixes = run(&mut rx, &audio);
        check(&fixes, "WWVB");
        assert_eq!(fixes[0].dut1, Some(-0.2));
        assert_eq!(fixes[0].dst, Some("standard time"));
    }

    fn chu_burst_bits(digits: &[u32; 10], invert_second_half: bool) -> Vec<bool> {
        let mut bytes: Vec<u8> =
            digits.chunks(2).map(|p| (p[0] as u8) | ((p[1] as u8) << 4)).collect();
        let second: Vec<u8> =
            bytes.iter().map(|&b| if invert_second_half { !b } else { b }).collect();
        bytes.extend(second);
        let mut bits = Vec::new();
        for b in bytes {
            bits.push(false);
            for i in 0..8 {
                bits.push(b >> i & 1 == 1);
            }
            bits.extend([true, true]);
        }
        bits
    }

    #[test]
    fn chu_decodes_its_bursts() {
        let mut nz = Noise(5);
        let mut phase = 0.0f64;
        let mut audio = Vec::new();
        for i in 0..(100.0 * RATE) as usize {
            let abs = START as f64 + i as f64 / RATE;
            let sec = abs.floor() as i64;
            let frac = abs - sec as f64;
            let s = sec.rem_euclid(60);
            let (y, doy, h, m) = civil(sec - s);
            let mut tone = None;
            if (31..=39).contains(&s) {
                if frac < 0.010 {
                    tone = Some(1000.0);
                } else if frac < 0.5 + 1e-9 {
                    let start = 0.5 - 110.0 / 300.0;
                    if frac < start {
                        tone = Some(2225.0);
                    } else {
                        let digits = if s == 31 {
                            let y = y as u32;
                            [0, 0, y / 1000, y / 100 % 10, y / 10 % 10, y % 10, 3, 7, 0, 0]
                        } else {
                            [
                                6,
                                doy / 100,
                                doy / 10 % 10,
                                doy % 10,
                                h / 10,
                                h % 10,
                                m / 10,
                                m % 10,
                                3,
                                (s - 30) as u32,
                            ]
                        };
                        let bits = chu_burst_bits(&digits, s == 31);
                        let k = ((frac - start) * 300.0) as usize;
                        tone = Some(if bits[k.min(109)] { 2225.0 } else { 2025.0 });
                    }
                }
            } else if frac < 0.3 && s != 29 {
                tone = Some(1000.0);
            }
            let x = match tone {
                Some(f) => {
                    phase += TAU * f / RATE;
                    0.5 * phase.sin() as f32
                }
                None => 0.0,
            };
            audio.push(x + 0.2 * nz.next());
        }
        let mut rx = TimeRx::new(RATE);
        rx.set_source(TimeSource::Chu);
        rx.set_year_hint(1999);
        let fixes = run(&mut rx, &audio);
        check(&fixes, "CHU");
        assert!(fixes.len() >= 8, "{} bursts", fixes.len());
        assert!(fixes.iter().any(|f| f.year_from_signal));
    }

    #[test]
    fn dial_picks_the_code() {
        assert_eq!(TimeSource::for_dial(60_000.0), TimeSource::Wwvb);
        assert_eq!(TimeSource::for_dial(7_850_000.0), TimeSource::Chu);
        assert_eq!(TimeSource::for_dial(10_000_000.0), TimeSource::Wwv);
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2026, 10, 24) * 86_400 + 12 * 3600 + 34 * 60 + 20, START);
    }
}
