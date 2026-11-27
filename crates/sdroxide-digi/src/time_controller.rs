//! `TimeController` — the time-signal stations, receive only.
//!
//! The decoder is [`sdroxide_dsp::timecode::TimeRx`]; what lives here is the
//! link between the audio it counts in samples and the computer's clock, so a
//! decode can say how far that clock is off. Which code to read follows the
//! dial: WWVB below 300 kHz, CHU on its three channels, WWV/WWVH elsewhere.

use std::time::SystemTime;

use sdroxide_dsp::timecode::{TimeEvent, TimeFix, TimeRx, TimeSource};
use sdroxide_types::{
    DigiConfig, DigiStatus, Mode, QsoStep, TIME_LOG_MAX, TimeDecode, TimeStatus, TranscriptLine,
};

use crate::DigiEngine;
use crate::controller::DigiAction;

/// How long a decode keeps the clock display running without another.
const LOCK_HOLD_S: f64 = 180.0;

struct Lock {
    unix: i64,
    at_sample: u64,
}

pub struct TimeController {
    cfg: DigiConfig,
    rx: TimeRx,
    log: Vec<TimeDecode>,
    lock: Option<Lock>,
    offset_s: Option<f32>,
    /// The computer's clock (Unix seconds) when the last audio block ended,
    /// and how many samples the decoder had counted by then.
    wall_at: Option<(f64, u64)>,
    status_dirty: bool,
    last_status: Option<SystemTime>,
}

fn unix_f(t: SystemTime) -> f64 {
    t.duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

impl TimeController {
    pub fn new(cfg: DigiConfig, tap_rate: f64) -> Self {
        TimeController {
            cfg,
            rx: TimeRx::new(tap_rate),
            log: Vec::new(),
            lock: None,
            offset_s: None,
            wall_at: None,
            status_dirty: true,
            last_status: None,
        }
    }

    /// The station's UTC at the newest sample, while a decode is recent.
    fn utc_now(&self) -> Option<f64> {
        let lock = self.lock.as_ref()?;
        let (wall, n) = self.wall_at?;
        let since = (n as f64 - lock.at_sample as f64) / self.rx.rate();
        (since < LOCK_HOLD_S).then(|| lock.unix as f64 + since + (unix_f(SystemTime::now()) - wall))
    }

    fn on_fix(&mut self, fix: TimeFix, wall: f64, n_end: u64) {
        let rate = self.rx.rate();
        let pc_at_fix = wall - (n_end as f64 - fix.at_sample as f64) / rate;
        let offset = (pc_at_fix - fix.unix as f64) as f32;
        let verified = self.lock.as_ref().is_some_and(|l| {
            let predicted = l.unix as f64 + (fix.at_sample as f64 - l.at_sample as f64) / rate;
            (predicted - fix.unix as f64).abs() < 0.5
        });
        self.lock = Some(Lock { unix: fix.unix, at_sample: fix.at_sample });
        self.offset_s = Some(offset);
        // CHU decodes eight times a minute; the log keeps one a minute.
        let minute = fix.unix.div_euclid(60);
        if self.log.last().is_some_and(|d| d.utc.div_euclid(60) == minute) {
            if let Some(d) = self.log.last_mut() {
                d.offset_s = offset;
                d.verified |= verified;
            }
        } else {
            self.log.push(TimeDecode {
                at: wall as i64,
                station: fix.station,
                utc: fix.unix,
                dst: fix.dst.unwrap_or_default().to_string(),
                leap_warning: fix.leap_warning,
                dut1: fix.dut1,
                offset_s: offset,
                verified,
                year_from_signal: fix.year_from_signal,
            });
            if self.log.len() > TIME_LOG_MAX {
                let cut = self.log.len() - TIME_LOG_MAX;
                self.log.drain(..cut);
            }
        }
        self.status_dirty = true;
    }

    fn time_status(&self) -> TimeStatus {
        let utc_now = self.utc_now();
        TimeStatus {
            level: (self.rx.level() * 4.0).min(1.0),
            source: self.rx.source().label().to_string(),
            heard: self.rx.heard().to_string(),
            symbols: self.rx.symbols(),
            utc_now,
            offset_s: utc_now.and(self.offset_s),
            frames: self.rx.frames(),
            bad: self.rx.bad(),
            log: self.log.clone(),
        }
    }

    fn digi_status(&self) -> DigiStatus {
        DigiStatus {
            mode: Mode::Time,
            step: QsoStep::Idle,
            dx_call: None,
            dx_grid: None,
            tx_next: false,
            tx_pending_msg: None,
            audio_hz: 1000.0,
            tx_even: false,
            transmitting: false,
            tx_watchdog: false,
            tx_refused: None,
            jtty: None,
            tnc: None,
            transcript: Vec::<TranscriptLine>::new(),
            config: self.cfg.clone(),
            text_rx: String::new(),
            tx_sent: 0,
            fsq_heard: Vec::new(),
            fsq_messages: Vec::new(),
            rade: None,
            packet: None,
            navtex: None,
            acars: None,
            time: Some(self.time_status()),
            aprs: None,
            js8: None,
            atchat: None,
            fox_queue: Vec::new(),
            call_queue: Vec::new(),
            clock_offset_s: None,
            cw: None,
            wspr: None,
            pi4: None,
            qso: None,
        }
    }
}

impl DigiEngine for TimeController {
    fn mode(&self) -> Mode {
        Mode::Time
    }

    fn on_rx_audio(&mut self, tap: &[f32]) {
        let mut events = Vec::new();
        self.rx.process(tap, &mut events);
        let wall = unix_f(SystemTime::now());
        let n = self.rx.samples();
        self.wall_at = Some((wall, n));
        for e in events {
            match e {
                TimeEvent::Fix(f) => self.on_fix(f, wall, n),
                TimeEvent::Bad => self.status_dirty = true,
            }
        }
    }

    fn poll(&mut self, now: SystemTime, dial_hz: f64) -> Vec<DigiAction> {
        let source = TimeSource::for_dial(dial_hz);
        if source != self.rx.source() {
            self.rx.set_source(source);
            self.lock = None;
            self.offset_s = None;
            self.status_dirty = true;
        }
        let year = sdroxide_types::utc_ymd_hms(unix_f(now) as i64).0;
        self.rx.set_year_hint(year as i32);
        let now = SystemTime::now();
        let due = self
            .last_status
            .map(|t| now.duration_since(t).map(|d| d.as_secs_f32() > 0.25).unwrap_or(true))
            .unwrap_or(true);
        if !self.status_dirty && !due {
            return Vec::new();
        }
        self.status_dirty = false;
        self.last_status = Some(now);
        vec![DigiAction::Status(self.digi_status())]
    }

    fn tx_burst_active(&self) -> bool {
        false
    }

    fn fill_tx_block(&mut self, _out: &mut [f32]) -> bool {
        false
    }

    fn on_burst_done(&mut self) {}

    fn abort(&mut self) {
        self.status_dirty = true;
    }

    fn abort_tx(&mut self) {}

    fn set_config(&mut self, cfg: DigiConfig) {
        self.cfg = cfg;
    }

    fn clear_rx(&mut self) {
        self.log.clear();
        self.status_dirty = true;
    }

    fn set_audio_hz(&mut self, _hz: f32) {}

    fn audio_hz(&self) -> f32 {
        1000.0
    }

    fn status(&self) -> DigiStatus {
        self.digi_status()
    }
}
