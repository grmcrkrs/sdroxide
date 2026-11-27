//! An [`IqSource`] for a Xiegu G7250 in network HDSDR mode.
//!
//! Receive only: the vendor ExtIO driver this protocol was recovered from has
//! no transmit path in sdroxide, and the radio's HDSDR TX is not part of this
//! backend. The stream is 192 int16 I/Q pairs per UDP frame at 48 kSps.

use std::time::Duration;

use sdroxide_hdsdr::{HdsdrHandle, SAMPLE_RATE_HZ};
use sdroxide_radio::{Complex32, IqSource, Result};
use sdroxide_types::HdsdrConfig;

const SILENCE_BEFORE_RECONNECT: Duration = Duration::from_secs(5);

pub struct HdsdrSource {
    handle: Option<HdsdrHandle>,
    center: f64,
    label: String,
    rx_scratch: Vec<f32>,
}

impl HdsdrSource {
    pub fn connect(cfg: &HdsdrConfig, center_hz: f64) -> anyhow::Result<Self> {
        let handle = HdsdrHandle::connect(cfg, center_hz, Duration::from_secs(8))?;
        tracing::info!("HDSDR source ready: {} at {:.3} kHz", handle.device_id(), center_hz / 1e3);
        Ok(HdsdrSource {
            handle: Some(handle),
            center: center_hz,
            label: "Xiegu G7250 (HDSDR)".to_string(),
            rx_scratch: Vec::new(),
        })
    }
}

impl IqSource for HdsdrSource {
    fn set_rx_paused(&mut self, paused: bool) {
        if let Some(h) = &self.handle {
            h.set_rx_paused(paused);
        }
    }

    fn sample_rate(&self) -> f64 {
        SAMPLE_RATE_HZ
    }

    fn center_hz(&self) -> f64 {
        self.center
    }

    /// HDSDR's SET_LO is the radio's only tuning control, so the stream centre
    /// is the dial and every dial change must reach it.
    fn center_is_dial(&self) -> bool {
        true
    }

    fn set_center_hz(&mut self, hz: f64) -> Result<()> {
        self.center = hz;
        if let Some(h) = &self.handle {
            h.set_center_hz(hz);
        }
        Ok(())
    }

    fn read(&mut self, buf: &mut [Complex32]) -> Result<usize> {
        let need = buf.len() * 2;
        if self.rx_scratch.len() < need {
            self.rx_scratch.resize(need, 0.0);
        }
        let n = match self.handle.as_mut().map(|h| h.rx_read(&mut self.rx_scratch[..need])) {
            Some(n) => n,
            None => return Ok(0),
        };
        let pairs = n / 2;
        for p in 0..pairs {
            buf[p] = Complex32::new(self.rx_scratch[2 * p], self.rx_scratch[2 * p + 1]);
        }
        if pairs == 0 {
            std::thread::sleep(Duration::from_millis(2));
        }
        Ok(pairs)
    }

    fn recentre_on_dwell(&self) -> bool {
        true
    }

    fn describe(&self) -> String {
        self.label.clone()
    }

    fn needs_reopen(&self) -> bool {
        match &self.handle {
            Some(h) => !h.is_alive() || h.silent_for() >= SILENCE_BEFORE_RECONNECT,
            None => true,
        }
    }

    fn release(&mut self) {
        if let Some(h) = self.handle.take() {
            h.release();
        }
    }

    fn open_status(&self) -> Option<String> {
        Some(format!(
            "{}: 48 kSps wideband I/Q over UDP, receive only. Set the radio's NETWORK mode to HDSDR.",
            self.label
        ))
    }
}
