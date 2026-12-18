//! The FreeDV / RADE digital-voice panel.
//!
//! There is no text to show and no decode list to draw, so the panel is a
//! status view: sync state, SNR, and the reporting the mode does to FreeDV
//! Reporter on the operator's behalf.

use crate::i18n::tr;
use eframe::egui::{self, RichText};
use sdroxide_types::Command;

use crate::app::{SdroxideApp, tx_gated};

impl SdroxideApp {
    pub(in crate::app) fn rade_panel(
        &mut self,
        ui: &mut egui::Ui,
        cmds: &mut Vec<Command>,
        _panel_h: f32,
    ) {
        let status = self.digi_status.clone();
        let rade = status.as_ref().and_then(|s| s.rade).unwrap_or_default();
        let transmitting = status.as_ref().map(|s| s.transmitting).unwrap_or(false);
        // The last callsign decoded from a remote End-of-Over frame. The
        // controller has always carried it in `dx_call` (and reported it to
        // FreeDV Reporter from the same place) — this is where it reaches the
        // operator. It is `None` while transmitting: our own over is not a
        // station being heard.
        let dx_call = status.as_ref().and_then(|s| s.dx_call.clone());

        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(tr!("rade-rade")).size(11.0).strong().color(crate::theme::CYAN()),
            );
            for m in sdroxide_types::FreeDvMode::ALL {
                let on = self.digi_cfg_edit.freedv_mode == m;
                let resp = crate::chrome::chip(ui, on, RichText::new(m.label()).size(10.5));
                if resp.clicked() && self.digi_cfg_seeded && !on {
                    self.digi_cfg_edit.freedv_mode = m;
                    cmds.push(Command::SetDigiConfig(self.digi_cfg_edit.clone()));
                }
                resp.on_hover_text(match m {
                    sdroxide_types::FreeDvMode::Rade => "RADE: FreeDV's neural-codec digital voice",
                    sdroxide_types::FreeDvMode::RadeV2 => "RADE V2: the redesigned neural-codec modem",
                    sdroxide_types::FreeDvMode::M700D => {
                        "Classic FreeDV 700D: OFDM with LDPC, the HF workhorse"
                    }
                    sdroxide_types::FreeDvMode::M700E => {
                        "Classic FreeDV 700E: shorter frames, better on fast-fading paths"
                    }
                    sdroxide_types::FreeDvMode::M1600 => {
                        "Classic FreeDV 1600: the original FDMDV mode"
                    }
                    _ => "",
                });
            }
            crate::chrome::row_tail(ui, |ui| {
                if transmitting {
                    ui.label(
                        RichText::new(tr!("rade-tx"))
                            .size(11.0)
                            .strong()
                            .color(crate::theme::ALERT()),
                    );
                    ui.add_space(8.0);
                }
                // Silence the raw signal, leaving only decoded speech audible.
                let muted = self.digi_cfg_edit.rade_mute_analog;
                let resp = crate::chrome::chip(
                    ui,
                    muted,
                    RichText::new(tr!("rade-mute-analog")).size(10.5),
                );
                if resp.clicked() && self.digi_cfg_seeded {
                    self.digi_cfg_edit.rade_mute_analog = !muted;
                    cmds.push(Command::SetDigiConfig(self.digi_cfg_edit.clone()));
                }
                resp.on_hover_text(tr!("rade-mute-demodulated-audio-so-only"));
            });
        });
        let data_mode = self.digi_cfg_edit.freedv_mode.is_data();
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("DATA").size(11.0).strong().color(crate::theme::CYAN()));
            ui.label(RichText::new("receive only").size(10.0).weak());
            for m in sdroxide_types::FreeDvMode::ALL_DATA {
                let on = self.digi_cfg_edit.freedv_mode == m;
                let resp = crate::chrome::chip(ui, on, RichText::new(m.label()).size(10.5));
                if resp.clicked() && self.digi_cfg_seeded && !on {
                    self.digi_cfg_edit.freedv_mode = m;
                    cmds.push(Command::SetDigiConfig(self.digi_cfg_edit.clone()));
                }
                resp.on_hover_text(match m {
                    sdroxide_types::FreeDvMode::DataC0 => {
                        "DATAC0: 500 Hz, short frames; FreeDATA's signalling and ACK mode"
                    }
                    sdroxide_types::FreeDvMode::DataC1 => {
                        "DATAC1: 1.7 kHz, fastest; for good paths"
                    }
                    sdroxide_types::FreeDvMode::DataC3 => {
                        "DATAC3: 500 Hz, robust; FreeDATA's main narrow mode"
                    }
                    sdroxide_types::FreeDvMode::DataC4 => "DATAC4: 250 Hz, very robust, slow",
                    _ => "DATAC13: 200 Hz, the most robust; FreeDATA signalling",
                });
            }
        });
        ui.add_space(8.0);

        // Sync lamp + link readouts.
        ui.horizontal(|ui| {
            let (lamp, _) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
            let lit = rade.sync && !transmitting;
            ui.painter_at(lamp).circle_filled(
                lamp.center(),
                5.5,
                if lit { crate::theme::GREEN() } else { crate::theme::gray(48) },
            );
            ui.label(
                RichText::new(if transmitting {
                    tr!("rade-transmitting")
                } else if rade.sync {
                    tr!("rade-sync")
                } else {
                    String::from("searching")
                })
                .size(12.0)
                .strong()
                .color(if lit {
                    crate::theme::GREEN()
                } else {
                    crate::theme::gray(130)
                }),
            );
            ui.add_space(16.0);
            let dim = crate::theme::gray(150);
            if rade.sync && !transmitting {
                ui.label(
                    RichText::new(tr!("rade-snr-db", snr_db = format!("{:.0}", rade.snr_db)))
                        .size(12.0)
                        .color(crate::theme::TEXT_STRONG()),
                );
                ui.add_space(12.0);
                ui.label(
                    RichText::new(tr!(
                        "rade-offset-hz",
                        freq_offset_hz = format!("{:+.0}", rade.freq_offset_hz)
                    ))
                    .size(11.0)
                    .color(dim),
                )
                .on_hover_text(tr!("rade-how-far-received-signal-sits"));
            } else {
                ui.label(RichText::new(tr!("rade-snr")).size(12.0).color(dim));
            }
            // Who we last heard, from the End-of-Over frame that closed their
            // over — the only time a RADE station names itself. Held for a
            // minute past the signal, then dropped by the controller.
            if let Some(call) = &dx_call {
                ui.add_space(12.0);
                ui.label(
                    RichText::new(tr!("rade-heard", call = call))
                        .size(12.0)
                        .strong()
                        .color(crate::theme::GREEN()),
                )
                .on_hover_text(tr!("rade-callsign-station-put-end-over"));
            }
        });
        ui.add_space(8.0);

        // Decoded-speech level.
        {
            let (bar, _) =
                ui.allocate_exact_size(egui::vec2(ui.available_width(), 6.0), egui::Sense::hover());
            let p = ui.painter_at(bar);
            p.rect_filled(bar, 0.0, crate::theme::gray(22));
            let level = rade.rx_level.clamp(0.0, 1.0);
            if level > 0.0 && !transmitting {
                let mut fill = bar;
                fill.set_width(bar.width() * level);
                p.rect_filled(fill, 0.0, crate::theme::CYAN());
            }
        }
        ui.add_space(12.0);

        if data_mode {
            ui.label(
                RichText::new(format!("frames {} good · {} bad CRC", rade.data_ok, rade.data_bad))
                    .size(12.0)
                    .color(crate::theme::TEXT_STRONG()),
            );
            ui.add_space(4.0);
            let log = status.as_ref().map(|s| s.text_rx.clone()).unwrap_or_default();
            egui::ScrollArea::vertical().max_height(220.0).stick_to_bottom(true).show(ui, |ui| {
                ui.label(
                    RichText::new(if log.is_empty() { "no frames yet" } else { log.as_str() })
                        .monospace()
                        .size(10.5),
                );
            });
            ui.add_space(6.0);
            ui.label(
                RichText::new(
                    "FreeDV data modems (codec2 DATAC, as used by FreeDATA). Tune USB so the \
                     signal sits around 1500 Hz. Each line is one frame that passed its CRC: \
                     time, size, first bytes in hex, then any readable text. FreeDATA's own \
                     messages are compressed, so most frames will not read as plain text.",
                )
                .size(10.5)
                .color(crate::theme::gray(125)),
            );
            return;
        }

        // Transmit. `DigiTxActive` is the same command the main PTT button ends
        // up sending in this mode, so the two stay in step.
        let tx_ok = self.tx_capable();
        ui.horizontal(|ui| {
            let label = if transmitting { tr!("rade-stop-talking") } else { tr!("rade-talk-ptt") };
            let resp = tx_gated(ui, tx_ok, |ui| {
                crate::chrome::chip_accent(
                    ui,
                    transmitting,
                    RichText::new(label).size(13.0).strong(),
                    crate::theme::ALERT(),
                    crate::theme::TEXT_STRONG(),
                )
            });
            if resp.clicked() {
                cmds.push(Command::DigiTxActive(!transmitting));
            }
            resp.on_hover_text(tr!("rade-open-close-rade-over-modem"));
            ui.add_space(10.0);
        });
        ui.add_space(12.0);

        ui.label(
            RichText::new(tr!("rade-rade-v1-occupies-roughly-1060"))
                .size(10.5)
                .color(crate::theme::gray(125)),
        );
        if rade.dropped > 0 {
            ui.add_space(6.0);
            ui.label(
                RichText::new(tr!(
                    "rade-samples-dropped-between-receiver-decoder",
                    dropped = rade.dropped
                ))
                .size(10.5)
                .color(crate::theme::YELLOW()),
            );
        }
    }
}
