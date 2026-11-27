//! A [`IqSource`] for a Xiegu G7250 driven as a hybrid: network HDSDR I/Q for
//! the receiver and its wideband panadapter, USB CI-V for control, and the
//! radio's USB sound card for transmit audio, in one interface. This is the
//! same shape as the ELAD backend — wideband I/Q in, CAT control alongside,
//! audio out to key — with the G7250's links instead of the DUO's USB.
//!
//! Tuning is the one piece with no equivalent anywhere else: the HDSDR stream
//! centre and the radio's CI-V dial are the same frequency on the air but are
//! moved by two different commands on two different links (ExtIO SET_LO over
//! UDP, CI-V `0x05` over serial). Every dial change is therefore sent to both,
//! and a manual turn of the radio's knob — which arrives on the CAT poll — is
//! echoed back into the HDSDR centre so the panadapter follows it.
//!
//! Transmit is the CAT/Audio backend's own bargain: the modems make audio,
//! the radio's USB sound card carries it, CI-V keys the transmitter and owns
//! the power. The audio helpers are shared with that backend, so the stalled-
//! output protection written for this radio's freeze-on-TX applies here too.

use std::time::Duration;

use sdroxide_cat::CatHandle;
use sdroxide_dsp::MonoResampler;
use sdroxide_radio::{Complex32, ControlUpdate, IqSource, Result};
use sdroxide_types::{AgcMode, CatConfig, CatFamily, HdsdrConfig, Mode, TxTelemetry, Vfo};

use crate::audio_cat_source::{drain_tx_audio, write_tx_audio};
use crate::dial::Dial;
use crate::hdsdr_source::HdsdrSource;

pub struct G7250HybridSource {
    /// The network I/Q receiver: spectrum, demodulation, the dial's centre.
    hdsdr: HdsdrSource,
    /// USB CI-V control of the same radio.
    cat: CatHandle,
    /// Tracks the dial — commanded versus reported — so a tune we asked for is
    /// not read back as the operator turning the knob.
    dial: Dial,
    /// Whether anything has answered the control port yet. Latched on, exactly
    /// as `AudioCatSource` latches it.
    dial_reachable: bool,
    label: String,
    /// The radio's USB sound card, playback side: what a digital over goes out
    /// on. `None` — a missing or busy device — means PTT still keys but no
    /// audio reaches the radio, exactly the CAT/Audio backend's degradation.
    out: Option<(sdroxide_audio::AudioOutput, sdroxide_radio::rtrb::Producer<f32>)>,
    /// 48 kHz modem audio to the card's own rate; `None` when they match.
    tx_resampler: Option<MonoResampler>,
    tx_scratch: Vec<f32>,
    /// Transmit level as an audio scale, for a family that sets power by audio
    /// (the G7250 is not one — it has a CI-V power command — but the field
    /// costs nothing and keeps the write path the backend's own).
    tx_audio_gain: f32,
    tx_gain_scratch: Vec<f32>,
    /// Latest SWR/power readings, latched from the CI-V poll so the meter tick
    /// always has a value.
    last_telem: Option<TxTelemetry>,
    last_signal: Option<(std::time::Instant, f32)>,
    signal_max_age: Duration,
    /// A problem opening the transmit device, folded into `open_status`.
    out_status: Option<String>,
}

impl G7250HybridSource {
    pub fn open(
        hdsdr_cfg: &HdsdrConfig,
        cat_cfg: &CatConfig,
        audio_out: Option<&str>,
        center_hz: f64,
    ) -> anyhow::Result<Self> {
        let hdsdr = HdsdrSource::connect(hdsdr_cfg, center_hz)
            .map_err(|e| anyhow::anyhow!("opening HDSDR receiver: {e}"))?;
        // The family is forced rather than read: this interface is a G7250, and
        // a config carried over from another radio could still say Kenwood.
        let mut cat_cfg = cat_cfg.clone();
        cat_cfg.family = CatFamily::G7250;
        let cat = sdroxide_cat::spawn(cat_cfg);

        // TX playback is best-effort, the same as the CAT/Audio backend: a
        // missing device just means no TX audio.
        let (out, out_status) = match sdroxide_audio::start_output(
            audio_out,
            48_000,
            sdroxide_types::AudioRouting::Both,
        ) {
            Ok((o, p)) => {
                let status = o.swap.as_ref().map(|sw| {
                    let msg = format!("Radio transmit device: {}", sw.sentence());
                    tracing::warn!("{msg}");
                    msg
                });
                (Some((o, p)), status)
            }
            Err(e) => {
                tracing::warn!("radio TX audio device unavailable ({e}); RX only");
                (
                    None,
                    Some(format!(
                        "Radio transmit device unavailable ({e}) \u{2014} no over will go out."
                    )),
                )
            }
        };
        // `MonoResampler::new` returns None when the rates match.
        let tx_resampler =
            out.as_ref().and_then(|(o, _)| MonoResampler::new(48_000.0, o.sample_rate));

        Ok(G7250HybridSource {
            hdsdr,
            cat,
            dial: Dial::at(center_hz),
            dial_reachable: false,
            label: "Xiegu G7250 (HDSDR + CAT)".to_string(),
            out,
            tx_resampler,
            tx_scratch: Vec::new(),
            tx_audio_gain: 1.0,
            tx_gain_scratch: Vec::new(),
            last_telem: None,
            last_signal: None,
            signal_max_age: Duration::from_secs(2),
            out_status,
        })
    }

    fn write_tx_audio_scaled(&mut self, audio: &[f32]) -> Result<()> {
        let Some((_, producer)) = self.out.as_mut() else {
            return Ok(()); // no TX audio device — PTT still keyed the rig
        };
        write_tx_audio(producer, self.tx_resampler.as_mut(), &mut self.tx_scratch, audio);
        Ok(())
    }
}

impl IqSource for G7250HybridSource {
    fn sample_rate(&self) -> f64 {
        self.hdsdr.sample_rate()
    }

    fn center_hz(&self) -> f64 {
        self.dial.rx_hz()
    }

    /// One tune, two links: the HDSDR stream centre and the radio's own dial
    /// both move to the same frequency. The CI-V side is what the transmitter
    /// and the front panel follow; the SET_LO side is what the panadapter is
    /// actually showing. They are the same oscillator on the air, so keeping
    /// them together is what makes the spectrum and the dial agree.
    fn set_center_hz(&mut self, hz: f64) -> Result<()> {
        if let Some(f) = self.dial.set_vfo(hz) {
            self.cat.set_freq(f);
        }
        self.hdsdr.set_center_hz(hz)?;
        Ok(())
    }

    fn set_rit_hz(&mut self, hz: f64) {
        if let Some(f) = self.dial.set_rit(hz) {
            self.cat.set_freq(f);
        }
    }

    /// The HDSDR SET_LO is the radio's tuning control and always answers, so
    /// the stream centre is the dial whether or not CI-V is up — same reasoning
    /// as the plain HDSDR backend.
    fn center_is_dial(&self) -> bool {
        true
    }

    fn read(&mut self, buf: &mut [Complex32]) -> Result<usize> {
        self.hdsdr.read(buf)
    }

    fn read_available(&mut self, buf: &mut [Complex32]) -> Result<usize> {
        self.hdsdr.read_available(buf)
    }

    fn recentre_on_dwell(&self) -> bool {
        true
    }

    fn describe(&self) -> String {
        self.label.clone()
    }

    fn open_status(&self) -> Option<String> {
        let base = format!(
            "{}: wideband I/Q over UDP with CI-V control; transmit audio on the \
             radio's USB sound card. Set the radio's NETWORK mode to HDSDR.",
            self.label
        );
        Some(match &self.out_status {
            Some(b) => format!("{base}\n{b}"),
            None => base,
        })
    }

    fn needs_reopen(&self) -> bool {
        self.hdsdr.needs_reopen()
    }

    fn release(&mut self) {
        self.hdsdr.release();
        self.cat.release();
    }

    fn poll_control(&mut self) -> Vec<ControlUpdate> {
        let mut out = Vec::new();
        if let Some(f) = self.dial.retry() {
            self.cat.set_freq(f);
        }
        let updates = self.cat.poll();
        self.dial_reachable |= !updates.is_empty();
        for u in updates {
            match u {
                sdroxide_cat::CatUpdate::Freq(hz) => {
                    if let Some(vfo) = self.dial.report(hz) {
                        // A genuine knob turn on the radio: follow it in the
                        // HDSDR centre too, or the panadapter keeps showing the
                        // old window while the dial reads the new one.
                        let _ = self.hdsdr.set_center_hz(vfo);
                        out.push(ControlUpdate::Freq(vfo));
                    }
                }
                sdroxide_cat::CatUpdate::Mode(m) => out.push(ControlUpdate::Mode(m)),
                sdroxide_cat::CatUpdate::Antenna(name) => out.push(ControlUpdate::Antenna(name)),
                sdroxide_cat::CatUpdate::RxAntenna(on) => out.push(ControlUpdate::RxAntenna(on)),
                sdroxide_cat::CatUpdate::Power(frac) => out.push(ControlUpdate::TxDrive(frac)),
                sdroxide_cat::CatUpdate::Squelch(frac) => out.push(ControlUpdate::Squelch(frac)),
                sdroxide_cat::CatUpdate::Ptt(on) => {
                    // The SWR latched during an over belongs to that over; a
                    // rig-keyed unkey clears it here just as `tx_end` does for
                    // one we keyed.
                    if !on {
                        self.last_telem = None;
                    }
                    out.push(ControlUpdate::RigTx(on));
                }
                sdroxide_cat::CatUpdate::Swr(_)
                | sdroxide_cat::CatUpdate::Alc(_)
                | sdroxide_cat::CatUpdate::Po(_)
                | sdroxide_cat::CatUpdate::FwdW(_)
                | sdroxide_cat::CatUpdate::RflW(_)
                | sdroxide_cat::CatUpdate::Signal(_) => {}
            }
        }
        out
    }

    fn select_vfo(&mut self, _vfo: Vfo, _hz: f64) {}

    fn set_control_mode(&mut self, mode: Mode) -> Result<()> {
        self.cat.set_mode(mode);
        Ok(())
    }

    /// The transceiver owns its mode; sdroxide demodulates the I/Q itself but
    /// the radio's mode still decides its filter and, for a digital mode, which
    /// audio path TX uses — so the mode control commands the rig, exactly as it
    /// does on the CAT/Audio interface.
    fn commands_rx_mode(&self) -> bool {
        true
    }

    fn resolves_band_sideband(&self) -> bool {
        true
    }

    fn set_control_filter(&mut self, mode: Mode, lo_hz: f64, hi_hz: f64) {
        self.cat.set_filter(mode, lo_hz as f32, hi_hz as f32);
    }

    fn set_control_agc(&mut self, agc: AgcMode) {
        self.cat.set_agc(agc);
    }

    fn commands_agc(&self) -> bool {
        self.cat.commands_agc()
    }

    fn set_squelch(&mut self, frac: f32) {
        self.cat.set_squelch(frac);
    }

    fn commands_squelch(&self) -> bool {
        self.cat.commands_squelch()
    }

    fn learned_antennas(&self) -> Option<&'static [&'static str]> {
        Some(self.cat.antennas())
    }

    fn set_antenna(&mut self, name: &str) -> Result<()> {
        if !self.cat.antennas().contains(&name) {
            return Ok(());
        }
        self.cat.set_antenna(name);
        Ok(())
    }

    fn set_rig_power(&mut self, on: bool) -> Result<()> {
        self.cat.set_rig_power(on);
        Ok(())
    }

    fn commands_rig_power(&self) -> bool {
        self.cat.commands_rig_power()
    }

    // ── Transmit ────────────────────────────────────────────────────────────
    // The CAT/Audio backend's own shape, minus everything that belonged to its
    // receive card: the dial is borrowed for the length of an over, CI-V keys
    // the transmitter, and the modems' audio goes to the radio's USB sound
    // card through the same helpers — so the stalled-output protection written
    // for this radio's freeze-on-TX (issue: the loop that used to retry a dead
    // playback ring forever, mid-over, with the radio keyed) applies unchanged.

    fn tx_begin(&mut self, center_hz: f64, _rate: f64) -> Result<f64> {
        if let Some(f) = self.dial.begin_tx(center_hz) {
            self.cat.set_freq(f);
        }
        tracing::info!(center_hz, has_audio = self.out.is_some(), "g7250 hybrid keying PTT");
        self.cat.set_ptt(true);
        Ok(self.out.as_ref().map(|(o, _)| o.sample_rate).unwrap_or(48_000.0))
    }

    fn tx_end(&mut self) -> Result<()> {
        tracing::info!("g7250 hybrid releasing PTT");
        self.cat.set_ptt(false);
        if let Some(f) = self.dial.end_tx() {
            self.cat.set_freq(f);
        }
        self.last_telem = None; // drop the stale SWR reading on unkey
        Ok(())
    }

    fn tx_write_audio(&mut self, audio: &[f32]) -> Result<()> {
        let gain = self.tx_audio_gain;
        if gain == 1.0 {
            return self.write_tx_audio_scaled(audio);
        }
        let mut scaled = std::mem::take(&mut self.tx_gain_scratch);
        scaled.clear();
        scaled.extend(audio.iter().map(|s| s * gain));
        let r = self.write_tx_audio_scaled(&scaled);
        self.tx_gain_scratch = scaled;
        r
    }

    fn tx_drain(&mut self) {
        // The output ring holds ~1 s; wait for it to play out before PTT is
        // released so the tail of a burst (critical for FT8 decode) isn't cut.
        if let Some((_, producer)) = self.out.as_ref() {
            drain_tx_audio(producer);
        }
    }

    fn set_power_step(&mut self, code: u8) {
        self.cat.set_power_step(code);
    }

    fn set_tx_drive(&mut self, frac: f64) {
        if self.cat.power_by_audio() {
            self.tx_audio_gain = self.cat.audio_gain_for(frac as f32);
        }
        self.cat.set_power(frac as f32);
    }

    /// Nothing to set: a rig has one power register, and the engine commands
    /// the tune level through `set_tx_drive` for as long as TUNE holds the
    /// transmitter.
    fn set_tune_drive(&mut self, _frac: f64) {}

    fn commands_tx_power(&self) -> bool {
        self.cat.commands_power()
    }

    fn tx_telemetry(&mut self) -> Option<TxTelemetry> {
        // The CI-V thread polls the meters at ~5 Hz; latch the latest so the
        // engine's faster meter tick always has a value to show.
        if let Some(t) = self.cat.poll_telemetry() {
            self.last_telem = Some(t);
        }
        self.last_telem
    }

    fn rx_signal_dbm(&mut self) -> Option<f32> {
        // Latched for the same reason as the telemetry. The HDSDR stream is
        // raw I/Q — sdroxide measures the spectrum level itself — but the
        // radio's own S-meter is the reading calibrated at its antenna, so it
        // is what the meter shows when the control link is up.
        if let Some(dbm) = self.cat.poll_signal() {
            self.last_signal = Some((std::time::Instant::now(), dbm));
        }
        self.last_signal
            .filter(|(at, _)| at.elapsed() < self.signal_max_age)
            .map(|(_, dbm)| dbm)
    }

    fn cw_text_keying(&self) -> Option<usize> {
        self.cat.cw_chunk_len()
    }

    fn send_cw(&mut self, text: &str) {
        self.cat.send_cw(text.to_string());
    }

    fn abort_cw(&mut self) {
        self.cat.abort_cw();
    }

    fn set_cw_wpm(&mut self, wpm: f32) {
        self.cat.set_cw_wpm(wpm);
    }
}
