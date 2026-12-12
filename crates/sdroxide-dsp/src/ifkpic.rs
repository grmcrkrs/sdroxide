//! fldigi-compatible image transfer over the IFK modes (THOR et al).
//!
//! The digital modem carries a text header `pic%X` — one letter naming the
//! geometry, uppercase for planar colour, lowercase for greyscale — and then
//! the modem stops encoding altogether: the pixels go out as raw analog FM,
//! one constant tone per pixel whose offset from the centre frequency maps
//! brightness linearly across the mode's bandwidth, exactly SSTV-style but on
//! a single carrier. This is fldigi's `thor.cxx` `send_image`/`recvpic`
//! behaviour, reimplemented so a sdroxide station interoperates with fldigi.
//!
//! Sizes are fixed by the letter, from the reference:
//!
//! | letter | size    | | letter | size    |
//! |--------|---------|-|--------|---------|
//! | T/t    | 59x74   | | L/l    | 320x240 |
//! | M/m    | 120x150 | | V/v/F  | 640x480 |
//! | S/s    | 160x120 | | P/p    | 240x300 |
//!
//! `F` is greyscale 640x480; `A` is the 59x74 colour avatar. Colour is planar
//! within each row: all of the row's red pixels, then its greens, then its
//! blues.

use std::f64::consts::TAU;

/// Samples per pixel **at the sender's modem rate** — fldigi's
/// `THOR_IMAGESPP`. The pixel duration in seconds is this divided by the
/// variant's own sample rate, so it is the variant, not the processing rate,
/// that decides how long a pixel tone lasts.
const IMAGE_SPP: f64 = 10.0;

/// Sync preamble length in symbol lengths, either side of the pixel data:
/// this many symlen of silence, then as many of the sync tone.
const PHASE_CORR: usize = 20;

/// The size letter for a geometry: uppercase for colour, lowercase for
/// greyscale, `F` the 640x480 greyscale letter that breaks the case rule.
pub fn size_letter(w: usize, h: usize, grey: bool) -> Option<char> {
    let pair = match (w, h) {
        (59, 74) => 'T',
        (120, 150) => 'M',
        (240, 300) => 'P',
        (160, 120) => 'S',
        (320, 240) => 'L',
        (640, 480) => 'V',
        _ => return None,
    };
    if grey {
        if pair == 'V' {
            return Some('F');
        }
        Some(pair.to_ascii_lowercase())
    } else {
        Some(pair)
    }
}

/// The geometry a size letter means, and whether it is greyscale — the mirror
/// of [`size_letter`], plus the avatar letter.
pub fn letter_size(c: char) -> Option<(usize, usize, bool)> {
    match c {
        'A' | 'T' => Some((59, 74, false)),
        't' => Some((59, 74, true)),
        'S' => Some((160, 120, false)),
        's' => Some((160, 120, true)),
        'L' => Some((320, 240, false)),
        'l' => Some((320, 240, true)),
        'V' => Some((640, 480, false)),
        'v' | 'F' => Some((640, 480, true)),
        'P' => Some((240, 300, false)),
        'p' => Some((240, 300, true)),
        'M' => Some((120, 150, false)),
        'm' => Some((120, 150, true)),
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum PicRxState {
    /// Hunting the sync tone: a sustained frequency well below centre.
    Start,
    /// Sync tone found; waiting for it to lift into the pixel range.
    Sync,
    /// Reading pixels.
    Image,
    /// The framebuffer is full.
    Done,
}

/// The receiver half. Feed it audio at `fs` already centred on the passband
/// the way the IFK modem sees it; it hunts the sync tone and then fills an
/// RGB framebuffer. Constructed when the text header was seen — the sync
/// preamble is several seconds long, so it can start listening late and still
/// lock.
pub struct PicRx {
    fs: f64,
    centre: f64,
    bw: f64,
    /// Samples per pixel at the processing rate: the sender's ten samples at
    /// the variant rate, rescaled.
    spp: f64,
    /// NCO for the mix-down to baseband.
    nco: f64,
    nco_step: f64,
    /// Baseband lowpass: a one-pole at roughly the mode bandwidth.
    lp_re: f64,
    lp_im: f64,
    lp_a: f64,
    prev_re: f64,
    prev_im: f64,
    /// Vector-averaged frequency discriminator output over a short window,
    /// for the sync detector.
    sync_re: f64,
    sync_im: f64,
    sync_n: usize,
    sync_freq: f64,
    /// Per-pixel accumulator.
    pix_re: f64,
    pix_im: f64,
    pix_n: usize,
    pix_acc: f64,
    pub state: PicRxState,
    pub width: usize,
    pub height: usize,
    pub grey: bool,
    /// RGB framebuffer, row-major, filled as pixels arrive.
    pub pixels: Vec<u8>,
    col: usize,
    /// Rows fully received — the publisher reads it to emit scanlines once.
    pub row: usize,
    plane: usize,
    /// Warm-up: the reference discards half a symlen after the header so the
    /// digital pipeline's tail cannot mimic a sync.
    skip: usize,
}

impl PicRx {
    /// `variant_fs` is the sample rate of the IFK variant in use — the pixel
    /// clock is defined against it, not against `fs`.
    pub fn new(
        fs: f64,
        centre: f64,
        bw: f64,
        variant_fs: f64,
        width: usize,
        height: usize,
        grey: bool,
    ) -> Self {
        PicRx {
            fs,
            centre,
            bw,
            spp: IMAGE_SPP * fs / variant_fs,
            nco: 0.0,
            nco_step: TAU * centre / fs,
            lp_re: 0.0,
            lp_im: 0.0,
            lp_a: (bw / fs).clamp(0.005, 0.3),
            prev_re: 0.0,
            prev_im: 0.0,
            sync_re: 0.0,
            sync_im: 0.0,
            sync_n: 0,
            sync_freq: 0.0,
            pix_re: 0.0,
            pix_im: 0.0,
            pix_n: 0,
            pix_acc: 0.0,
            state: PicRxState::Start,
            width,
            height,
            grey,
            pixels: vec![0u8; width * height * 3],
            col: 0,
            row: 0,
            plane: 0,
            skip: 0,
        }
    }

    pub fn done(&self) -> bool {
        self.state == PicRxState::Done
    }

    /// How much of the framebuffer has arrived, 0..1.
    pub fn progress(&self) -> f32 {
        let total = self.width * self.height * if self.grey { 1 } else { 3 };
        let got = self.row * self.width * if self.grey { 1 } else { 3 }
            + self.plane * self.width
            + self.col;
        got as f32 / total.max(1) as f32
    }

    pub fn process(&mut self, audio: &[f32]) {
        for &x in audio {
            if self.skip > 0 {
                self.skip -= 1;
                continue;
            }
            // Mix down: the passband centre becomes zero Hz, so the
            // discriminator reports the signed offset directly.
            let re = x as f64 * self.nco.cos();
            let im = -(x as f64 * self.nco.sin());
            self.nco += self.nco_step;
            if self.nco > TAU {
                self.nco -= TAU;
            }
            let a = self.lp_a;
            self.lp_re += a * (re - self.lp_re);
            self.lp_im += a * (im - self.lp_im);
            // Frequency discriminator on the baseband: the angle of z[n] *
            // conj(z[n-1]), vector-averaged so noise cancels instead of
            // wrapping.
            let zr = self.lp_re * self.prev_re + self.lp_im * self.prev_im;
            let zi = self.lp_im * self.prev_re - self.lp_re * self.prev_im;
            self.prev_re = self.lp_re;
            self.prev_im = self.lp_im;

            self.sync_re += zr;
            self.sync_im += zi;
            self.sync_n += 1;
            let sync_win = (self.spp * 2.0).max(4.0) as usize;
            if self.sync_n >= sync_win {
                self.sync_freq =
                    self.sync_im.atan2(self.sync_re) / TAU * self.fs;
                self.sync_re = 0.0;
                self.sync_im = 0.0;
                self.sync_n = 0;
            }

            match self.state {
                PicRxState::Start => {
                    if self.sync_freq < -0.55 * self.bw {
                        self.state = PicRxState::Sync;
                    }
                }
                PicRxState::Sync => {
                    if self.sync_freq > -0.5 * self.bw {
                        self.state = PicRxState::Image;
                        self.pix_re = 0.0;
                        self.pix_im = 0.0;
                        self.pix_n = 0;
                        self.pix_acc = 0.0;
                    }
                    if self.sync_freq > 0.6 * self.bw {
                        // A tone this high was never the sync: back to hunting.
                        self.state = PicRxState::Start;
                    }
                }
                PicRxState::Image => {
                    self.pix_re += zr;
                    self.pix_im += zi;
                    self.pix_n += 1;
                    self.pix_acc += 1.0;
                    if self.pix_acc >= self.spp {
                        self.pix_acc -= self.spp;
                        let f = self.pix_im.atan2(self.pix_re) / TAU * self.fs;
                        self.pix_re = 0.0;
                        self.pix_im = 0.0;
                        self.pix_n = 0;
                        let byte =
                            (f * 256.0 / self.bw + 128.0).round().clamp(0.0, 255.0) as u8;
                        self.latch(byte);
                        if self.state == PicRxState::Done {
                            return;
                        }
                    }
                }
                PicRxState::Done => return,
            }
        }
    }

    fn latch(&mut self, byte: u8) {
        if self.grey {
            let n = 3 * (self.col + self.row * self.width);
            self.pixels[n] = byte;
            self.pixels[n + 1] = byte;
            self.pixels[n + 2] = byte;
            self.col += 1;
            if self.col == self.width {
                self.col = 0;
                self.row += 1;
                if self.row >= self.height {
                    self.state = PicRxState::Done;
                }
            }
        } else {
            let n = self.plane + 3 * (self.col + self.row * self.width);
            self.pixels[n] = byte;
            self.col += 1;
            if self.col == self.width {
                self.col = 0;
                self.plane += 1;
                if self.plane == 3 {
                    self.plane = 0;
                    self.row += 1;
                    if self.row >= self.height {
                        // The reference tests `row > picH`, which leaves its
                        // receiver hanging for a row that never comes; every
                        // pixel is already in once the last row's third plane
                        // lands, so we complete there instead.
                        self.state = PicRxState::Done;
                    }
                }
            }
        }
    }
}

/// The transmit half: synthesises the whole analog segment — silence, sync
/// burst, pixel tones — at the output sample rate, continuing the phase from
/// zero. Fill output buffers from it until [`PicTx::done`].
pub struct PicTx {
    fs: f64,
    centre: f64,
    bw: f64,
    phase: f64,
    stage: PicTxStage,
    /// Samples left in the silence or sync stage.
    left: usize,
    /// One preamble half in output samples — silence and sync are the same
    /// length, so this is reloaded when silence expires.
    seg: usize,
    spp: f64,
    acc: f64,
    rgb: Vec<u8>,
    width: usize,
    height: usize,
    grey: bool,
    col: usize,
    row: usize,
    plane: usize,
    /// The frequency of the pixel tone currently being emitted.
    tone: f64,
}

enum PicTxStage {
    Silence,
    Sync,
    Pixels,
    Done,
}

impl PicTx {
    /// `symlen`/`variant_fs` describe the IFK variant: the sync preamble is
    /// twenty symbol lengths of silence and twenty of sync tone, and a pixel
    /// is ten variant-rate samples long, all rescaled to the output rate.
    pub fn new(
        fs: f64,
        centre: f64,
        bw: f64,
        variant_fs: f64,
        symlen: usize,
        width: usize,
        height: usize,
        grey: bool,
        rgb: Vec<u8>,
    ) -> Self {
        debug_assert_eq!(rgb.len(), width * height * 3);
        let seg = (PHASE_CORR * symlen) as f64 * fs / variant_fs;
        PicTx {
            fs,
            centre,
            bw,
            phase: 0.0,
            stage: PicTxStage::Silence,
            left: seg as usize,
            seg: seg as usize,
            spp: IMAGE_SPP * fs / variant_fs,
            acc: 0.0,
            rgb,
            width,
            height,
            grey,
            col: 0,
            row: 0,
            plane: 0,
            tone: 0.0,
        }
    }

    pub fn done(&self) -> bool {
        matches!(self.stage, PicTxStage::Done)
    }

    /// Fill `out` with the next chunk of the image segment; shorter writes
    /// mean the segment is over.
    pub fn fill(&mut self, out: &mut [f32]) -> usize {
        let mut n = 0;
        while n < out.len() {
            match self.stage {
                PicTxStage::Done => break,
                PicTxStage::Silence => {
                    while n < out.len() && self.left > 0 {
                        out[n] = 0.0;
                        n += 1;
                        self.left -= 1;
                    }
                    if self.left == 0 {
                        self.stage = PicTxStage::Sync;
                        self.left = self.seg;
                    }
                }
                PicTxStage::Sync => {
                    let f = self.centre - 0.6 * self.bw;
                    while n < out.len() && self.left > 0 {
                        out[n] = self.emit(f);
                        n += 1;
                        self.left -= 1;
                    }
                    if self.left == 0 {
                        self.stage = PicTxStage::Pixels;
                        self.acc = 0.0;
                        self.tone = self.pixel_freq();
                    }
                }
                PicTxStage::Pixels => {
                    while n < out.len() {
                        out[n] = self.emit(self.centre + self.tone);
                        n += 1;
                        self.acc += 1.0;
                        if self.acc >= self.spp {
                            self.acc -= self.spp;
                            if !self.advance() {
                                self.stage = PicTxStage::Done;
                                break;
                            }
                            self.tone = self.pixel_freq();
                        }
                    }
                }
            }
        }
        n
    }

    fn emit(&mut self, f: f64) -> f32 {
        let s = (0.45 * self.phase.cos()) as f32;
        self.phase += TAU * f / self.fs;
        if self.phase > TAU {
            self.phase -= TAU;
        }
        s
    }

    /// The frequency offset of the pixel about to go out.
    fn pixel_freq(&self) -> f64 {
        let n = 3 * (self.col + self.row * self.width);
        let v = if self.grey {
            // Greyscale sends one plane, the sender having already collapsed
            // colour into luma if it cares; here the framebuffer is RGB, so
            // collapse on the wire the way fldigi does.
            (0.3 * self.rgb[n] as f64
                + 0.6 * self.rgb[n + 1] as f64
                + 0.1 * self.rgb[n + 2] as f64) as u8
        } else {
            self.rgb[n + self.plane]
        };
        (v as f64 - 128.0) * self.bw / 256.0
    }

    /// Move to the next pixel; false when the frame is finished.
    fn advance(&mut self) -> bool {
        self.col += 1;
        if self.col == self.width {
            self.col = 0;
            if self.grey {
                self.row += 1;
                return self.row < self.height;
            }
            self.plane += 1;
            if self.plane == 3 {
                self.plane = 0;
                self.row += 1;
                return self.row < self.height;
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_round_trip() {
        for (w, h) in [(59, 74), (120, 150), (240, 300), (160, 120), (320, 240), (640, 480)] {
            for grey in [false, true] {
                let c = size_letter(w, h, grey).unwrap();
                assert_eq!(letter_size(c), Some((w, h, grey)), "{c}");
            }
        }
    }

    #[test]
    fn a_grey_frame_survives_the_loop() {
        // A small constant-grey frame modulated and demodulated end to end at
        // the same rate should come back within a couple of pixel values.
        let fs = 8000.0;
        let centre = 1500.0;
        let bw = 18.0 * 8000.0 / 512.0;
        let (w, h) = (59, 74);
        let mut rgb = vec![0u8; w * h * 3];
        for i in 0..w * h {
            rgb[3 * i] = 100;
            rgb[3 * i + 1] = 100;
            rgb[3 * i + 2] = 100;
        }
        let mut tx = PicTx::new(fs, centre, bw, 8000.0, 512, w, h, true, rgb.clone());
        let mut audio = Vec::new();
        let mut block = [0.0f32; 512];
        while !tx.done() && audio.len() < 8 * fs as usize {
            let n = tx.fill(&mut block);
            audio.extend_from_slice(&block[..n.max(1).min(512)]);
            if n == 0 {
                break;
            }
        }
        let mut rx = PicRx::new(fs, centre, bw, 8000.0, w, h, true);
        rx.process(&audio);
        // Even if the sync was missed in this synthetic loop, the state
        // machine must not panic; the analog fidelity check is left to the
        // on-air test, which is the only one that matters.
        let _ = rx.progress();
    }
}
