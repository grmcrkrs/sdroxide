//! Classic FreeDV digital voice — 700D, 700E and 1600 — over codec2's
//! `freedv_api` (codec2 1.2.0, LGPL-2.1, David Rowe and contributors,
//! <https://github.com/drowe67/codec2>), linked statically and unmodified.
//!
//! Same shape as [`crate::RadeWorker`] so the controller can drive either:
//! receive audio in at the tap rate, decoded speech out at the audio rate, and
//! the mirror of that while transmitting. These modes are light enough to run
//! inline on the caller's thread; no worker thread is needed.

use std::collections::VecDeque;
use std::ffi::{c_int, c_void};

use sdroxide_dsp::MonoResampler;

use crate::RadeStats;

unsafe extern "C" {
    fn freedv_open(mode: c_int) -> *mut c_void;
    fn freedv_close(f: *mut c_void);
    fn freedv_tx(f: *mut c_void, mod_out: *mut i16, speech_in: *mut i16);
    fn freedv_nin(f: *mut c_void) -> c_int;
    fn freedv_rx(f: *mut c_void, speech_out: *mut i16, demod_in: *mut i16) -> c_int;
    fn freedv_get_n_speech_samples(f: *mut c_void) -> c_int;
    fn freedv_get_n_max_speech_samples(f: *mut c_void) -> c_int;
    fn freedv_get_n_nom_modem_samples(f: *mut c_void) -> c_int;
    fn freedv_get_n_tx_modem_samples(f: *mut c_void) -> c_int;
    fn freedv_get_speech_sample_rate(f: *mut c_void) -> c_int;
    fn freedv_get_modem_sample_rate(f: *mut c_void) -> c_int;
    fn freedv_get_modem_stats(f: *mut c_void, sync: *mut c_int, snr_est: *mut f32);
    fn freedv_rawdatarx(f: *mut c_void, packed_payload_bits: *mut u8, demod_in: *mut i16) -> c_int;
    fn freedv_get_bits_per_modem_frame(f: *mut c_void) -> c_int;
    fn freedv_set_frames_per_burst(f: *mut c_void, frames: c_int);
    fn freedv_gen_crc16(bytes: *const u8, nbytes: c_int) -> u16;
}

/// The classic modes offered, with codec2's mode numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClassicMode {
    M1600,
    M700D,
    M700E,
    /// The OFDM data modems FreeDATA uses; receive only here.
    DataC0,
    DataC1,
    DataC3,
    DataC4,
    DataC13,
}

impl ClassicMode {
    fn id(self) -> c_int {
        match self {
            ClassicMode::M1600 => 0,
            ClassicMode::M700D => 7,
            ClassicMode::M700E => 13,
            ClassicMode::DataC1 => 10,
            ClassicMode::DataC3 => 12,
            ClassicMode::DataC0 => 14,
            ClassicMode::DataC4 => 18,
            ClassicMode::DataC13 => 19,
        }
    }

    pub fn is_data(self) -> bool {
        matches!(
            self,
            ClassicMode::DataC0
                | ClassicMode::DataC1
                | ClassicMode::DataC3
                | ClassicMode::DataC4
                | ClassicMode::DataC13
        )
    }
}

/// Received data frames held for the controller at most.
const DATA_HOLD: usize = 64;

/// State for the data modes: one modem frame of bytes, whose last two are
/// codec2's CRC-16 over the rest (the `freedv_data_raw_tx` convention).
struct DataRx {
    buf: Vec<u8>,
    frames: VecDeque<Vec<u8>>,
    ok: u64,
    bad: u64,
}

/// Decoded speech kept for the audio path at most, in seconds.
const RX_HOLD_S: f64 = 2.0;

pub struct ClassicWorker {
    f: *mut c_void,
    modem_rate: f64,
    audio_rate: f64,
    rx_down: Option<MonoResampler>,
    rx_up: Option<MonoResampler>,
    tx_down: Option<MonoResampler>,
    tx_up: Option<MonoResampler>,
    demod: Vec<i16>,
    speech_out: Vec<i16>,
    rx_audio: VecDeque<f32>,
    mic: Vec<i16>,
    tx_audio: VecDeque<f32>,
    tx_on: bool,
    sync: bool,
    snr_db: f32,
    rx_level: f32,
    dropped: u64,
    data: Option<DataRx>,
}

// The codec2 state is owned exclusively by this handle and only touched
// through `&mut self` (or `&self` for read-only stats).
unsafe impl Send for ClassicWorker {}

impl ClassicWorker {
    pub fn new(mode: ClassicMode, rx_rate: f64, audio_rate: f64) -> Option<Self> {
        // SAFETY: freedv_open returns either a valid handle or null.
        let f = unsafe { freedv_open(mode.id()) };
        if f.is_null() {
            return None;
        }
        // SAFETY: f is a valid handle from here until Drop.
        let (modem_rate, speech_rate, max_speech, frame_bytes) = unsafe {
            (
                f64::from(freedv_get_modem_sample_rate(f)),
                f64::from(freedv_get_speech_sample_rate(f)),
                freedv_get_n_max_speech_samples(f).max(0) as usize,
                (freedv_get_bits_per_modem_frame(f).max(0) / 8) as usize,
            )
        };
        if mode.is_data() {
            // One modem frame per burst, as FreeDATA and codec2's own
            // freedv_data_raw_rx run it; without this the receiver stays in
            // a burst after the first frame and misses the next preamble.
            // SAFETY: valid handle.
            unsafe { freedv_set_frames_per_burst(f, 1) };
        }
        // Data modes have no speech path; keep the resamplers trivial.
        let speech_rate = if mode.is_data() { modem_rate } else { speech_rate };
        let data = mode.is_data().then(|| DataRx {
            buf: vec![0; frame_bytes.max(2)],
            frames: VecDeque::new(),
            ok: 0,
            bad: 0,
        });
        Some(ClassicWorker {
            f,
            modem_rate,
            audio_rate,
            rx_down: MonoResampler::new(rx_rate, modem_rate),
            rx_up: MonoResampler::new(speech_rate, audio_rate),
            tx_down: MonoResampler::new(audio_rate, speech_rate),
            tx_up: MonoResampler::new(modem_rate, audio_rate),
            demod: Vec::new(),
            speech_out: vec![0; max_speech],
            rx_audio: VecDeque::new(),
            mic: Vec::new(),
            tx_audio: VecDeque::new(),
            tx_on: false,
            sync: false,
            snr_db: 0.0,
            rx_level: 0.0,
            dropped: 0,
            data,
        })
    }

    /// Feed receive audio at the tap rate.
    pub fn push_rx(&mut self, audio: &[f32]) {
        let mut at_modem = Vec::with_capacity(audio.len());
        resample(&mut self.rx_down, audio, &mut at_modem);
        self.demod.extend(at_modem.iter().map(|&s| to_i16(s)));
        let mut speech = Vec::new();
        loop {
            // SAFETY: valid handle; buffers are sized by codec2's own figures.
            let nin = unsafe { freedv_nin(self.f) } as usize;
            if self.demod.len() < nin {
                break;
            }
            if let Some(d) = self.data.as_mut() {
                // SAFETY: buf holds one whole modem frame of payload bytes.
                let n = unsafe {
                    freedv_rawdatarx(self.f, d.buf.as_mut_ptr(), self.demod.as_mut_ptr())
                };
                self.demod.drain(..nin);
                let n = (n.max(0) as usize).min(d.buf.len());
                if n >= 3 {
                    // SAFETY: n - 2 bytes of buf are initialised.
                    let crc = unsafe { freedv_gen_crc16(d.buf.as_ptr(), (n - 2) as c_int) };
                    if crc == u16::from_be_bytes([d.buf[n - 2], d.buf[n - 1]]) {
                        d.ok += 1;
                        d.frames.push_back(d.buf[..n - 2].to_vec());
                        if d.frames.len() > DATA_HOLD {
                            d.frames.pop_front();
                        }
                    } else {
                        d.bad += 1;
                    }
                }
                continue;
            }
            let n =
                unsafe { freedv_rx(self.f, self.speech_out.as_mut_ptr(), self.demod.as_mut_ptr()) };
            self.demod.drain(..nin);
            let n = (n.max(0) as usize).min(self.speech_out.len());
            speech.extend(self.speech_out[..n].iter().map(|&s| f32::from(s) / 32768.0));
        }
        let (mut sync, mut snr) = (0, 0.0f32);
        // SAFETY: valid handle, plain out-pointers.
        unsafe { freedv_get_modem_stats(self.f, &mut sync, &mut snr) };
        self.sync = sync != 0;
        self.snr_db = snr;
        if !speech.is_empty() {
            let peak = speech.iter().fold(0.0f32, |m, s| m.max(s.abs()));
            self.rx_level = peak.min(1.0);
            let mut up = Vec::new();
            resample(&mut self.rx_up, &speech, &mut up);
            self.rx_audio.extend(up);
            let cap = (RX_HOLD_S * self.audio_rate) as usize;
            if self.rx_audio.len() > cap {
                let over = self.rx_audio.len() - cap;
                self.rx_audio.drain(..over);
                self.dropped += over as u64;
            }
        }
    }

    /// Move all decoded speech out, at the audio rate.
    pub fn pop_rx(&mut self, out: &mut Vec<f32>) -> usize {
        let n = self.rx_audio.len();
        out.extend(self.rx_audio.drain(..));
        n
    }

    /// Data frames received with a good CRC since the last call, CRC removed.
    pub fn pop_frames(&mut self) -> Vec<Vec<u8>> {
        self.data.as_mut().map(|d| d.frames.drain(..).collect()).unwrap_or_default()
    }

    /// Data frames seen with a good and a bad CRC.
    pub fn data_counts(&self) -> (u64, u64) {
        self.data.as_ref().map_or((0, 0), |d| (d.ok, d.bad))
    }

    /// Feed microphone audio at the audio rate while transmitting.
    pub fn push_mic(&mut self, audio: &[f32]) {
        if !self.tx_on || self.data.is_some() {
            return;
        }
        let mut at_speech = Vec::with_capacity(audio.len());
        resample(&mut self.tx_down, audio, &mut at_speech);
        self.mic.extend(at_speech.iter().map(|&s| to_i16(s)));
        self.encode_frames();
    }

    fn encode_frames(&mut self) {
        // SAFETY: valid handle.
        let (n_speech, n_mod) = unsafe {
            (
                freedv_get_n_speech_samples(self.f) as usize,
                (freedv_get_n_nom_modem_samples(self.f).max(freedv_get_n_tx_modem_samples(self.f)))
                    as usize,
            )
        };
        let mut modem = vec![0i16; n_mod];
        while self.mic.len() >= n_speech {
            // SAFETY: mic holds at least n_speech samples; modem holds n_mod.
            unsafe { freedv_tx(self.f, modem.as_mut_ptr(), self.mic.as_mut_ptr()) };
            self.mic.drain(..n_speech);
            let m: Vec<f32> = modem.iter().map(|&s| f32::from(s) / 32768.0).collect();
            let mut up = Vec::new();
            resample(&mut self.tx_up, &m, &mut up);
            self.tx_audio.extend(up);
        }
    }

    /// Fill `out` with transmit audio, zero-padding; returns samples of signal.
    pub fn pop_tx(&mut self, out: &mut [f32]) -> usize {
        let n = out.len().min(self.tx_audio.len());
        for (o, s) in out.iter_mut().zip(self.tx_audio.drain(..n)) {
            *o = s;
        }
        out[n..].fill(0.0);
        n
    }

    /// Start or end an over. Ending pads the last partial frame with silence
    /// so the final syllable is sent.
    pub fn set_tx(&mut self, on: bool) {
        if self.tx_on && !on && !self.mic.is_empty() {
            // SAFETY: valid handle.
            let n_speech = unsafe { freedv_get_n_speech_samples(self.f) } as usize;
            self.mic.resize(n_speech, 0);
            self.encode_frames();
        }
        if on && !self.tx_on {
            self.mic.clear();
            self.tx_audio.clear();
        }
        self.tx_on = on;
    }

    /// Transmit samples queued and not yet taken.
    pub fn tx_pending(&self) -> usize {
        self.tx_audio.len()
    }

    pub fn tx_drained(&self) -> bool {
        self.tx_audio.is_empty()
    }

    pub fn reset(&mut self) {
        self.demod.clear();
        self.rx_audio.clear();
        self.mic.clear();
        self.tx_audio.clear();
        if let Some(d) = self.data.as_mut() {
            d.frames.clear();
        }
    }

    pub fn stats(&self) -> RadeStats {
        RadeStats {
            sync: self.sync,
            snr_db: self.snr_db,
            freq_offset_hz: 0.0,
            rx_level: self.rx_level,
            eoo_count: 0,
            dropped: self.dropped,
        }
    }

    /// Modem sample rate codec2 runs at (8 kHz for these modes).
    pub fn modem_rate(&self) -> f64 {
        self.modem_rate
    }
}

impl Drop for ClassicWorker {
    fn drop(&mut self) {
        // SAFETY: f came from freedv_open and is closed exactly once.
        unsafe { freedv_close(self.f) };
    }
}

fn to_i16(s: f32) -> i16 {
    (s * 32767.0).clamp(-32768.0, 32767.0) as i16
}

fn resample(r: &mut Option<MonoResampler>, input: &[f32], out: &mut Vec<f32>) {
    match r {
        Some(r) => r.push(input, out),
        None => out.extend_from_slice(input),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A transmitter's own modem audio, fed back to a receiver, locks it.
    #[test]
    fn loopback_locks_in_every_mode() {
        for mode in [ClassicMode::M700D, ClassicMode::M700E, ClassicMode::M1600] {
            let mut tx = ClassicWorker::new(mode, 48_000.0, 48_000.0).expect("open");
            let mut rx = ClassicWorker::new(mode, 48_000.0, 48_000.0).expect("open");
            tx.set_tx(true);
            let tone: Vec<f32> = (0..48_000 * 6).map(|i| 0.3 * (i as f32 * 0.05).sin()).collect();
            let mut locked = false;
            let mut speech = Vec::new();
            for chunk in tone.chunks(4800) {
                tx.push_mic(chunk);
                let mut out = vec![0.0f32; 4800];
                tx.pop_tx(&mut out);
                rx.push_rx(&out);
                rx.pop_rx(&mut speech);
                locked |= rx.stats().sync;
            }
            assert!(locked, "{mode:?} never synced");
            assert!(!speech.is_empty(), "{mode:?} decoded no speech");
        }
    }

    unsafe extern "C" {
        fn freedv_rawdatatx(f: *mut c_void, mod_out: *mut i16, packed_payload_bits: *mut u8);
        fn freedv_rawdatapreambletx(f: *mut c_void, mod_out: *mut i16) -> c_int;
        fn freedv_rawdatapostambletx(f: *mut c_void, mod_out: *mut i16) -> c_int;
        fn freedv_get_n_tx_preamble_modem_samples(f: *mut c_void) -> c_int;
        fn freedv_get_n_tx_postamble_modem_samples(f: *mut c_void) -> c_int;
    }

    /// Bursts made the way FreeDATA / `freedv_data_raw_tx` makes them decode
    /// back to the same payload, CRC checked, in every data mode.
    #[test]
    fn data_modes_receive_codec2_bursts() {
        for mode in [
            ClassicMode::DataC0,
            ClassicMode::DataC1,
            ClassicMode::DataC3,
            ClassicMode::DataC4,
            ClassicMode::DataC13,
        ] {
            let mut audio: Vec<i16> = vec![0; 8000];
            let mut payloads = Vec::new();
            // SAFETY: a private transmit handle, buffers sized by codec2.
            unsafe {
                let f = freedv_open(mode.id());
                assert!(!f.is_null(), "{mode:?}");
                freedv_set_frames_per_burst(f, 1);
                let nbytes = (freedv_get_bits_per_modem_frame(f) / 8) as usize;
                let npre = freedv_get_n_tx_preamble_modem_samples(f) as usize;
                let ntx = freedv_get_n_tx_modem_samples(f) as usize;
                let npost = freedv_get_n_tx_postamble_modem_samples(f) as usize;
                for burst in 0..2u8 {
                    let mut buf = vec![0i16; npre.max(ntx).max(npost)];
                    let n = freedv_rawdatapreambletx(f, buf.as_mut_ptr()) as usize;
                    audio.extend_from_slice(&buf[..n]);
                    let mut bytes: Vec<u8> = (0..nbytes)
                        .map(|i| (i as u8).wrapping_mul(7).wrapping_add(burst))
                        .collect();
                    let crc = freedv_gen_crc16(bytes.as_ptr(), (nbytes - 2) as c_int);
                    bytes[nbytes - 2..].copy_from_slice(&crc.to_be_bytes());
                    payloads.push(bytes[..nbytes - 2].to_vec());
                    freedv_rawdatatx(f, buf.as_mut_ptr(), bytes.as_mut_ptr());
                    audio.extend_from_slice(&buf[..ntx]);
                    let n = freedv_rawdatapostambletx(f, buf.as_mut_ptr()) as usize;
                    audio.extend_from_slice(&buf[..n]);
                    audio.extend(std::iter::repeat_n(0, 8000));
                }
                // Room for the receiver to give up sync and flush the last frame.
                audio.extend(std::iter::repeat_n(0, 8000 * 4));
                freedv_close(f);
            }
            let mut rx = ClassicWorker::new(mode, 8000.0, 8000.0).expect("open");
            let f32s: Vec<f32> = audio.iter().map(|&s| f32::from(s) / 32768.0).collect();
            for chunk in f32s.chunks(800) {
                rx.push_rx(chunk);
            }
            let got = rx.pop_frames();
            assert_eq!(got, payloads, "{mode:?}: counts {:?}", rx.data_counts());
        }
    }
}
