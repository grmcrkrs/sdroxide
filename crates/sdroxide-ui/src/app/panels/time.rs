//! The time-signal panel: the station's UTC, how far the computer's clock is
//! from it, the pulses as they are read, and a log of decodes.

use eframe::egui::{self, RichText};
use sdroxide_types::{Command, TimeStatus, Vfo};

use crate::app::SdroxideApp;
use crate::theme;

/// The stations' published channels. WWVH shares WWV's 2.5–15 MHz.
const CHANNELS: &[(u32, &str, &str)] = &[
    (2_500_000, "2.5", "WWV / WWVH"),
    (5_000_000, "5", "WWV / WWVH"),
    (10_000_000, "10", "WWV / WWVH"),
    (15_000_000, "15", "WWV / WWVH"),
    (20_000_000, "20", "WWV"),
    (25_000_000, "25", "WWV"),
    (60_000, "60 kHz", "WWVB — the code is the carrier's level, no audio to hear"),
    (3_330_000, "3.330", "CHU (closed June 2026)"),
    (7_850_000, "7.850", "CHU (closed June 2026)"),
    (14_670_000, "14.670", "CHU (closed June 2026)"),
];

fn ymdhms(unix: i64) -> String {
    let (y, mo, d, h, mi, s) = sdroxide_types::utc_ymd_hms(unix);
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}")
}

impl SdroxideApp {
    pub(in crate::app) fn time_panel(
        &mut self,
        ui: &mut egui::Ui,
        cmds: &mut Vec<Command>,
        panel_h: f32,
    ) {
        let st: Option<TimeStatus> = self.digi_status.as_ref().and_then(|s| s.time.clone());
        let Some(st) = st else {
            ui.label(RichText::new("starting the time-signal decoder…").weak());
            return;
        };

        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("TIME").strong().color(theme::CYAN()));
            ui.add(
                egui::ProgressBar::new(st.level.clamp(0.0, 1.0))
                    .desired_width(70.0)
                    .fill(theme::CYAN_DIM()),
            )
            .on_hover_text("Audio level.");
            ui.label(RichText::new(&st.heard).strong()).on_hover_text(format!(
                "Reading the {} code — chosen from the dial frequency.",
                st.source
            ));
            ui.label(
                RichText::new(format!("{} decoded · {} bad", st.frames, st.bad))
                    .size(10.0)
                    .color(theme::CYAN_DIM()),
            );
            super::clear_rx_chip_at(ui, cmds, true);
        });

        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("CHANNEL").size(10.0).weak());
            for (hz, label, who) in CHANNELS {
                if crate::chrome::chip(ui, false, RichText::new(*label).size(10.0))
                    .on_hover_text(*who)
                    .clicked()
                {
                    cmds.push(Command::SetVfo { vfo: Vfo::A, hz: *hz as f64 });
                }
            }
        });

        ui.separator();
        match st.utc_now {
            Some(t) => {
                ui.label(
                    RichText::new(format!("{} UTC", ymdhms(t.floor() as i64)))
                        .monospace()
                        .size(22.0)
                        .color(theme::CYAN()),
                );
                if let Some(off) = st.offset_s {
                    let good = off.abs() < 0.5;
                    ui.label(
                        RichText::new(format!("Computer clock {:+.2} s from the station", off))
                            .color(if good { theme::CYAN_DIM() } else { theme::YELLOW() }),
                    )
                    .on_hover_text(
                        "Positive: the computer is ahead. Includes the receiver's own audio \
                         delay and the signal's travel time, usually a few tens of milliseconds.",
                    );
                }
            }
            None => {
                ui.label(
                    RichText::new(
                        "Searching — a full minute of code is needed before the first decode.",
                    )
                    .weak(),
                );
            }
        }
        if let Some(d) = st.log.last() {
            let mut flags = Vec::new();
            if !d.dst.is_empty() {
                flags.push(d.dst.clone());
            }
            if let Some(dut) = d.dut1 {
                flags.push(format!("DUT1 {dut:+.1} s"));
            }
            if d.leap_warning {
                flags.push("leap second announced".into());
            }
            if !d.year_from_signal {
                flags.push("year from this computer".into());
            }
            if !flags.is_empty() {
                ui.label(RichText::new(flags.join(" · ")).size(10.0).weak());
            }
        }
        if !st.symbols.is_empty() {
            ui.label(RichText::new(&st.symbols).monospace().size(10.0).color(theme::CYAN_DIM()))
                .on_hover_text(
                    "The last minute of pulses: 0 and 1 are bits, M a marker, - WWV's empty \
                     first second, ? unreadable.",
                );
        }

        ui.separator();
        egui::ScrollArea::vertical()
            .id_salt("time-log")
            .max_height((panel_h - 140.0).max(60.0))
            .show(ui, |ui| {
                for d in st.log.iter().rev() {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(ymdhms(d.utc)).monospace().size(10.5));
                        ui.label(RichText::new(&d.station).strong().color(theme::CYAN()));
                        ui.label(
                            RichText::new(format!("{:+.2} s", d.offset_s)).monospace().size(10.0),
                        );
                        if d.verified {
                            ui.label(RichText::new("verified").size(9.5).weak())
                                .on_hover_text("Agrees with the decode before it.");
                        }
                    });
                }
            });
    }
}
