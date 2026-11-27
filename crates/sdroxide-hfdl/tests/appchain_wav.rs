//! Replay a wideband I/Q WAV through the *app's* exact HFDL chain —
//! `sdroxide_dsp::Ddc` (the halfband chain the engine uses) into
//! `xng_mode_hfdl::HfdlChannelDecoder` — and report FCS tallies. This is the
//! reference the `xng-mode-hfdl` `offair_wav` bench is compared against, to
//! tell a decoder problem from a front-end (Ddc) problem.
//!
//! Env: HFDL_WAV (path), HFDL_CENTER_HZ, HFDL_FREQS (kHz, comma list),
//! HFDL_MAX_SECS.

use sdroxide_dsp::{Complex32, Ddc};
use std::io::{Read, Seek, SeekFrom};
use xng_mode_hfdl::HfdlChannelDecoder;

struct Wav {
    rate: f64,
    channels: usize,
    data_off: u64,
    data_len: u64,
}

fn wav_info(path: &str) -> Wav {
    let mut f = std::fs::File::open(path).unwrap();
    let mut riff = [0u8; 12];
    f.read_exact(&mut riff).unwrap();
    assert!(&riff[0..4] == b"RIFF" && &riff[8..12] == b"WAVE", "not a WAVE file");
    let mut rate = 0u32;
    let mut channels = 0u16;
    let mut data_off = 0u64;
    let mut data_len = 0u64;
    loop {
        let mut hdr = [0u8; 8];
        if f.read_exact(&mut hdr).is_err() {
            break;
        }
        let id = &hdr[0..4];
        let len = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]) as u64;
        if id == b"fmt " {
            let mut buf = vec![0u8; len as usize];
            f.read_exact(&mut buf).unwrap();
            assert!(buf.len() >= 16, "short fmt");
            let tag = u16::from_le_bytes([buf[0], buf[1]]);
            assert!(tag == 3, "need IEEE float (tag 3), got {tag}");
            channels = u16::from_le_bytes([buf[2], buf[3]]);
            rate = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
        } else if id == b"data" {
            data_off = f.stream_position().unwrap();
            data_len = len;
            break;
        } else {
            f.seek(SeekFrom::Current(len as i64 + (len & 1) as i64)).unwrap();
        }
    }
    assert!(rate > 0 && channels >= 2, "bad wav fmt");
    Wav { rate: rate as f64, channels: channels as usize, data_off, data_len }
}

struct Lane {
    ddc: Ddc,
    dec: HfdlChannelDecoder,
    lane: Vec<Complex32>,
}

impl Lane {
    fn new(rate: f64, center: f64, freq_hz: f64) -> Self {
        let mut ddc = Ddc::new(rate, 24_000.0);
        ddc.set_offset_hz(freq_hz - center);
        let out_rate = ddc.out_rate();
        Lane { ddc, dec: HfdlChannelDecoder::new(out_rate, 0.0).expect("decoder"), lane: Vec::new() }
    }
    fn feed(&mut self, block: &[Complex32]) -> (u64, f32) {
        self.lane.clear();
        self.ddc.process(block, &mut self.lane);
        let mut evs = 0u64;
        for e in self.dec.process(&self.lane) {
            let _ = e;
            evs += 1;
        }
        (evs, self.dec.level_dbfs())
    }
}

#[test]
#[ignore]
fn appchain_wav() {
    let path = std::env::var("HFDL_WAV").expect("HFDL_WAV not set");
    let center: f64 = std::env::var("HFDL_CENTER_HZ").expect("HFDL_CENTER_HZ not set").parse().unwrap();
    let w = wav_info(&path);
    let max_secs: f64 = std::env::var("HFDL_MAX_SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(f64::INFINITY);

    let freqs: Vec<f64> = std::env::var("HFDL_FREQS").expect("HFDL_FREQS not set")
        .split(',')
        .filter_map(|s| s.trim().parse::<f64>().ok())
        .map(|k| k * 1000.0)
        .collect();
    assert!(!freqs.is_empty(), "HFDL_FREQS empty");

    let mut lanes: Vec<(f64, Lane)> = freqs.iter().map(|&f| (f, Lane::new(w.rate, center, f))).collect();

    let mut file = std::fs::File::open(&path).unwrap();
    file.seek(SeekFrom::Start(w.data_off)).unwrap();
    let total_frames = (w.data_len / (w.channels as u64 * 4)) as u64;
    let total_frames = if max_secs.is_finite() { total_frames.min((max_secs * w.rate) as u64) } else { total_frames };
    let block_frames = 65_536usize;
    let mut done = 0u64;
    let mut ev_tot = vec![0u64; lanes.len()];
    let mut lvl = vec![f32::NEG_INFINITY; lanes.len()];

    while done < total_frames {
        let n = block_frames.min((total_frames - done) as usize);
        let mut bytes = vec![0u8; n * w.channels * 4];
        if file.read_exact(&mut bytes).is_err() {
            break;
        }
        let mut block = Vec::with_capacity(n);
        for fr in bytes.chunks_exact(w.channels * 4) {
            let i = f32::from_le_bytes([fr[0], fr[1], fr[2], fr[3]]);
            let q = f32::from_le_bytes([fr[4], fr[5], fr[6], fr[7]]);
            block.push(Complex32::new(i, q));
        }
        for (idx, (_, lane)) in lanes.iter_mut().enumerate() {
            let (evs, l) = lane.feed(&block);
            ev_tot[idx] += evs;
            lvl[idx] = lvl[idx].max(l);
        }
        done += n as u64;
    }

    // fcs_stats() is cumulative since parser creation — read it ONCE here,
    // not per block (per-block accumulation would count every frame once per
    // subsequent block and inflate the totals).
    let totals: Vec<[u64; 4]> = lanes
        .iter()
        .map(|(_, l)| {
            let s = l.dec.fcs_stats();
            [s.frames_ok, s.frames_bad, s.lpdus_ok, s.lpdus_bad]
        })
        .collect();

    println!("APPCHAIN WAV rate={} center={center} analysed={}s", w.rate, done as f64 / w.rate);
    for (idx, (f, _)) in lanes.iter().enumerate() {
        let t = totals[idx];
        println!(
            "CHAN {:>8.0} kHz  events={:<5} frames_ok={:<5} frames_bad={:<5} lpdus_ok={:<5} lpdus_bad={}  level={:.1} dBFS",
            f / 1000.0,
            ev_tot[idx],
            t[0],
            t[1],
            t[2],
            t[3],
            lvl[idx],
        );
    }
}
