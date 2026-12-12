//! The NAVTEX panel: the messages received, and the one arriving.
//!
//! Two panes, because they move at different rates and are read differently.
//! The list on the left is a file â€” a station's four-hourly cycle collapsed to
//! one entry per message, newest first, marked by what kind of warning it is.
//! The pane on the right is whatever is being copied *now*, which on a mode
//! with a ten-minute slot is the thing an operator is actually watching.
//!
//! There is nothing to transmit and no callsign to set, so there is no setup
//! window and no transmit half â€” the two controls are which tone sense the
//! receiver reads and whether to show the loose text below the message list.

use crate::i18n::tr;
use eframe::egui::{self, RichText};
use sdroxide_types::{Command, NavtexMessage, NavtexStatus};

use crate::app::SdroxideApp;
use crate::theme;

/// The message list's header row: the count, the sync state, what the time
/// diversity repaired, SAVE and REV. Returns whether REV was pressed; `rev` is
/// its state and `status` the app's `digi_status`, which SAVE writes from.
///
/// Wrapped: on a phone the row is wider than the screen, and a plain one ran
/// REV off its edge.
pub(super) fn navtex_list_header(
    ui: &mut egui::Ui,
    st: &NavtexStatus,
    status: Option<&sdroxide_types::DigiStatus>,
    rev: bool,
) -> bool {
    let mut flip = false;
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(tr!("navtex-messages")).strong().color(theme::CYAN()));
        ui.label(RichText::new(format!("{}", st.messages.len())).weak());
        // The mode's own carrier detect: a constant-ratio code either
        // frames or it does not, and there is no in-between to show.
        if st.in_sync {
            ui.label(RichText::new(tr!("navtex-sync")).strong().color(theme::GREEN()))
                .on_hover_text(tr!("navtex-character-phase-locked-signal-being"));
        } else {
            ui.label(RichText::new("hunting").weak())
                .on_hover_text(tr!("navtex-no-character-phase-yet-no"));
        }
        // What the time diversity actually did, which is the only quality
        // figure a mode with no checksum has.
        if st.repaired > 0 || st.lost > 0 {
            ui.label(
                RichText::new(tr!("navtex-repaired-lost", repaired = st.repaired, lost = st.lost))
                    .size(10.0)
                    .color(if st.lost > 0 { theme::YELLOW() } else { theme::CYAN_DIM() }),
            )
            .on_hover_text(tr!("navtex-characters-whose-first-copy-was"));
        }
        crate::chrome::row_tail(ui, |ui| {
            super::save_rx_chip_for(ui, status);
            if crate::chrome::chip(ui, rev, RichText::new("REV").size(10.5))
                .on_hover_text(tr!("navtex-swap-mark-space-tones-signal"))
                .clicked()
            {
                flip = true;
            }
        });
    });
    flip
}

impl SdroxideApp {
    pub(in crate::app) fn navtex_panel(
        &mut self,
        ui: &mut egui::Ui,
        cmds: &mut Vec<Command>,
        panel_h: f32,
    ) {
        let st: Option<NavtexStatus> = self.digi_status.as_ref().and_then(|s| s.navtex.clone());
        let Some(st) = st else {
            ui.label(RichText::new(tr!("navtex-starting-navtex-receiver")).weak());
            return;
        };
        let pane = self.phone_pane(ui, sdroxide_types::Mode::Navtex);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("NAVTEX").size(12.0).strong().color(theme::CYAN()));
            self.navtex_station_chip(ui, cmds);
        });

        ui.horizontal(|ui| {
            if pane.is_none_or(|p| p == 0) {
                ui.vertical(|ui| {
                    if pane.is_none() {
                        ui.set_width(ui.available_width() * 0.46);
                    }
                    self.navtex_list(ui, cmds, &st, panel_h);
                });
            }
            if pane.is_none() {
                ui.separator();
            }
            if pane.is_none_or(|p| p == 1) {
                ui.vertical(|ui| {
                    self.navtex_reading(ui, &st, panel_h);
                });
            }
        });
    }

    /// The NAVTEX transmitters, as a chip that opens a station picker.
    ///
    /// Every station on a channel shares it by time, so the useful questions
    /// are who is on the air now and who is next; the picker answers those
    /// first, nearest first when the setup has a grid, then lists every
    /// NAVAREA. Picking one tunes the dial 1.7 kHz below its channel.
    fn navtex_station_chip(&self, ui: &mut egui::Ui, cmds: &mut Vec<Command>) {
        use sdroxide_types::{NAVTEX_STATIONS, NavtexStation};
        let dial = self.state.active_freq_hz();
        let utc_min = (std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() / 60 % 1440)
            .unwrap_or(0)) as u16;
        let grid = self.digi_cfg_edit.my_grid.trim();
        let home = (!grid.is_empty()).then(|| sdroxide_types::grid_to_latlon(grid)).flatten();
        let km = |s: &NavtexStation| {
            home.map_or(0.0, |h| sdroxide_types::distance_km(h, (s.lat, s.lon)))
        };
        let by_distance = |v: &mut Vec<&'static NavtexStation>| {
            v.sort_by(|a, b| km(a).total_cmp(&km(b)));
        };
        let tuned = |s: &NavtexStation| (s.dial_hz() - dial).abs() < NavtexStation::NEAR_HZ;

        let mut live: Vec<&'static NavtexStation> =
            NAVTEX_STATIONS.iter().filter(|s| s.on_air(utc_min)).collect();
        by_distance(&mut live);
        let mut next: Vec<&'static NavtexStation> = NAVTEX_STATIONS
            .iter()
            .filter(|s| (1..=10).contains(&s.minutes_to_slot(utc_min)))
            .collect();
        by_distance(&mut next);
        let nearest = home.and_then(|_| {
            NAVTEX_STATIONS.iter().min_by(|a, b| km(a).total_cmp(&km(b))).map(|s| s.navarea)
        });

        let here = live.iter().find(|s| tuned(s));
        let face = match here {
            Some(s) => format!("{} {} Â· ON AIR", s.id, s.name),
            None => "STATIONS".to_string(),
        };
        let btn = crate::chrome::chip(ui, here.is_some(), RichText::new(face).size(11.0))
            .on_hover_text("NAVTEX transmitters and their time slots â€” picking one tunes the dial");

        let station = |ui: &mut egui::Ui, s: &'static NavtexStation, pick: &mut Option<f64>| {
            let wait = s.minutes_to_slot(utc_min);
            let on = wait == 0 && tuned(s);
            let mut hover = format!(
                "{} Â· {} Â· {} kHz â†’ dial {:.1} kHz USB\nSlots (UTC): {}\n{}",
                s.call,
                s.country,
                s.khz,
                s.dial_hz() / 1000.0,
                s.slot_times(),
                if wait == 0 {
                    "On the air now".to_string()
                } else {
                    format!("Next slot in {wait} min")
                },
            );
            if !s.lang.is_empty() {
                hover.push_str(&format!("\nLanguage: {}", s.lang));
            }
            if !s.season.is_empty() {
                hover.push_str(&format!("\nSeasonal: {}", s.season));
            }
            if home.is_some() {
                hover.push_str(&format!("\n{:.0} km away", km(s)));
            }
            let mut text =
                RichText::new(format!("{} {} {}", s.id, s.name, s.khz as u32)).size(10.5);
            if wait == 0 {
                text = text.color(theme::GREEN());
            }
            if crate::chrome::chip(ui, on, text).on_hover_text(hover).clicked() {
                *pick = Some(s.dial_hz());
            }
        };

        let mut pick = None;
        let resp = egui::Popup::from_toggle_button_response(&btn)
            .frame(crate::chrome::window_frame())
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                crate::chrome::window_body_bg(ui);
                ui.set_max_width(460.0);
                egui::ScrollArea::vertical().id_salt("navtex-stations").max_height(420.0).show(
                    ui,
                    |ui| {
                        for (title, list) in [("ON THE AIR NOW", &live), ("NEXT 10 MINUTES", &next)] {
                            ui.label(RichText::new(title).color(theme::CYAN_DIM()).size(10.0).strong());
                            ui.horizontal_wrapped(|ui| {
                                if list.is_empty() {
                                    ui.label(RichText::new("none").weak().size(10.0));
                                }
                                for &s in list.iter().take(12) {
                                    station(ui, s, &mut pick);
                                }
                            });
                            ui.add_space(4.0);
                        }
                        let mut area = "";
                        for (i, s) in NAVTEX_STATIONS.iter().enumerate() {
                            if s.navarea == area {
                                continue;
                            }
                            area = s.navarea;
                            let members: Vec<&'static NavtexStation> = NAVTEX_STATIONS[i..]
                                .iter()
                                .take_while(|t| t.navarea == area)
                                .collect();
                            egui::CollapsingHeader::new(RichText::new(area).size(10.5))
                                .id_salt(("navtex-area", area))
                                .default_open(nearest == Some(area))
                                .show(ui, |ui| {
                                    ui.horizontal_wrapped(|ui| {
                                        for &t in &members {
                                            station(ui, t, &mut pick);
                                        }
                                    });
                                });
                        }
                        egui::CollapsingHeader::new(RichText::new("HF FEC WEATHER (SITOR-B)").size(10.5))
                            .id_salt("navtex-fec")
                            .default_open(false)
                            .show(ui, |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    for b in sdroxide_types::FEC_BROADCASTS {
                                        let hover = format!(
                                            "{} Â· {} Â· {} kHz â†’ dial {:.1} kHz USB\nBroadcasts (UTC): {}\n\
                                             Meteo weather in FEC â€” the same SITOR-B waveform NAVTEX uses, so \
                                             this mode decodes it. Not a NAVTEX service station: no slots.",
                                            b.call,
                                            b.country,
                                            b.khz,
                                            b.dial_hz() / 1000.0,
                                            b.times,
                                        );
                                        let text = RichText::new(format!("{} {:.1}", b.name, b.khz)).size(10.5);
                                        let on = (b.dial_hz() - dial).abs() < NavtexStation::NEAR_HZ;
                                        if crate::chrome::chip(ui, on, text).on_hover_text(hover).clicked() {
                                            pick = Some(b.dial_hz());
                                        }
                                    }
                                });
                            });
                        ui.label(
                            RichText::new(
                                "Green: in its ten-minute slot now. Times are UTC and repeat every \
                                 four hours. Station list: DX Info Centre (W. R. Hepburn), after \
                                 the IMO GMDSS Master Plan â€” stations change, so treat it as a guide.",
                            )
                            .color(theme::LINE_LIT())
                            .size(10.0),
                        );
                    },
                );
            });
        if let Some(r) = &resp {
            crate::chrome::paint_popup_cut_border(ui.ctx(), &r.response, 1.0);
        }
        if let Some(hz) = pick {
            cmds.push(Command::SetVfo { vfo: self.state.active_vfo, hz });
        }
    }

    /// The NAVTEX channels as chips, the one the dial is on lit: a click puts
    /// the dial 1700 Hz below the channel, where the mode reads it (#994).
    fn navtex_channels(&self, ui: &mut egui::Ui, cmds: &mut Vec<Command>) {
        let dial = self.state.active_freq_hz();
        let mut pick = None;
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("kHz").size(10.0).weak());
            for &(name, hz) in super::digi_dial_freqs(sdroxide_types::Mode::Navtex) {
                let on = (hz - dial).abs() < 50.0;
                if crate::chrome::chip(ui, on, RichText::new(name).size(10.5)).clicked() {
                    pick = Some(hz);
                }
            }
        });
        if let Some(hz) = pick {
            cmds.push(Command::SetVfo { vfo: self.state.active_vfo, hz });
        }
    }

    /// The messages received, newest first.
    fn navtex_list(
        &mut self,
        ui: &mut egui::Ui,
        cmds: &mut Vec<Command>,
        st: &NavtexStatus,
        panel_h: f32,
    ) {
        if navtex_list_header(ui, st, self.digi_status.as_ref(), self.digi_cfg_edit.navtex_reverse)
        {
            self.digi_cfg_edit.navtex_reverse = !self.digi_cfg_edit.navtex_reverse;
            if self.digi_cfg_seeded {
                cmds.push(Command::SetDigiConfig(self.digi_cfg_edit.clone()));
            }
        }
        self.navtex_channels(ui, cmds);

        egui::ScrollArea::vertical()
            .id_salt("navtex-list")
            .max_height((panel_h - 40.0).max(60.0))
            .show(ui, |ui| {
                if st.messages.is_empty() && st.live.is_none() {
                    ui.label(RichText::new(tr!("navtex-nothing-yet-station-transmits-ten")).weak());
                }
                for (i, m) in st.messages.iter().enumerate().rev() {
                    let on = self.navtex_open == Some(i);
                    let head =
                        format!("{}{}{:02}  {}", m.station, m.kind, m.serial, m.kind_label());
                    let colour = if m.is_mandatory() {
                        // The three classes a ship's receiver may not switch
                        // off. sdroxide does not offer to hide them either, and
                        // they are marked so an eye finds them first.
                        theme::ALERT()
                    } else if m.complete {
                        theme::CYAN()
                    } else {
                        theme::YELLOW()
                    };
                    let mut text = RichText::new(head).monospace().color(colour);
                    if on {
                        text = text.strong();
                    }
                    if ui.selectable_label(on, text).clicked() {
                        self.navtex_open = if on { None } else { Some(i) };
                    }
                    let first = m.text.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
                    let mut line = format!("      {}", first.trim());
                    line.truncate(60);
                    ui.label(RichText::new(line).size(10.0).weak());
                    if !m.complete || m.lost > 0 {
                        let mut why = Vec::new();
                        if !m.complete {
                            why.push(tr!("navtex-cut-short").to_string());
                        }
                        if m.lost > 0 {
                            why.push(tr!("navtex-characters-lost", lost = m.lost));
                        }
                        ui.label(
                            RichText::new(format!("      {}", why.join(", ")))
                                .size(9.5)
                                .color(theme::YELLOW()),
                        );
                    }
                }
            });
    }

    /// The message being read: the one selected, or the one arriving.
    fn navtex_reading(&mut self, ui: &mut egui::Ui, st: &NavtexStatus, panel_h: f32) {
        let selected: Option<&NavtexMessage> =
            self.navtex_open.and_then(|i| st.messages.get(i)).or(st.live.as_ref());
        ui.horizontal(|ui| match selected {
            Some(m) if self.navtex_open.is_some() => {
                ui.label(RichText::new(tr!("navtex-message")).strong().color(theme::CYAN()));
                ui.label(
                    RichText::new(format!("{}{}{:02}", m.station, m.kind, m.serial))
                        .monospace()
                        .color(theme::CYAN_DIM()),
                );
                ui.label(RichText::new(m.kind_label()).size(10.5).weak());
                // The time the message states, pulled out of the body: a
                // warning is read against when it was issued, and finding the
                // figure in a column of positions by eye is the tedious part.
                // Display only â€” the system clock is never set from it.
                if let Some((h, min)) = m.body_time_utc() {
                    ui.label(
                        RichText::new(format!("{h:02}{value:02} UTC", h = h, value = min))
                            .monospace()
                            .size(10.5)
                            .color(theme::GREEN()),
                    )
                    .on_hover_text(tr!("navtex-time-day-stated-message-utc"));
                }
            }
            Some(_) => {
                ui.label(RichText::new(tr!("navtex-receiving")).strong().color(theme::ALERT()));
            }
            None => {
                ui.label(RichText::new(tr!("navtex-monitor")).strong().color(theme::CYAN()));
                ui.label(
                    RichText::new(tr!("navtex-everything-decoded-message-not")).size(10.5).weak(),
                );
            }
        });

        let body = match selected {
            Some(m) => m.text.clone(),
            None => st.text.clone(),
        };
        egui::ScrollArea::vertical()
            .id_salt("navtex-body")
            .max_height((panel_h - 40.0).max(60.0))
            .stick_to_bottom(selected.is_none() || self.navtex_open.is_none())
            .show(ui, |ui| {
                if body.trim().is_empty() {
                    ui.label(RichText::new("â€”").weak());
                }
                // Monospace and unwrapped: a NAVTEX message is laid out in
                // columns by the station that sent it â€” positions, times and
                // tables â€” and reflowing it destroys the only formatting it has.
                ui.label(RichText::new(body).monospace().size(11.5));
            });
    }
}
