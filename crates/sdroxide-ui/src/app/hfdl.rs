//! The HFDL ground-network decoder's window.
//!
//! The choice the other not-a-mode lanes put in a window — enable, tune, then
//! read the decode log — but for one channel instead of a sketch map: HFDL
//! ground stations are spread across the shortwave band one channel each, so
//! the panel is a frequency, a run switch, and the rolling log of what the
//! channel decoded. State comes from [`sdroxide_types::HfdlStatus`] (the
//! engine's re-sent snapshot), settings from [`sdroxide_types::HfdlSettings`]
//! edited as a copy and diffed at the end — the same apply-by-diff convention
//! the AIS and ADS-B windows keep, because the engine echoes the accepted
//! config back and the two copies would otherwise drift.
//!
//! The window is split: the decode log on the left, and the aircraft map on the
//! right — every position a downlink has carried, kept per aircraft by
//! [`crate::hfdl_map`]. The divider is the same draggable handle the ADS-B
//! panel uses, and where it sits is remembered with the rest of the view state.

use crate::i18n::tr;
use eframe::egui::{self, RichText};
use sdroxide_types::{
    Command, HfdlAcars, HfdlAircraft, HfdlDecode, HfdlStation, HfdlStatus, Mode,
    hfdl_acars_label_name, hfdl_plan_khz, hfdl_stations_on, hfdl_working_khz,
};

use crate::app::SdroxideApp;

/// The HFDL panel: run switch, channel, and the split decode log / aircraft
/// map — docked under the waterfall like the other lane panels (ADS-B, AIS).
impl SdroxideApp {
    pub(in crate::app) fn hfdl_panel(
        &mut self,
        ui: &mut egui::Ui,
        cmds: &mut Vec<Command>,
        panel_h: f32,
    ) {
        let now = crate::time::now_unix();
        // Edited as a copy and diffed at the end, the way the AIS panel does: the
        // engine echoes the accepted settings back, so there is no apply step and
        // no way for the two copies to drift.
        let mut cfg = self.state.hfdl;
        // The panel asks for `panel_h`, but the space the parent actually gave
        // can be shorter (the split's arithmetic does not see every margin the
        // frame adds), so the log must end at the rect it was given, not at the
        // requested height — otherwise its last rows hang below the window.
        let content_bottom = (ui.cursor().top() + panel_h - 4.0).min(ui.max_rect().bottom() - 4.0);

        hfdl_status_strip(ui, self.hfdl_status.as_ref(), self.hfdl_map.len());
        ui.add_space(2.0);

        ui.horizontal(|ui| {
            if crate::chrome::chip_enabled(ui, true, cfg.enabled, &tr!("hfdl-listen"))
                .on_hover_text(tr!("hfdl-switches-engine-s-hfdl-downconverter"))
                .clicked()
            {
                cfg.enabled = !cfg.enabled;
            }
            if crate::chrome::chip_enabled(ui, cfg.enabled, cfg.auto_follow, &tr!("hfdl-auto"))
                .on_hover_text(tr!("hfdl-auto-hint"))
                .clicked()
            {
                cfg.auto_follow = !cfg.auto_follow;
            }
            let mut khz = (cfg.frequency_hz / 1e3).round();
            let old_khz = khz;
            ui.add(
                egui::DragValue::new(&mut khz).range(2_800.0..=30_000.0).speed(1.0).suffix(" kHz"),
            )
            .on_hover_text(tr!("hfdl-channel-assigned-frequency-listen-anything"));
            if khz != old_khz {
                cfg.frequency_hz = khz * 1e3;
            }
            ui.checkbox(&mut cfg.monitor_audio, RichText::new(tr!("hfdl-audio")).size(10.5))
                .on_hover_text(tr!("hfdl-audio-tip"));
            // Where decoded frames go besides this panel.
            let feeding = self.state.hfdl_outputs.airframes_ready();
            let btn = crate::chrome::chip(ui, feeding, tr!("hfdl-feeds").to_string())
                .on_hover_text(tr!("hfdl-feeds-hint"));
            let open = crate::chrome::menu_popup(ui, &btn, |ui| self.hfdl_feeds_popup(ui, cmds));
            // Closed: whatever was typed and not yet sent (a click outside can
            // close the popup before the field reports losing focus) goes now.
            if open.is_none()
                && let Some(mut e) = self.hfdl_outputs_edit.take()
            {
                if let Some(d) = self.hfdl_json_draft.take() {
                    e.json_udp = split_targets(&d);
                }
                e.station_id = e.station_id.trim().to_string();
                if e != self.state.hfdl_outputs {
                    cmds.push(Command::SetHfdlOutputs(e));
                }
            }
            crate::chrome::row_tail(ui, |ui| {
                // What SAVE writes follows the tab: the messages tab saves the
                // ACARS messages as a CSV (the same columns' worth of detail
                // the ACARS pane saves), every other tab the decode log.
                if self.view.hfdl_tab == HFDL_TAB_MESSAGES {
                    let msgs = self.hfdl_status.as_ref().map(|s| s.acars.as_slice()).unwrap_or(&[]);
                    crate::app::panels::save_text_chip(
                        ui,
                        !msgs.is_empty(),
                        "sdroxide-hfdl-acars.csv",
                        &tr!("hfdl-save-hfdl-acars-messages-csv"),
                        || crate::app::save_text::hfdl_acars_csv(msgs),
                    );
                } else {
                    let log = self.hfdl_status.as_ref().map(|s| s.log.as_slice()).unwrap_or(&[]);
                    crate::app::panels::save_text_chip(
                        ui,
                        !log.is_empty(),
                        "sdroxide-hfdl-log.txt",
                        &tr!("hfdl-save-hfdl-decode-log-file"),
                        || crate::app::save_text::hfdl_log_text(log),
                    );
                }
            });
        });
        ui.add_space(4.0);

        // The plan as pick chips, so a spot of a few kHz on the band is a
        // single click away rather than a DragValue spin. The channels are the
        // network's own once its system table is known (received over the air,
        // or kept from last time), the published plan until then. A channel a
        // ground station is known to be working lights green: heard on, or
        // listed in a fresh squitter's "in use" bitmap. The operator's own
        // saved channels follow, then a "+" to save the one in force — the
        // busy assigned frequencies that are not in the plan.
        let stations: &[HfdlStation] =
            self.hfdl_status.as_ref().map(|s| s.stations.as_slice()).unwrap_or(&[]);
        // The live table's channels once the decoder has run (the built-in
        // table seeds it), the built-in table's before.
        let plan = hfdl_plan_khz(stations, &sdroxide_types::hfdl_builtin_plan_khz());
        let working = hfdl_working_khz(stations, now);
        let mut remove_khz: Option<u32> = None;
        let mut add_now = false;
        // Several channels can be decoded at once when they are close enough to
        // share one lane: a plain click listens to that channel alone, a
        // Ctrl-click (⌘ on a Mac) adds it to, or takes it from, the ones being
        // decoded. The lane plan says which of those asked for it can take.
        let window = Some((self.state.center_hz, self.state.sample_rate / 2.0));
        let lane = sdroxide_types::hfdl_lane_plan(&cfg, window);
        let multi = lane.channels.len() > 1;
        // The channels by band: a row of bands, then the shown band's channels.
        // All of the network's channels at once — over a hundred — wrapped
        // into enough rows to squeeze the log and the map out of a small
        // window. The row follows the dial to another band (auto-follow's hops
        // included) unless a band has been picked to look at.
        let dial_band = cfg.primary_khz() / 1000;
        if dial_band != self.hfdl_band_seen {
            self.hfdl_band_seen = dial_band;
            self.hfdl_band_shown = None;
        }
        let mut bands: Vec<u32> = plan.iter().map(|k| k / 1000).collect();
        bands.dedup();
        let band = self.hfdl_band_shown.filter(|b| bands.contains(b)).unwrap_or(dial_band);
        let asked_bands: Vec<u32> =
            std::iter::once(cfg.primary_khz()).chain(cfg.also()).map(|k| k / 1000).collect();
        let mut band_pick: Option<u32> = None;
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(tr!("hfdl-band-label"))
                    .size(10.5)
                    .strong()
                    .color(crate::theme::CYAN_DIM()),
            );
            for &b in &bands {
                let live = working.iter().any(|k| k / 1000 == b);
                let mut t = RichText::new(b.to_string());
                if live {
                    t = t.color(crate::theme::GREEN());
                }
                if asked_bands.contains(&b) {
                    t = t.underline();
                }
                if crate::chrome::chip(ui, b == band, t)
                    .on_hover_text(tr!("hfdl-band-hint", mhz = b))
                    .clicked()
                {
                    band_pick = Some(b);
                }
            }
        });
        if let Some(b) = band_pick {
            self.hfdl_band_shown = (b != dial_band).then_some(b);
        }

        // Drawn from a snapshot; a click is applied after the row.
        let (primary, also_now) = (cfg.primary_khz(), cfg.also());
        let mut picked: Option<(u32, bool)> = None;
        let mut set_also: Option<Vec<u32>> = None;
        let mut set_also_clicked = false;
        ui.horizontal_wrapped(|ui| {
            let chip_text = |khz: u32, live: bool| {
                let mut t = RichText::new(format!("{:.3} M", khz as f32 / 1e3));
                if lane.left_out.contains(&khz) {
                    t = t.color(crate::theme::HAZARD());
                } else if live {
                    t = t.color(crate::theme::GREEN());
                }
                if multi && khz == primary {
                    t = t.underline();
                }
                t
            };
            let asked = |khz: u32| khz == primary || also_now.contains(&khz);
            for &khz in plan.iter().filter(|&&k| k / 1000 == band) {
                let live = working.contains(&khz);
                let mut hint = hfdl_chip_hint(stations, khz, live, now);
                if lane.left_out.contains(&khz) {
                    hint.push_str("\n");
                    hint.push_str(&tr!("hfdl-left-out-hint"));
                }
                hint.push_str("\n");
                hint.push_str(&tr!("hfdl-chip-multi-hint"));
                if crate::chrome::chip(ui, asked(khz), chip_text(khz, live))
                    .on_hover_text(hint)
                    .clicked()
                {
                    picked = Some((khz, ui.input(|i| i.modifiers.command)));
                }
            }
            let cur_khz = primary;
            for &khz in &self.hfdl_channels {
                let resp = crate::chrome::chip(ui, asked(khz), chip_text(khz, false))
                    .on_hover_text(tr!("hfdl-one-your-saved-channels-click"));
                if resp.clicked() {
                    picked = Some((khz, ui.input(|i| i.modifiers.command)));
                }
                if resp.secondary_clicked() {
                    remove_khz = Some(khz);
                }
            }
            let already = self.hfdl_channels.contains(&cur_khz) || plan.contains(&cur_khz);
            let add = crate::chrome::chip_enabled(ui, !already, false, "+");
            let add = if already {
                add.on_disabled_hover_text(tr!("hfdl-khz-already-has-chip", cur_khz = cur_khz))
            } else {
                add.on_hover_text(tr!("hfdl-save-current-channel-khz-one", cur_khz = cur_khz))
            };
            if add.clicked() {
                add_now = true;
            }
            // Every channel that can share the lane with the one in force, in
            // one click — and back to that one alone.
            let near = sdroxide_types::hfdl_nearby_khz(&cfg, &plan, window);
            let more = near.len() > also_now.len();
            let r = crate::chrome::chip_enabled(ui, more, false, &tr!("hfdl-nearby"));
            let r = if more {
                r.on_hover_text(tr!("hfdl-nearby-hint"))
            } else {
                r.on_disabled_hover_text(tr!("hfdl-nearby-none-hint"))
            };
            if r.clicked() {
                set_also = Some(near);
            }
            if !also_now.is_empty()
                && crate::chrome::chip(ui, false, "×")
                    .on_hover_text(tr!("hfdl-single-hint"))
                    .clicked()
            {
                set_also = Some(Vec::new());
            }
        });
        match picked {
            Some((khz, true)) => {
                cfg.toggle_also(khz);
            }
            Some((khz, false)) => {
                cfg.frequency_hz = f64::from(khz) * 1e3;
                cfg.set_also(&[]);
            }
            None => {}
        }
        if let Some(v) = set_also {
            set_also_clicked = true;
            cfg.set_also(&v);
        }
        // A channel picked by hand is the operator taking over from auto-follow.
        if picked.is_some() || set_also_clicked {
            cfg.auto_follow = false;
        }
        if cfg.auto_follow && cfg.enabled {
            let now = crate::time::now_unix();
            let follow = self.hfdl_status.as_ref().and_then(|s| s.follow.as_ref());
            let (text, ink) = hfdl_follow_line(follow, now);
            ui.label(RichText::new(text).size(10.5).color(ink));
        }
        // With more than one channel, what each is doing.
        if let Some(st) = self.hfdl_status.as_ref().filter(|s| s.channels.len() > 1) {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(tr!("hfdl-lane-label"))
                        .size(10.5)
                        .strong()
                        .color(crate::theme::CYAN_DIM()),
                );
                for ch in &st.channels {
                    let level = if ch.level_dbfs > -90.0 {
                        format!(" {:.0} dBFS", ch.level_dbfs)
                    } else {
                        String::new()
                    };
                    ui.label(
                        RichText::new(format!(
                            "{:.3} M · {}{level}",
                            ch.khz as f32 / 1e3,
                            tr!("hfdl-decodes-2", decodes = count(ch.decodes))
                        ))
                        .size(10.5)
                        .color(if ch.decodes > 0 {
                            crate::theme::GREEN()
                        } else {
                            crate::theme::gray(140)
                        }),
                    );
                }
            });
        }
        if let Some(khz) = remove_khz {
            self.hfdl_channels.retain(|&k| k != khz);
            crate::app::persist::persist_hfdl_channels(&self.hfdl_channels);
        }
        if add_now {
            let cur_khz = cfg.primary_khz();
            if !plan.contains(&cur_khz) && add_hfdl_channel(&mut self.hfdl_channels, cur_khz) {
                crate::app::persist::persist_hfdl_channels(&self.hfdl_channels);
            }
        }

        // Selecting the mode builds the lane and lets the waterfall and the
        // level meter run whether or not the decoder is switched on, so a
        // station can sit on a real channel with a live picture and get nothing
        // — and the only other clue is a small word in the status strip. Say it
        // plainly, where the controls that fix it are (reported on issue #497:
        // "bons signaux, aucune décode").
        if !cfg.enabled {
            let ink = crate::theme::HAZARD();
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("⚠").size(13.0).color(ink));
                ui.label(
                    RichText::new(tr!("hfdl-hfdl-selected-but-decoding-off")).size(11.5).color(ink),
                );
            });
            ui.add_space(4.0);
        }

        ui.separator();

        // The log keeps a draggable share of the width; the rest is the map, as
        // in the ADS-B panel. Floors so neither pane can be dragged away to
        // nothing. On a phone the pane chips choose one or the other.
        let avail_h = (content_bottom - ui.cursor().top()).max(90.0);
        let pane = self.phone_pane(ui, Mode::Hfdl);
        let full_w = ui.available_width();
        const HANDLE_W: f32 = 7.0;
        let log_w = (full_w * self.view.hfdl_split_fraction)
            .clamp(220.0, (full_w - HANDLE_W - 180.0).max(220.0));

        ui.horizontal_top(|ui| {
            if pane.is_none_or(|p| p == 0) {
                ui.allocate_ui_with_layout(
                    egui::vec2(if pane.is_some() { full_w } else { log_w }, avail_h),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        if let Some(khz) = self.hfdl_left_pane(ui, now, cfg.frequency_hz) {
                            cfg.frequency_hz = f64::from(khz) * 1e3;
                        }
                    },
                );
            }
            if pane.is_none() {
                let h = crate::chrome::split_handle(ui, egui::vec2(HANDLE_W, avail_h), None);
                if h.dragged() {
                    self.view.hfdl_split_fraction =
                        ((log_w + h.drag_delta().x) / full_w.max(1.0)).clamp(0.15, 0.85);
                }
            }
            if pane.is_none_or(|p| p == 1) {
                ui.vertical(|ui| self.hfdl_map_pane(ui, now, avail_h));
            }
        });

        // A channel change moves the dial with it, so the panadapter keeps
        // showing what the lane is decoding; the lane follows its own frequency
        // either way.
        if cfg.frequency_hz != self.state.hfdl.frequency_hz {
            cmds.push(Command::SetVfo { vfo: self.state.active_vfo, hz: cfg.frequency_hz });
        }
        if cfg != self.state.hfdl {
            cmds.push(Command::SetHfdlConfig(cfg));
        }
    }

    /// The feeds popup: the station id, and each feed with what it has sent.
    fn hfdl_feeds_popup(&mut self, ui: &mut egui::Ui, cmds: &mut Vec<Command>) {
        let live = self.state.hfdl_outputs.clone();
        let edit = self.hfdl_outputs_edit.get_or_insert_with(|| live.clone());
        let mut send = false;
        ui.set_max_width(360.0);
        ui.label(RichText::new(tr!("hfdl-feeds")).strong().color(crate::theme::CYAN_DIM()));
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(tr!("hfdl-station-id"));
            let r = ui.add(
                egui::TextEdit::singleline(&mut edit.station_id)
                    .hint_text("XX-YYYY-HFDL")
                    .desired_width(150.0),
            );
            if r.lost_focus() && edit.station_id != live.station_id {
                send = true;
            }
            r.on_hover_text(tr!("hfdl-station-id-hint"));
        });
        if !edit.station_id.is_empty() && !edit.station_id_ok() {
            ui.label(
                RichText::new(tr!("hfdl-station-id-bad")).size(10.5).color(crate::theme::HAZARD()),
            );
        }
        ui.add_space(4.0);
        if ui
            .checkbox(&mut edit.airframes, tr!("hfdl-feed-airframes"))
            .on_hover_text(tr!("hfdl-feed-airframes-hint"))
            .changed()
        {
            send = true;
        }
        let st = self.hfdl_status.as_ref().map(|s| s.outputs.clone()).unwrap_or_default();
        if edit.airframes {
            let (text, ink) = if !edit.station_id_ok() {
                (tr!("hfdl-feed-needs-id").to_string(), crate::theme::HAZARD())
            } else if let Some(err) = &st.airframes_error {
                (err.clone(), crate::theme::HAZARD())
            } else {
                (
                    tr!("hfdl-feed-sent", n = count(st.airframes_sent)).to_string(),
                    crate::theme::GREEN(),
                )
            };
            ui.label(RichText::new(text).size(10.5).color(ink));
        }

        // Local JSON targets: the same lines, to programs of the operator's own.
        ui.add_space(8.0);
        ui.label(tr!("hfdl-feed-json"));
        let draft = self.hfdl_json_draft.get_or_insert_with(|| edit.json_udp.join(", "));
        let r = ui
            .add(egui::TextEdit::singleline(draft).hint_text("127.0.0.1:5556").desired_width(300.0))
            .on_hover_text(tr!("hfdl-feed-json-hint"));
        if r.lost_focus() {
            let next = split_targets(draft);
            if next != edit.json_udp {
                edit.json_udp = next;
                send = true;
            }
        }
        let bad: Vec<String> = split_targets(draft)
            .into_iter()
            .filter(|t| !sdroxide_types::hfdl_target_ok(t))
            .collect();
        if !bad.is_empty() {
            ui.label(
                RichText::new(tr!("hfdl-feed-json-bad", targets = bad.join(", ")))
                    .size(10.5)
                    .color(crate::theme::HAZARD()),
            );
        } else if !edit.json_targets().is_empty() {
            let (text, ink) = match &st.json_error {
                Some(err) => (err.clone(), crate::theme::HAZARD()),
                None => (
                    tr!("hfdl-feed-sent", n = count(st.json_sent)).to_string(),
                    crate::theme::GREEN(),
                ),
            };
            ui.label(RichText::new(text).size(10.5).color(ink));
        }

        // Positions as BaseStation lines, for a plotting program.
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.label(tr!("hfdl-feed-sbs"));
            let mut port = edit.sbs_port;
            let r = ui
                .add(egui::DragValue::new(&mut port).range(0..=65_535).speed(0.0))
                .on_hover_text(tr!("hfdl-feed-sbs-hint"));
            // Applied when the field is left, not on every digit typed — each
            // change of port reopens the server.
            if port != edit.sbs_port {
                edit.sbs_port = port;
            }
            if (r.lost_focus() || r.drag_stopped()) && edit.sbs_port != live.sbs_port {
                send = true;
            }
        });
        if ui
            .checkbox(&mut edit.sbs_lan, tr!("hfdl-feed-sbs-lan"))
            .on_hover_text(tr!("hfdl-feed-sbs-lan-hint"))
            .changed()
        {
            send = true;
        }
        if live.sbs_port != 0 {
            let (text, ink) = match &st.sbs_error {
                Some(err) => (err.clone(), crate::theme::HAZARD()),
                None => (
                    tr!("hfdl-feed-sbs-status", clients = st.sbs_clients, n = count(st.sbs_sent))
                        .to_string(),
                    crate::theme::GREEN(),
                ),
            };
            ui.label(RichText::new(text).size(10.5).color(ink));
        }

        if send {
            let mut o = edit.clone();
            o.station_id = o.station_id.trim().to_string();
            cmds.push(Command::SetHfdlOutputs(o));
        }
    }

    /// The left pane: the decode log or the ground stations, by the chips in
    /// its header. Returns a channel (kHz) the operator clicked in the stations
    /// list, for the panel to tune to.
    fn hfdl_left_pane(&mut self, ui: &mut egui::Ui, now: i64, cur_hz: f64) -> Option<u32> {
        ui.horizontal_wrapped(|ui| {
            ui.set_min_height(20.0);
            for (tab, label) in [
                (HFDL_TAB_DECODES, tr!("hfdl-decodes")),
                (HFDL_TAB_STATIONS, tr!("hfdl-stations")),
                (HFDL_TAB_MESSAGES, tr!("hfdl-messages")),
                (HFDL_TAB_AIRCRAFT, tr!("hfdl-aircraft-list")),
            ] {
                if crate::chrome::chip(ui, self.view.hfdl_tab == tab, label.to_string()).clicked() {
                    self.view.hfdl_tab = tab;
                }
            }
            if matches!(self.view.hfdl_tab, HFDL_TAB_DECODES | HFDL_TAB_MESSAGES) {
                ui.add(
                    egui::TextEdit::singleline(&mut self.hfdl_filter)
                        .hint_text("filter")
                        .desired_width(90.0),
                );
            }
            if self.view.hfdl_tab == HFDL_TAB_DECODES {
                for (i, label) in HFDL_KIND_GROUPS.iter().enumerate() {
                    let bit = 1u8 << i;
                    let mut shown = self.hfdl_hidden_kinds & bit == 0;
                    if ui.checkbox(&mut shown, RichText::new(*label).size(10.5)).changed() {
                        self.hfdl_hidden_kinds ^= bit;
                    }
                }
            }
        });
        match self.view.hfdl_tab {
            HFDL_TAB_STATIONS => self.hfdl_stations_pane(ui, now, (cur_hz / 1e3).round() as u32),
            HFDL_TAB_MESSAGES => {
                self.hfdl_messages_pane(ui);
                None
            }
            HFDL_TAB_AIRCRAFT => {
                self.hfdl_aircraft_pane(ui, now);
                None
            }
            _ => {
                self.hfdl_log_pane(ui);
                None
            }
        }
    }

    /// The ground stations the decoder knows of: when each was last heard and
    /// how strongly, and its channels — green where it is working them now. A
    /// channel is a click away from being tuned.
    fn hfdl_stations_pane(&self, ui: &mut egui::Ui, now: i64, cur_khz: u32) -> Option<u32> {
        let stations: &[HfdlStation] =
            self.hfdl_status.as_ref().map(|s| s.stations.as_slice()).unwrap_or(&[]);
        let room = ui.available_height().max(48.0);
        let mut picked = None;
        egui::ScrollArea::vertical()
            .id_salt("hfdl-stations")
            .max_height(room)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if stations.is_empty() {
                    ui.label(
                        RichText::new(tr!("hfdl-no-station-heard-yet"))
                            .size(10.5)
                            .color(crate::theme::gray(120)),
                    );
                    return;
                }
                for s in hfdl_station_order(stations) {
                    if let Some(khz) = hfdl_station_row(ui, s, now, cur_khz) {
                        picked = Some(khz);
                    }
                }
            });
        picked
    }

    /// Every aircraft the decoder has heard from, as a table — including the
    /// ones that never sent a position, which the map cannot show. The header
    /// sorts it. The registration blinks the aircraft's plot on the map; the
    /// arrow at the start of a row filters the decode log to that aircraft.
    fn hfdl_aircraft_pane(&mut self, ui: &mut egui::Ui, now: i64) {
        let home = self.hfdl_home();
        let fleet_owned: Vec<HfdlAircraft> =
            self.hfdl_status.as_ref().map(|s| s.aircraft.clone()).unwrap_or_default();
        let fleet: &[HfdlAircraft] = &fleet_owned;
        let (col, asc) = (self.view.hfdl_aircraft_sort, self.view.hfdl_aircraft_asc);
        let room = ui.available_height().max(48.0);
        let mut act = AircraftAction::None;
        if fleet.is_empty() {
            ui.label(
                RichText::new(tr!("hfdl-no-aircraft-heard-yet"))
                    .size(10.5)
                    .color(crate::theme::gray(120)),
            );
            return;
        }
        // The photo card: the aircraft selected on the map, looked up by ICAO
        // or registration on planespotters.net (the cache fetches in the
        // background and archives what it finds).
        if let Some(a) = fleet
            .iter()
            .find(|a| a.map_key.as_deref().is_some_and(|k| Some(k) == self.hfdl_map.selected.as_deref()))
        {
            let ctx = ui.ctx().clone();
            let photo = self.hfdl_photos.get(&ctx, a.icao.as_deref(), a.registration.as_deref());
            egui::Frame::group(ui.style()).inner_margin(6.0).show(ui, |ui| {
                ui.horizontal(|ui| {
                    match photo {
                        Some(photo) => {
                            ui.vertical(|ui| {
                                ui.add(
                                    egui::Image::new(&photo.texture)
                                        .fit_to_exact_size(egui::vec2(216.0, 144.0))
                                        .corner_radius(4.0),
                                );
                                ui.hyperlink_to(
                                    RichText::new(format!("© {}", photo.photographer)).size(9.5),
                                    &photo.link,
                                )
                                .on_hover_text("Photo from planespotters.net — opens its page");
                            });
                        }
                        None => hfdl_airliner_picture(ui),
                    }
                    ui.vertical(|ui| {
                        if let Some(f) = a.flight.as_deref() {
                            ui.label(RichText::new(f).size(13.0).strong());
                        }
                        if let Some(r) = a.registration.as_deref() {
                            ui.label(RichText::new(r).size(11.0));
                        }
                        if let Some(i) = a.icao.as_deref() {
                            ui.label(RichText::new(format!("ICAO {i}")).size(10.5).color(crate::theme::gray(140)));
                        }
                    });
                });
            });
            ui.add_space(4.0);
        }
        // The width the pane really has, taken before the scroll area, inside
        // which the width is unbounded (it scrolls sideways).
        let pane_w = ui.available_width() - ui.spacing().scroll.allocated_width() - 2.0;
        // Fixed-layout table: every column an exact width, every row exactly
        // AIRCRAFT_ROW_H tall, the header pinned outside the scroll area. The
        // row pitch is therefore a constant rather than anything to measure,
        // and the scroll settle below can land on whole rows every time —
        // a row at the viewport edge is fully shown or fully gone, never a
        // thumbnail hanging half-clipped. The header staying put also means
        // the column labels never scroll away.
        let head_h = 20.0;
        if let Some(c) = hfdl_aircraft_header(ui, col, asc, pane_w) {
            act = AircraftAction::Sort(c);
        }
        ui.add_space(2.0);
        let scroll_h = (room - head_h - 4.0).max(60.0);
        // Row-step scrolling: the wheel never pixel-scrolls this table at all.
        // Each input frame with wheel movement steps the target one row in the
        // scroll direction — quick spins accumulate onto the target — and the
        // actual offset is eased onto the target after the scroll area runs.
        // Partial-row positions are therefore impossible, which is what the
        // old snap-settle kept fighting: one detent moved less than a row and
        // the settle dragged it straight back, so the wheel felt stuck.
        let tgt_id = egui::Id::new("hfdl-scroll-target");
        let vp_id = egui::Id::new("hfdl-scroll-viewport");
        let off_id = egui::Id::new("hfdl-scroll-offset");
        {
            // Raw events, not the smooth delta: egui spreads one wheel detent
            // over several frames of smooth_scroll_delta, so a per-frame step
            // on that would multiply every notch into several rows.
            let steps = ui.input(|i| {
                i.events
                    .iter()
                    .filter_map(|e| match e {
                        egui::Event::MouseWheel { delta, .. } if delta.y.abs() > 0.01 => {
                            Some(if delta.y > 0.0 { 1i32 } else { -1i32 })
                        }
                        _ => None,
                    })
                    .sum::<i32>()
            });
            let in_view = ui.ctx().data_mut(|d| d.get_persisted::<egui::Rect>(vp_id)).is_some_and(
                |vp| ui.input(|i| i.pointer.latest_pos().is_some_and(|p| vp.contains(p))),
            );
            if steps != 0 && in_view {
                let base = ui
                    .ctx()
                    .data_mut(|d| d.get_persisted::<f32>(tgt_id))
                    .or_else(|| ui.ctx().data_mut(|d| d.get_persisted::<f32>(off_id)))
                    .unwrap_or(0.0);
                let rows = base / AIRCRAFT_ROW_H;
                // Positive wheel scrolls up: toward the lower offset. Rapid
                // detents in one direction accumulate onto the target.
                let target = if steps > 0 {
                    (rows.ceil() - steps as f32) * AIRCRAFT_ROW_H
                } else {
                    (rows.floor() - steps as f32) * AIRCRAFT_ROW_H
                };
                ui.ctx().data_mut(|d| d.insert_persisted(tgt_id, target.max(0.0)));
                // Consume the input so the scroll area itself stays out of
                // it — the wheel path reads this field inside show().
                ui.input_mut(|i| {
                    i.smooth_scroll_delta.y = 0.0;
                });
            }
        }
        // Vertical only. With horizontal scrolling the rows can slide sideways
        // under the pinned header and every column is then a few points out of
        // line — and it is pointless anyway: the columns are sized to fit the
        // pane, the flexible last one taking up the slack.
        let out = egui::ScrollArea::vertical()
            .id_salt("hfdl-aircraft")
            .max_height(scroll_h)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // No vertical spacing between rows: the pitch must be exactly
                // AIRCRAFT_ROW_H for the snap below to land on row boundaries.
                ui.spacing_mut().item_spacing.y = 0.0;
                let ctx = ui.ctx().clone();
                let rows = hfdl_aircraft_sorted(fleet, col, asc, home);
                for (idx, a) in rows.iter().enumerate() {
                    // Stripe painted before the row's content, so the content
                    // draws over it.
                    if idx % 2 == 1 {
                        let stripe = egui::Rect::from_min_size(
                            ui.cursor().min,
                            egui::vec2(pane_w.max(660.0), AIRCRAFT_ROW_H),
                        );
                        ui.painter().rect_filled(stripe, 0.0, egui::Color32::from_white_alpha(5));
                    }
                    let plotted =
                        a.map_key.as_deref().is_some_and(|k| self.hfdl_map.has(k));
                    let selected = plotted && self.hfdl_map.selected == a.map_key;
                    let photo =
                        self.hfdl_photos.get(&ctx, a.icao.as_deref(), a.registration.as_deref());
                    let next =
                        hfdl_aircraft_row(ui, a, now, home, plotted, selected, pane_w, photo);
                    if !matches!(next, AircraftAction::None) {
                        act = next;
                    }
                }
            });
        {
            // Ease the offset onto the row-stepped target. When it lands the
            // target is cleared; while it travels, repaints keep the glide
            // going. Any direct manipulation — dragging the bar — still wins,
            // because it moves the offset without a target ever being set.
            let cur = out.state.offset.y;
            ui.ctx().data_mut(|d| d.insert_persisted(off_id, cur));
            if let Some(target) = ui.ctx().data_mut(|d| d.get_persisted::<f32>(tgt_id)) {
                let gap = target - cur;
                if gap.abs() < 1.0 {
                    let mut st = out.state;
                    st.offset.y = target;
                    st.store(ui.ctx(), out.id);
                    ui.ctx().data_mut(|d| d.remove::<f32>(tgt_id));
                } else {
                    let mut st = out.state;
                    st.offset.y = cur + gap * 0.45;
                    st.store(ui.ctx(), out.id);
                    ui.ctx().request_repaint();
                }
            }
            // Remember the viewport rectangle: next frame's wheel input is
            // only row-stepped while the pointer is inside it.
            ui.ctx().data_mut(|d| d.insert_persisted(vp_id, out.inner_rect));
        }
        match act {
            AircraftAction::Blink(key, gs) => {
                let t = ui.input(|i| i.time);
                self.hfdl_map.blink(&key, t, gs);
            }
            AircraftAction::Filter(text) => {
                self.hfdl_filter = text;
                self.view.hfdl_tab = HFDL_TAB_DECODES;
            }
            AircraftAction::Sort(c) => {
                // The same column again flips the direction; a new one starts
                // where that column's first look is most useful — newest first
                // for time, A to Z for names, biggest first for counts.
                if self.view.hfdl_aircraft_sort == c {
                    self.view.hfdl_aircraft_asc = !self.view.hfdl_aircraft_asc;
                } else {
                    self.view.hfdl_aircraft_sort = c;
                    self.view.hfdl_aircraft_asc = matches!(
                        c,
                        AIRCRAFT_COL_REG
                            | AIRCRAFT_COL_FLIGHT
                            | AIRCRAFT_COL_GS
                            | AIRCRAFT_COL_DIST
                    );
                }
            }
            AircraftAction::None => {}
        }
    }

    /// The ACARS messages the data link carried, newest first: who sent it,
    /// what kind it is, what the application layer made of it, and the text.
    fn hfdl_messages_pane(&mut self, ui: &mut egui::Ui) {
        let filter = self.hfdl_filter.trim().to_ascii_uppercase();
        let msgs = self.hfdl_status.as_ref().map(|s| s.acars.as_slice()).unwrap_or(&[]);
        let room = ui.available_height().max(48.0);
        egui::ScrollArea::vertical()
            .id_salt("hfdl-messages")
            .max_height(room)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let mut shown = 0;
                for d in msgs {
                    if !filter.is_empty() && !hfdl_matches(d, &filter) {
                        continue;
                    }
                    hfdl_message_row(ui, d);
                    shown += 1;
                }
                if shown == 0 {
                    let text = if msgs.is_empty() {
                        tr!("hfdl-no-acars-yet")
                    } else {
                        tr!("hfdl-no-decode-matches-filter")
                    };
                    ui.label(RichText::new(text).size(10.5).color(crate::theme::gray(120)));
                }
            });
    }

    /// The decode log, newest first, with a filter over it.
    fn hfdl_log_pane(&mut self, ui: &mut egui::Ui) {
        let filter = self.hfdl_filter.trim().to_ascii_uppercase();
        let hidden = self.hfdl_hidden_kinds;
        // The log is carried whole in every status snapshot, newest first —
        // shown in that order, as the manual says, with the latest at the top.
        let log = self.hfdl_status.as_ref().map(|s| s.log.as_slice()).unwrap_or(&[]);
        // What is left under the header, measured rather than assumed: the
        // header's real height is a font and a touch-metric question.
        let room = ui.available_height().max(48.0);
        egui::ScrollArea::vertical()
            .id_salt("hfdl-log")
            .max_height(room)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let mut shown = 0;
                for d in log {
                    if hidden & (1 << hfdl_kind_group(&d.kind)) != 0 {
                        continue;
                    }
                    if !filter.is_empty() && !hfdl_matches(d, &filter) {
                        continue;
                    }
                    hfdl_log_row(ui, d);
                    shown += 1;
                }
                if shown == 0 {
                    let text = if log.is_empty() {
                        tr!("hfdl-nothing-decoded-yet-ground-station")
                    } else {
                        tr!("hfdl-no-decode-matches-filter")
                    };
                    ui.label(RichText::new(text).size(10.5).color(crate::theme::gray(120)));
                }
            });
    }

    /// The aircraft as traffic for the 3D globe: every plot, the selected
    /// one's trail, a line to the ground station the channel belongs to, and
    /// a re-centering hint on the freshest fix (once per new decode).
    pub(in crate::app) fn hfdl_globe(&mut self) -> crate::solar3d::HfdlTraffic {
        let now = crate::time::now_unix();
        let stations: &[HfdlStation] =
            self.hfdl_status.as_ref().map(|s| s.stations.as_slice()).unwrap_or(&[]);
        let builtin = sdroxide_types::hfdl_builtin_stations();
        let featured = self.hfdl_map.selected.clone();
        let mut newest_at = 0_i64;
        let mut newest_ll = None;
        let planes = self
            .hfdl_map
            .plots()
            .map(|(k, p)| {
                if p.last_at > newest_at {
                    newest_at = p.last_at;
                    newest_ll = Some((p.lat, p.lon));
                }
                let is_featured = featured.as_ref() == Some(k);
                crate::solar3d::GlobePlane {
                    lat: p.lat,
                    lon: p.lon,
                    label: p.label.clone(),
                    featured: is_featured,
                    trail: if is_featured {
                        p.trail.iter().map(|t| (t.lat, t.lon)).collect()
                    } else {
                        Vec::new()
                    },
                    gs: hfdl_gs_site(stations, &builtin, p.freq_khz),
                    fade: (1.0
                        - (now - p.last_at) as f32 / crate::hfdl_map::PLOT_STALE_S as f32)
                        .clamp(0.25, 1.0),
                }
            })
            .collect::<Vec<_>>();
        // Point the globe at the freshest fix, once per new decode — not every
        // frame, or it would fight the operator's own orbiting.
        let center = if newest_at > self.hfdl_globe_centered_at {
            self.hfdl_globe_centered_at = newest_at;
            newest_ll
        } else {
            None
        };
        // The ground stations themselves, so the globe shows where the
        // network sits — the live table's positions first, the builtin
        // roster filling any gaps, dimmer the longer since one was heard.
        let mut stations_out: Vec<crate::solar3d::GlobeStation> = Vec::new();
        let mut seen_ids: Vec<u8> = Vec::new();
        for st in stations {
            if let (Some(lat), Some(lon)) = (st.lat, st.lon) {
                seen_ids.push(st.gs_id);
                let fade = if st.heard_at > 0 {
                    (1.0 - (now - st.heard_at) as f32 / crate::hfdl_map::PLOT_STALE_S as f32)
                        .clamp(0.35, 1.0)
                } else {
                    0.4
                };
                stations_out.push(crate::solar3d::GlobeStation {
                    lat,
                    lon,
                    label: st.name.split(',').next().unwrap_or(&st.name).trim().to_string(),
                    fade,
                });
            }
        }
        for st in &builtin {
            if seen_ids.contains(&st.gs_id) {
                continue;
            }
            if let (Some(lat), Some(lon)) = (st.lat, st.lon) {
                stations_out.push(crate::solar3d::GlobeStation {
                    lat,
                    lon,
                    label: st.name.split(',').next().unwrap_or(&st.name).trim().to_string(),
                    fade: 0.3,
                });
            }
        }
        crate::solar3d::HfdlTraffic {
            planes,
            stations: stations_out,
            center,
        }
    }

    /// The HFDL channels as waterfall marks inside `[lo, hi]` (Hz): the plan
    /// (the live system table's once heard, the builtin before) plus the
    /// operator's own saved channels. Clicking one switches to HFDL there.
    pub(in crate::app) fn hfdl_waterfall_marks(
        &self,
        lo: f64,
        hi: f64,
    ) -> Vec<crate::widgets::memories::MemMark> {
        let stations: &[HfdlStation] =
            self.hfdl_status.as_ref().map(|s| s.stations.as_slice()).unwrap_or(&[]);
        let builtin = sdroxide_types::hfdl_builtin_stations();
        let plan = hfdl_plan_khz(stations, &sdroxide_types::hfdl_builtin_plan_khz());
        let mut khz: Vec<u32> =
            plan.iter().copied().chain(self.hfdl_channels.iter().copied()).collect();
        khz.sort_unstable();
        khz.dedup();
        khz.into_iter()
            .filter(|&k| (lo..=hi).contains(&(f64::from(k) * 1e3)))
            .map(|k| crate::widgets::memories::MemMark {
                target: crate::widgets::memories::MarkTarget::Hfdl,
                freq_hz: f64::from(k) * 1e3,
                text: hfdl_mark_text(stations, &builtin, k),
                tag: "HFDL".into(),
            })
            .collect()
    }

    /// The aircraft map, fed by the app's plot table.
    fn hfdl_map_pane(&mut self, ui: &mut egui::Ui, now: i64, avail_h: f32) {
        let home = self.hfdl_home();
        // Every station with a position — from the table, built-in or received —
        // lit while it is being heard.
        let stations: Vec<crate::hfdl_map::MapStation> = self
            .hfdl_status
            .as_ref()
            .map(|s| s.stations.as_slice())
            .unwrap_or(&[])
            .iter()
            .filter_map(|s| {
                Some(crate::hfdl_map::MapStation {
                    id: s.gs_id,
                    name: s.name.clone(),
                    lat: s.lat?,
                    lon: s.lon?,
                    heard_age: s.is_fresh(now).then_some(now - s.heard_at),
                })
            })
            .collect();
        crate::hfdl_map::show(ui, &mut self.hfdl_map, home, &stations, now, avail_h);
    }

    /// The operator's own position, from the grid in the digital-mode setup —
    /// the same source the FT8, APRS and ADS-B maps use, so they never
    /// disagree about where the station is.
    fn hfdl_home(&self) -> Option<(f64, f64)> {
        let grid = self.digi_cfg_edit.my_grid.trim();
        (!grid.is_empty()).then(|| sdroxide_types::grid_to_latlon(grid)).flatten()
    }
}

/// The decoder's own state, as fixed-width slots so nothing reflows the header
/// when a number grows a digit. The aircraft count is the map's table, not the
/// status's: it outlives the log's rolling window.
///
/// One row. The slots were always sized to sit side by side, but the panel's
/// layout is vertical, so each allocation took a line of its own and the strip
/// came out as five short lines with the width of the panel empty beside them.
/// Wrapped here rather than at the call site so the function keeps its own
/// shape wherever it is used; `horizontal_wrapped` rather than `horizontal` so
/// a panel too narrow for all five folds them instead of running them off the
/// edge.
fn hfdl_status_strip(ui: &mut egui::Ui, status: Option<&HfdlStatus>, aircraft: usize) {
    ui.horizontal_wrapped(|ui| hfdl_status_slots(ui, status, aircraft));
}

fn hfdl_status_slots(ui: &mut egui::Ui, status: Option<&HfdlStatus>, aircraft: usize) {
    let (running, level, bursts, decodes) = match status {
        Some(s) => (s.running, Some(s.level_dbfs), s.bursts, s.decodes),
        None => (false, None, 0, 0),
    };
    // "OFF" is amber, not grey: with the lane building the waterfall and the
    // level meter regardless, an idle-looking word here was the only thing
    // saying the decoder was not running, and it read as "nothing on the
    // channel" instead of "not switched on" (issue #497). The word itself says
    // which: DECODING rather than a bare RUNNING/OFF.
    let (run_text, run_ink) = if running {
        (tr!("hfdl-decoding"), crate::theme::GREEN())
    } else {
        (tr!("hfdl-decoding-off"), crate::theme::HAZARD())
    };
    slot(ui, 108.0, &run_text, run_ink);
    let level_text = match level {
        Some(l) if l > -90.0 => format!("{l:.0} dBFS", l = l),
        _ => tr!("hfdl-dbfs").to_string(),
    };
    slot(ui, 76.0, &level_text, crate::theme::gray(150));
    slot(ui, 76.0, &tr!("hfdl-aircraft", aircraft = count(aircraft as u64)), crate::theme::CYAN());
    slot(ui, 64.0, &tr!("hfdl-bursts", bursts = count(bursts)), crate::theme::gray(150));
    slot(ui, 64.0, &tr!("hfdl-decodes-2", decodes = count(decodes)), crate::theme::gray(120));
}

/// One decoded event, as a row of the log: time, kind, the ground station it
/// names, the channel and the burst's signal report — then the payload, which
/// for a position record is the fix itself, and otherwise the parser's fields.
fn hfdl_log_row(ui: &mut egui::Ui, d: &HfdlDecode) {
    let (_, _, _, h, mi, s) = sdroxide_types::utc_ymd_hms(d.unix);
    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new(format!("{h:02}:{mi:02}:{s:02}"))
                .size(10.5)
                .color(crate::theme::gray(120)),
        );
        ui.label(RichText::new(&d.kind).size(10.5).color(crate::theme::CYAN()));
        if let Some(gs) = &d.gs {
            ui.label(RichText::new(gs).size(10.5).strong());
        }
        ui.label(
            RichText::new(format!("{e3:.3} MHz", e3 = d.freq_khz as f32 / 1e3))
                .size(10.5)
                .color(crate::theme::gray(150)),
        );
        if let Some(snr) = d.snr_db {
            ui.label(RichText::new(format!("{snr:.0} dB")).size(10.5).color(if snr >= 12.0 {
                crate::theme::GREEN()
            } else {
                crate::theme::YELLOW()
            }));
        }
        if let Some(fec) = d.fec_corrected.filter(|f| *f > 0) {
            ui.label(
                RichText::new(tr!("hfdl-fixed", fec = count(u64::from(fec))))
                    .size(10.5)
                    .color(crate::theme::gray(120)),
            );
        }
        // The position, where there is one, as the fix itself rather than the
        // JSON it arrived in.
        if let Some(fix) = &d.position {
            ui.label(
                RichText::new(format!("{:.4}, {:.4}", fix.lat, fix.lon))
                    .size(10.5)
                    .color(crate::theme::CYAN()),
            );
            ui.label(RichText::new(fix.label()).size(10.5).color(crate::theme::gray(150)));
        } else if let Some(a) = &d.acars {
            hfdl_acars_summary(ui, a);
        } else if !d.details.is_empty() && d.details != "null" {
            ui.label(
                RichText::new(tidy_details(&d.details)).size(10.0).color(crate::theme::gray(120)),
            );
        }
    });
}

/// A generic airliner, seen from above and drawn rather than bundled: HFDL
/// rarely says what type an aircraft is, so this stands for any of them.
fn hfdl_airliner_picture(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(137.0, 93.0), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4.0, crate::theme::gray(30));
    let c = rect.center();
    let ink = crate::theme::CYAN_DIM();
    // Drawn on a 76-point-wide grid, scaled to the slot.
    let k = rect.width() / 76.0;
    let pt = |x: f32, y: f32| egui::pos2(c.x + x * k, c.y + y * k);
    painter.line_segment([pt(-30.0, 0.0), pt(30.0, 0.0)], egui::Stroke::new(5.0 * k, ink));
    painter.circle_filled(pt(30.0, 0.0), 2.5 * k, ink);
    for side in [-1.0f32, 1.0] {
        let wing = vec![pt(6.0, 0.0), pt(-8.0, 21.0 * side), pt(-14.0, 21.0 * side), pt(-6.0, 0.0)];
        let tail =
            vec![pt(-22.0, 0.0), pt(-29.0, 9.0 * side), pt(-33.0, 9.0 * side), pt(-29.0, 0.0)];
        for poly in [wing, tail] {
            painter.add(egui::Shape::convex_polygon(poly, ink, egui::Stroke::NONE));
        }
    }
}

/// The ground station a channel belongs to, as a globe endpoint: the live
/// table first (it carries positions received over the air), the builtin
/// roster after. `None` where no station carrying the channel has a position.
fn hfdl_gs_site(stations: &[HfdlStation], builtin: &[HfdlStation], khz: u32) -> Option<(f64, f64)> {
    for s in hfdl_stations_on(stations, khz) {
        if let (Some(lat), Some(lon)) = (s.lat, s.lon) {
            return Some((lat, lon));
        }
    }
    for s in hfdl_stations_on(builtin, khz) {
        if let (Some(lat), Some(lon)) = (s.lat, s.lon) {
            return Some((lat, lon));
        }
    }
    None
}

/// A waterfall mark's label: the channel, then the first station carrying it
/// (live table preferred, builtin otherwise) and a count of any more.
fn hfdl_mark_text(stations: &[HfdlStation], builtin: &[HfdlStation], khz: u32) -> String {
    let live = hfdl_stations_on(stations, khz);
    let names: Vec<String> = if live.is_empty() {
        hfdl_stations_on(builtin, khz).iter().map(|s| s.name.split(',').next().unwrap_or(&s.name).to_string()).collect()
    } else {
        live.iter().map(|s| s.name.split(',').next().unwrap_or(&s.name).to_string()).collect()
    };
    match names.as_slice() {
        [] => format!("{khz}"),
        [one] => format!("{khz} {one}"),
        [first, rest @ ..] => format!("{khz} {first} +{}", rest.len()),
    }
}

/// The decode-type checkboxes over the log, in the order they are drawn.
pub(in crate::app) const HFDL_KIND_GROUPS: &[&str] =
    &["Squitter", "Logon", "Performance", "Freq data", "ACARS", "Systable", "Other"];

/// Which [`HFDL_KIND_GROUPS`] entry an xng event kind belongs to.
fn hfdl_kind_group(kind: &str) -> usize {
    match kind {
        "squitter" => 0,
        k if k.starts_with("logon") || k.starts_with("logoff") => 1,
        "performance-data" => 2,
        "frequency-data" => 3,
        "acars" => 4,
        k if k.starts_with("systable") => 5,
        _ => 6,
    }
}

/// Whether a decode matches the log's filter text: the kind, the ground station,
/// the channel, a position aircraft's label, or the raw payload.
fn hfdl_matches(d: &HfdlDecode, filter: &str) -> bool {
    d.kind.to_ascii_uppercase().contains(filter)
        || d.gs.as_deref().is_some_and(|g| g.to_ascii_uppercase().contains(filter))
        || format!("{:.3}", d.freq_khz as f32 / 1e3).contains(filter)
        || d.position.as_ref().is_some_and(|f| {
            f.label().to_ascii_uppercase().contains(filter)
                || f.icao.as_deref().is_some_and(|i| i.to_ascii_uppercase().contains(filter))
        })
        || d.acars.as_ref().is_some_and(|a| {
            [a.registration.as_str(), a.flight.as_str(), a.label.as_str(), a.text.as_str()]
                .iter()
                .any(|f| f.to_ascii_uppercase().contains(filter))
                || a.icao.as_deref().is_some_and(|i| i.to_ascii_uppercase().contains(filter))
                || a.decoded.as_deref().is_some_and(|x| x.to_ascii_uppercase().contains(filter))
        })
        || d.details.to_ascii_uppercase().contains(filter)
}

/// The payload JSON made readable: no braces, no quotes, one space after each
/// separator. The panel shows the fields xng parsed rather than pretty-printing
/// its structure, which at a glance is noise either way.
fn tidy_details(details: &str) -> String {
    details.trim().trim_start_matches('{').trim_end_matches('}').replace('"', "").replace(',', "  ")
}

/// A counter, short enough that it cannot outgrow its slot.
fn count(n: u64) -> String {
    if n < 10_000 {
        n.to_string()
    } else if n < 995_000 {
        format!("{:.0}k", n as f64 / 1e3)
    } else if n < 999_500_000 {
        format!("{:.1}M", n as f64 / 1e6)
    } else {
        format!("{:.2}G", n as f64 / 1e9)
    }
}

/// A readout in a slot of fixed width, so a number that grows a digit cannot
/// re-flow the header.
fn slot(ui: &mut egui::Ui, w: f32, text: &str, color: egui::Color32) {
    // At least `w`, so the slots stand still as the counts change, but never
    // narrower than the text: the widths were measured on English, and
    // „0 Dekodierungen“ was cut off after „0 Dekodie“ (HDZ 2026-11-08).
    let font = egui::FontId::monospace(10.5);
    let w = w.max(crate::chrome::text_width(ui, text, font.clone()) + 4.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(w, 16.0), egui::Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    ui.painter_at(rect).text(
        egui::pos2(rect.left(), rect.center().y),
        egui::Align2::LEFT_CENTER,
        text,
        font,
        color,
    );
}

/// Targets as typed — `a:1, b:2` — one per comma, trimmed, none empty.
fn split_targets(s: &str) -> Vec<String> {
    s.split(',').map(str::trim).filter(|t| !t.is_empty()).map(str::to_owned).collect()
}

/// What auto-follow says it is doing, as one line and its colour.
fn hfdl_follow_line(f: Option<&sdroxide_types::HfdlFollow>, now: i64) -> (String, egui::Color32) {
    use sdroxide_types::HfdlFollowState;
    match f {
        None => (tr!("hfdl-follow-starting").to_string(), crate::theme::gray(140)),
        Some(f) if f.state == HfdlFollowState::Parked => (
            tr!(
                "hfdl-follow-parked",
                mhz = f.band_mhz,
                station = f.station.clone().unwrap_or_default(),
                age = crate::hfdl_map::fmt_age(now - f.heard_at)
            )
            .to_string(),
            crate::theme::GREEN(),
        ),
        Some(f) => (
            tr!("hfdl-follow-listening", mhz = f.band_mhz, secs = (f.next_hop_at - now).max(0))
                .to_string(),
            crate::theme::YELLOW(),
        ),
    }
}

/// The left pane's tabs, as stored in the view state.
pub(in crate::app) const HFDL_TAB_DECODES: u8 = 0;
pub(in crate::app) const HFDL_TAB_STATIONS: u8 = 1;
pub(in crate::app) const HFDL_TAB_MESSAGES: u8 = 2;
pub(in crate::app) const HFDL_TAB_AIRCRAFT: u8 = 3;

/// The stations in the order the list shows them: those heard most recently
/// first, and the ones never heard (known only from the saved table) after,
/// by id.
fn hfdl_station_order(stations: &[HfdlStation]) -> Vec<&HfdlStation> {
    let mut v: Vec<&HfdlStation> = stations.iter().collect();
    v.sort_by_key(|s| (std::cmp::Reverse(s.heard_at), s.gs_id));
    v
}

/// What a channel chip says on hover: which ground stations the table gives
/// the channel to, and whether any is working it now.
fn hfdl_chip_hint(stations: &[HfdlStation], khz: u32, live: bool, now: i64) -> String {
    let on = hfdl_stations_on(stations, khz);
    if on.is_empty() {
        return if khz == 21_931 {
            tr!("hfdl-riverhead-northern-atlantic-north-america").to_string()
        } else {
            tr!("hfdl-hfdl-assigned-frequency").to_string()
        };
    }
    let names: Vec<&str> = on.iter().map(|s| s.name.as_str()).collect();
    let mut tip = tr!("hfdl-chip-stations", stations = names.join(", ")).to_string();
    if live {
        // The stations known to be working it, and how long ago that was heard.
        for s in &on {
            if s.working_khz(now).contains(&khz) {
                tip.push('\n');
                tip.push_str(
                    &tr!(
                        "hfdl-chip-working",
                        station = s.name.clone(),
                        age = crate::hfdl_map::fmt_age(now - s.heard_at.max(s.active_at))
                    )
                    .to_string(),
                );
            }
        }
    }
    tip
}

/// One ground station in the stations list: its name and how recently and how
/// well it was heard, then its channels. Returns a channel the operator clicked.
fn hfdl_station_row(ui: &mut egui::Ui, s: &HfdlStation, now: i64, cur_khz: u32) -> Option<u32> {
    let mut picked = None;
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(&s.name).size(11.0).strong());
        if s.heard_at > 0 {
            let fresh = s.is_fresh(now);
            ui.label(
                RichText::new(tr!(
                    "hfdl-station-heard",
                    age = crate::hfdl_map::fmt_age(now - s.heard_at),
                    mhz = format!("{:.3}", s.heard_khz as f32 / 1e3)
                ))
                .size(10.5)
                .color(if fresh {
                    crate::theme::GREEN()
                } else {
                    crate::theme::gray(120)
                }),
            );
            if let Some(snr) = s.snr_db {
                ui.label(RichText::new(format!("{snr:.0} dB")).size(10.5).color(if snr >= 12.0 {
                    crate::theme::GREEN()
                } else {
                    crate::theme::YELLOW()
                }));
            }
            if s.squitters > 0 {
                ui.label(
                    RichText::new(tr!("hfdl-station-squitters", n = count(u64::from(s.squitters))))
                        .size(10.5)
                        .color(crate::theme::gray(120)),
                );
            }
        } else {
            ui.label(
                RichText::new(tr!("hfdl-station-not-heard"))
                    .size(10.5)
                    .color(crate::theme::gray(100)),
            );
        }
    });
    ui.horizontal_wrapped(|ui| {
        ui.add_space(10.0);
        if s.has_table() {
            let working = s.working_khz(now);
            for f in &s.freqs {
                let khz = f.khz();
                let live = working.contains(&khz);
                let mut t = RichText::new(format!("{:.3}", khz as f32 / 1e3)).size(10.5);
                t = if live {
                    t.color(crate::theme::GREEN())
                } else {
                    t.color(crate::theme::gray(130))
                };
                if khz == cur_khz {
                    t = t.underline().strong();
                }
                let resp = ui
                    .add(egui::Label::new(t).sense(egui::Sense::click()))
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(tr!(
                        "hfdl-station-channel-hint",
                        mhz = format!("{:.3}", khz as f32 / 1e3)
                    ));
                if resp.clicked() {
                    picked = Some(khz);
                }
            }
        } else {
            ui.label(
                RichText::new(tr!("hfdl-station-channels-unknown"))
                    .size(10.0)
                    .color(crate::theme::gray(100)),
            );
        }
    });
    ui.add_space(3.0);
    picked
}

/// The ACARS message in a decode-log row: who, the label, and a short lead of
/// what it says (the whole of it is on the messages tab).
fn hfdl_acars_summary(ui: &mut egui::Ui, a: &HfdlAcars) {
    const LEAD: usize = 110;
    ui.label(RichText::new(hfdl_direction(a)).size(10.5).color(crate::theme::CYAN()));
    ui.label(RichText::new(a.who()).size(10.5).strong());
    ui.label(RichText::new(format!("[{}]", a.label)).size(10.5).color(crate::theme::gray(150)));
    let lead = match &a.decoded {
        Some(d) => d.clone(),
        None => hfdl_lead(&a.one_line(), LEAD),
    };
    ui.label(RichText::new(lead).size(10.0).color(crate::theme::gray(130)));
}

/// `↓` for an aircraft's message, `↑` for a ground station's.
fn hfdl_direction(a: &HfdlAcars) -> &'static str {
    if a.downlink { "↓" } else { "↑" }
}

/// `text` cut to at most `max` characters, with an ellipsis when it was.
fn hfdl_lead(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// One ACARS message on the messages tab: a line saying when, from whom, what
/// kind and how well it was received, then what the application layer made of
/// it, then the text.
fn hfdl_message_row(ui: &mut egui::Ui, d: &HfdlDecode) {
    let Some(a) = &d.acars else { return };
    let (_, _, _, h, mi, s) = sdroxide_types::utc_ymd_hms(d.unix);
    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new(format!("{h:02}:{mi:02}:{s:02}"))
                .size(10.5)
                .color(crate::theme::gray(120)),
        );
        ui.label(RichText::new(hfdl_direction(a)).size(11.0).color(crate::theme::CYAN()))
            .on_hover_text(if a.downlink {
                tr!("hfdl-acars-downlink")
            } else {
                tr!("hfdl-acars-uplink")
            });
        let who = a.who();
        if !who.is_empty() {
            ui.label(RichText::new(who).size(11.0).strong());
        }
        if !a.flight.trim().is_empty() && a.registration.trim() != a.flight.trim() {
            ui.label(RichText::new(a.flight.trim()).size(10.5).color(crate::theme::gray(160)));
        }
        let label = match &a.sublabel {
            Some(sub) => format!("{}/{sub}", a.label),
            None => a.label.clone(),
        };
        let r = ui.label(RichText::new(label).size(10.5).color(crate::theme::CYAN_DIM()));
        if let Some(name) = hfdl_acars_label_name(&a.label) {
            r.on_hover_text(name);
        }
        ui.label(
            RichText::new(format!("{:.3} MHz", d.freq_khz as f32 / 1e3))
                .size(10.5)
                .color(crate::theme::gray(130)),
        );
        if let Some(snr) = d.snr_db {
            ui.label(RichText::new(format!("{snr:.0} dB")).size(10.5).color(if snr >= 12.0 {
                crate::theme::GREEN()
            } else {
                crate::theme::YELLOW()
            }));
        }
        if !a.crc_ok {
            ui.label(
                RichText::new(tr!("hfdl-acars-crc-bad")).size(10.5).color(crate::theme::HAZARD()),
            )
            .on_hover_text(tr!("hfdl-acars-crc-bad-hint"));
        }
        if a.more {
            ui.label(
                RichText::new(tr!("hfdl-acars-more")).size(10.5).color(crate::theme::gray(120)),
            )
            .on_hover_text(tr!("hfdl-acars-more-hint"));
        }
    });
    if let Some(name) = hfdl_acars_label_name(&a.label)
        && a.decoded.is_none()
    {
        ui.horizontal(|ui| {
            ui.add_space(10.0);
            ui.label(RichText::new(name).size(10.0).color(crate::theme::gray(110)));
        });
    }
    if let Some(dec) = &a.decoded {
        ui.horizontal_wrapped(|ui| {
            ui.add_space(10.0);
            ui.label(RichText::new(dec).size(10.5).color(crate::theme::CYAN()));
        });
    }
    let text = a.one_line();
    if !text.is_empty() {
        ui.horizontal_wrapped(|ui| {
            ui.add_space(10.0);
            ui.label(RichText::new(text).monospace().size(10.5).color(crate::theme::gray(190)));
        });
    }
    ui.add_space(3.0);
}

/// What clicking the aircraft table asked for.
#[derive(Debug, Clone, PartialEq)]
enum AircraftAction {
    None,
    /// Blink (and select) the aircraft's plot on the map, by the map's key.
    Blink(String, Option<u8>),
    /// Filter the decode log to this text and show it.
    Filter(String),
    /// Sort by this column.
    Sort(u8),
}

/// The aircraft table's sortable columns, as stored in the view state.
const AIRCRAFT_COL_HEARD: u8 = 0;
const AIRCRAFT_COL_REG: u8 = 1;
const AIRCRAFT_COL_FLIGHT: u8 = 2;
const AIRCRAFT_COL_GS: u8 = 3;
const AIRCRAFT_COL_MHZ: u8 = 4;
const AIRCRAFT_COL_SNR: u8 = 5;
const AIRCRAFT_COL_MSGS: u8 = 6;
const AIRCRAFT_COL_DIST: u8 = 7;
const AIRCRAFT_COL_TRK: u8 = 8;
const AIRCRAFT_COL_SPD: u8 = 9;

/// The aircraft table's type sizes, in points. The table is the pane people
/// read at a glance across a desk, not a log to skim, so it is set larger than
/// the decode log's 10.5: the registration and the arrow a point and a half
/// above the body, the headings between, the last message (monospace, and the
/// widest thing in the row) a half-point under it.
const AIRCRAFT_NAME_PT: f32 = 13.0;
const AIRCRAFT_BODY_PT: f32 = 12.0;
const AIRCRAFT_HEAD_PT: f32 = 11.0;
const AIRCRAFT_LAST_PT: f32 = 11.5;

/// The least the last-message column is given, however narrow the pane: below
/// this the table scrolls sideways rather than squeeze the message to nothing.
const AIRCRAFT_LAST_MIN_W: f32 = 150.0;

/// Where the table sits in its pane, so its last column can take what the
/// fixed ones leave.
/// How far the aircraft's last position is from `home`, in km.
fn hfdl_aircraft_km(a: &HfdlAircraft, home: Option<(f64, f64)>) -> Option<f64> {
    let (lat, lon) = a.lat.zip(a.lon)?;
    home.map(|h| sdroxide_types::distance_km(h, (lat, lon)))
}

/// The station's town, for a narrow cell: `Riverhead, New York` → `Riverhead`.
fn hfdl_short_gs(name: &str) -> &str {
    name.split(',').next().unwrap_or(name).trim()
}

/// The aircraft in the order the table shows them. An aircraft with no value
/// in the sorted column (no position for a distance, no station) goes last
/// whichever way it runs, and ties break by who was heard last.
fn hfdl_aircraft_sorted(
    fleet: &[HfdlAircraft],
    col: u8,
    asc: bool,
    home: Option<(f64, f64)>,
) -> Vec<&HfdlAircraft> {
    use std::cmp::Ordering;
    let text = |s: &Option<String>| s.as_deref().map(|t| t.trim().to_ascii_uppercase());
    let cmp = |a: &HfdlAircraft, b: &HfdlAircraft| -> Option<Ordering> {
        match col {
            AIRCRAFT_COL_REG => {
                text(&a.registration).zip(text(&b.registration)).map(|(x, y)| x.cmp(&y))
            }
            AIRCRAFT_COL_FLIGHT => text(&a.flight).zip(text(&b.flight)).map(|(x, y)| x.cmp(&y)),
            AIRCRAFT_COL_GS => text(&a.gs).zip(text(&b.gs)).map(|(x, y)| x.cmp(&y)),
            AIRCRAFT_COL_MHZ => Some(a.freq_khz.cmp(&b.freq_khz)),
            AIRCRAFT_COL_SNR => a.snr_db.zip(b.snr_db).map(|(x, y)| x.total_cmp(&y)),
            AIRCRAFT_COL_MSGS => Some(a.msgs.cmp(&b.msgs)),
            AIRCRAFT_COL_DIST => hfdl_aircraft_km(a, home)
                .zip(hfdl_aircraft_km(b, home))
                .map(|(x, y)| x.total_cmp(&y)),
            AIRCRAFT_COL_TRK => {
                a.calc_track_deg.zip(b.calc_track_deg).map(|(x, y)| x.total_cmp(&y))
            }
            AIRCRAFT_COL_SPD => a.calc_speed_kt.zip(b.calc_speed_kt).map(|(x, y)| x.total_cmp(&y)),
            _ => Some(a.last_heard.cmp(&b.last_heard)),
        }
    };
    let has = |a: &HfdlAircraft| match col {
        AIRCRAFT_COL_REG => a.registration.is_some(),
        AIRCRAFT_COL_FLIGHT => a.flight.is_some(),
        AIRCRAFT_COL_GS => a.gs.is_some(),
        AIRCRAFT_COL_SNR => a.snr_db.is_some(),
        AIRCRAFT_COL_DIST => hfdl_aircraft_km(a, home).is_some(),
        AIRCRAFT_COL_TRK => a.calc_track_deg.is_some(),
        AIRCRAFT_COL_SPD => a.calc_speed_kt.is_some(),
        _ => true,
    };
    let mut v: Vec<&HfdlAircraft> = fleet.iter().collect();
    v.sort_by(|a, b| {
        // Empty cells last, in either direction.
        match (has(a), has(b)) {
            (true, false) => return Ordering::Less,
            (false, true) => return Ordering::Greater,
            _ => {}
        }
        let o = cmp(a, b).unwrap_or(Ordering::Equal);
        let o = if asc { o } else { o.reverse() };
        o.then(b.last_heard.cmp(&a.last_heard))
    });
    v
}

/// Fixed column widths of the aircraft table — every column sized to what it
/// shows, and the same in the pinned header as in the rows, so the two never
/// drift apart. The last column (the message text) takes what is left.
const AIRCRAFT_ROW_H: f32 = 68.0;
const ACW_ARROW: f32 = 22.0;
const ACW_IMG: f32 = 100.0;
const ACW_REG: f32 = 78.0;
const ACW_FLIGHT: f32 = 62.0;
const ACW_HEARD: f32 = 54.0;
const ACW_GS: f32 = 82.0;
const ACW_MHZ: f32 = 48.0;
const ACW_SNR: f32 = 30.0;
const ACW_MSGS: f32 = 40.0;
const ACW_DIST: f32 = 50.0;
const ACW_TRK: f32 = 46.0;
const ACW_SPD: f32 = 44.0;
const ACW_FIXED: f32 = ACW_ARROW
    + ACW_IMG
    + ACW_REG
    + ACW_FLIGHT
    + ACW_HEARD
    + ACW_GS
    + ACW_MHZ
    + ACW_SNR
    + ACW_MSGS
    + ACW_DIST
    + ACW_TRK
    + ACW_SPD;

/// The columns' x offsets inside the table strip, cumulative over the fixed
/// widths. Every cell of the table — header and rows alike — is placed at an
/// absolute position worked out from this one table, because nothing the
/// layout engine decides about cursor advancement can then drift the rows
/// against the header: positions are exact by construction.
const ACOL_X: [f32; 12] = [
    0.0,
    ACW_ARROW,
    ACW_ARROW + ACW_IMG,
    ACW_ARROW + ACW_IMG + ACW_REG,
    ACW_ARROW + ACW_IMG + ACW_REG + ACW_FLIGHT,
    ACW_ARROW + ACW_IMG + ACW_REG + ACW_FLIGHT + ACW_HEARD,
    ACW_ARROW + ACW_IMG + ACW_REG + ACW_FLIGHT + ACW_HEARD + ACW_GS,
    ACW_ARROW + ACW_IMG + ACW_REG + ACW_FLIGHT + ACW_HEARD + ACW_GS + ACW_MHZ,
    ACW_ARROW + ACW_IMG + ACW_REG + ACW_FLIGHT + ACW_HEARD + ACW_GS + ACW_MHZ + ACW_SNR,
    ACW_ARROW + ACW_IMG + ACW_REG + ACW_FLIGHT + ACW_HEARD + ACW_GS + ACW_MHZ + ACW_SNR + ACW_MSGS,
    ACW_ARROW
        + ACW_IMG
        + ACW_REG
        + ACW_FLIGHT
        + ACW_HEARD
        + ACW_GS
        + ACW_MHZ
        + ACW_SNR
        + ACW_MSGS
        + ACW_DIST,
    ACW_ARROW
        + ACW_IMG
        + ACW_REG
        + ACW_FLIGHT
        + ACW_HEARD
        + ACW_GS
        + ACW_MHZ
        + ACW_SNR
        + ACW_MSGS
        + ACW_DIST
        + ACW_TRK,
];
const ACOL_W: [f32; 12] = [
    ACW_ARROW, ACW_IMG, ACW_REG, ACW_FLIGHT, ACW_HEARD, ACW_GS, ACW_MHZ, ACW_SNR, ACW_MSGS,
    ACW_DIST, ACW_TRK, ACW_SPD,
];

/// Text centered — both ways — inside an absolute cell rectangle, truncated
/// with an ellipsis rather than wrapped or clipped mid-glyph.
fn acell_at(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    text: impl Into<String>,
    size: f32,
    color: egui::Color32,
) -> egui::Response {
    ui.put(rect, egui::Label::new(RichText::new(text.into()).size(size).color(color)).truncate())
}

/// The strip for one line of the table, allocated at the pane's full width:
/// the rectangle every absolute cell position is then measured from.
fn acraft_strip(ui: &mut egui::Ui, pane_w: f32, h: f32) -> egui::Rect {
    let total = pane_w.max(ACW_FIXED + AIRCRAFT_LAST_MIN_W);
    ui.allocate_exact_size(egui::vec2(total, h), egui::Sense::hover()).0
}

/// The cell rectangle for column `i` within a strip starting at `origin`.
fn acol_rect(origin: egui::Pos2, i: usize, h: f32) -> egui::Rect {
    egui::Rect::from_min_size(
        egui::pos2(origin.x + ACOL_X[i], origin.y),
        egui::vec2(ACOL_W[i], h),
    )
}

/// The table's pinned header, every label centered in the same absolute cell
/// rectangles the rows use. Returns the column clicked to sort by.
fn hfdl_aircraft_header(ui: &mut egui::Ui, sorted: u8, asc: bool, pane_w: f32) -> Option<u8> {
    let mut clicked = None;
    let strip = acraft_strip(ui, pane_w, 18.0);
    let origin = strip.min;
    for (i, col, label) in [
        (2usize, AIRCRAFT_COL_REG, tr!("hfdl-col-reg")),
        (3, AIRCRAFT_COL_FLIGHT, tr!("hfdl-col-flight")),
        (4, AIRCRAFT_COL_HEARD, tr!("hfdl-col-heard")),
        (5, AIRCRAFT_COL_GS, tr!("hfdl-col-station")),
        (6, AIRCRAFT_COL_MHZ, tr!("hfdl-col-mhz")),
        (7, AIRCRAFT_COL_SNR, tr!("hfdl-col-snr")),
        (8, AIRCRAFT_COL_MSGS, tr!("hfdl-col-msgs")),
        (9, AIRCRAFT_COL_DIST, tr!("hfdl-col-dist")),
        (10, AIRCRAFT_COL_TRK, tr!("hfdl-col-calc-trk")),
        (11, AIRCRAFT_COL_SPD, tr!("hfdl-col-calc-kt")),
    ] {
        let arrow = if col != sorted {
            ""
        } else if asc {
            " ▲"
        } else {
            " ▼"
        };
        let ink = if col == sorted { crate::theme::CYAN() } else { crate::theme::CYAN_DIM() };
        let r = ui.put(
            acol_rect(origin, i, 18.0),
            egui::Label::new(
                RichText::new(format!("{label}{arrow}")).size(AIRCRAFT_HEAD_PT).strong().color(ink),
            )
            .sense(egui::Sense::click())
            .truncate(),
        );
        // The calculated columns say so on hover too: they are not data the
        // aircraft sent.
        let hint = if matches!(col, AIRCRAFT_COL_TRK | AIRCRAFT_COL_SPD) {
            format!("{}
{}", tr!("hfdl-col-calc-hint"), tr!("hfdl-aircraft-sort-hint"))
        } else {
            tr!("hfdl-aircraft-sort-hint").to_string()
        };
        if r.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(hint).clicked() {
            clicked = Some(col);
        }
    }
    let last_w = (pane_w - ACW_FIXED).max(AIRCRAFT_LAST_MIN_W);
    acell_at(
        ui,
        egui::Rect::from_min_size(
            egui::pos2(origin.x + ACOL_X[11] + ACW_SPD, origin.y),
            egui::vec2(last_w, 18.0),
        ),
        tr!("hfdl-col-last").to_string(),
        AIRCRAFT_HEAD_PT,
        crate::theme::CYAN_DIM(),
    );
    clicked
}

/// The calculated course and speed cells' text: `≈072°` and `≈465`, or empty
/// where there is no estimate.
fn hfdl_calc_cells(a: &HfdlAircraft) -> (String, String) {
    (
        a.calc_track_deg
            .map_or(String::new(), |t| format!("≈{:03}°", (t.round() as i32).rem_euclid(360))),
        a.calc_speed_kt.map_or(String::new(), |k| format!("≈{k:.0}")),
    )
}

/// What a position cell's tooltip says: where it last said it was, how long
/// ago, and — from our own position, where we have one — how far and which way.
fn hfdl_aircraft_where(a: &HfdlAircraft, now: i64, home: Option<(f64, f64)>) -> Option<String> {
    let (lat, lon) = a.lat.zip(a.lon)?;
    let mut out = tr!(
        "hfdl-aircraft-position",
        lat = format!("{lat:.3}"),
        lon = format!("{lon:.3}"),
        age = crate::hfdl_map::fmt_age(now - a.fix_at)
    )
    .to_string();
    if let Some(h) = home {
        let km = sdroxide_types::distance_km(h, (lat, lon));
        let bear = sdroxide_types::bearing_deg(h, (lat, lon));
        out.push_str(" · ");
        out.push_str(&tr!(
            "hfdl-aircraft-from-you",
            km = format!("{km:.0}"),
            bearing = format!("{bear:.0}")
        ));
    }
    Some(out)
}

/// One aircraft as a row of the table, every cell placed at the absolute
/// position the shared column table gives it — the same rectangles the pinned
/// header uses, so the two cannot drift. The strip is exactly AIRCRAFT_ROW_H
/// tall, which is what makes the scroll pitch an exact constant.
fn hfdl_aircraft_row(
    ui: &mut egui::Ui,
    a: &HfdlAircraft,
    now: i64,
    home: Option<(f64, f64)>,
    plotted: bool,
    selected: bool,
    pane_w: f32,
    photo: Option<&crate::aircraft_photo::Photo>,
) -> AircraftAction {
    let mut action = AircraftAction::None;
    let dim = crate::theme::gray(130);
    let fine = crate::theme::gray(190);
    let strip = acraft_strip(ui, pane_w, AIRCRAFT_ROW_H);
    let origin = strip.min;

    // Log arrow: filter the decode log to this aircraft.
    let filter = a.filter_text();
    let arrow_text = if filter.is_empty() { "" } else { "▸" };
    let arrow = ui.put(
        acol_rect(origin, 0, AIRCRAFT_ROW_H),
        egui::Label::new(
            RichText::new(arrow_text).size(AIRCRAFT_NAME_PT).color(crate::theme::CYAN_DIM()),
        )
        .sense(if filter.is_empty() { egui::Sense::hover() } else { egui::Sense::click() })
        .truncate(),
    );
    if !filter.is_empty()
        && arrow
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(tr!("hfdl-aircraft-filter-hint"))
            .clicked()
    {
        action = AircraftAction::Filter(filter);
    }

    // The photograph, centered in its own column: the readable resolution is
    // the hover blowup.
    if let Some(photo) = photo {
        ui.put(
            acol_rect(origin, 1, AIRCRAFT_ROW_H),
            egui::Image::new(&photo.texture).fit_to_exact_size(egui::vec2(96.0, 64.0)).corner_radius(2.0),
        )
        .on_hover_ui(|ui| {
            ui.add(
                egui::Image::new(&photo.texture)
                    .fit_to_exact_size(egui::vec2(480.0, 320.0))
                    .corner_radius(3.0),
            );
            ui.label(format!("© {} — planespotters.net", photo.photographer));
        });
    }

    // Registration — or the best name there is, dimmer — blinks the plot.
    let (reg, reg_known) = match (&a.registration, &a.icao) {
        (Some(r), _) => (r.trim().to_string(), true),
        (None, Some(i)) => (i.clone(), false),
        (None, None) => (a.label(), false),
    };
    let ink = if selected {
        crate::theme::CYAN()
    } else if a.logged_off {
        crate::theme::gray(110)
    } else if reg_known {
        crate::theme::gray(235)
    } else {
        crate::theme::gray(160)
    };
    let mut text = RichText::new(reg).size(AIRCRAFT_NAME_PT).strong().color(ink);
    if a.logged_off {
        text = text.strikethrough();
    }
    let r = ui.put(
        acol_rect(origin, 2, AIRCRAFT_ROW_H),
        egui::Label::new(text)
            .sense(if plotted { egui::Sense::click() } else { egui::Sense::hover() })
            .truncate(),
    );
    // The hand only where a click does something: an aircraft with no plot has
    // nothing to blink.
    let r = if plotted { r.on_hover_cursor(egui::CursorIcon::PointingHand) } else { r };
    let mut tip = String::new();
    if let Some(i) = &a.icao {
        tip.push_str(&format!("ICAO {i}\n"));
    }
    if a.logged_off {
        tip.push_str(&tr!("hfdl-aircraft-logged-off"));
        tip.push('\n');
    }
    tip.push_str(&if plotted {
        tr!("hfdl-aircraft-blink-hint").to_string()
    } else {
        tr!("hfdl-aircraft-no-position-hint").to_string()
    });
    if r.on_hover_text(tip).clicked()
        && plotted
        && let Some(k) = &a.map_key
    {
        action = AircraftAction::Blink(k.clone(), a.gs_id);
    }

    acell_at(
        ui,
        acol_rect(origin, 3, AIRCRAFT_ROW_H),
        a.flight.as_deref().unwrap_or("").trim(),
        AIRCRAFT_BODY_PT,
        fine,
    );

    let (_, _, _, h, mi, sec) = sdroxide_types::utc_ymd_hms(a.last_heard);
    let age = now - a.last_heard;
    acell_at(
        ui,
        acol_rect(origin, 4, AIRCRAFT_ROW_H),
        crate::hfdl_map::fmt_age(age),
        AIRCRAFT_BODY_PT,
        if age < 300 { crate::theme::GREEN() } else { dim },
    )
    .on_hover_text(format!("{h:02}:{mi:02}:{sec:02} UTC"));

    acell_at(ui, acol_rect(origin, 5, AIRCRAFT_ROW_H), a.gs.as_deref().map_or("", hfdl_short_gs), AIRCRAFT_BODY_PT, fine)
        .on_hover_text(a.gs.as_deref().unwrap_or(""));
    acell_at(
        ui,
        acol_rect(origin, 6, AIRCRAFT_ROW_H),
        format!("{:.3}", a.freq_khz as f32 / 1e3),
        AIRCRAFT_BODY_PT,
        dim,
    );
    acell_at(
        ui,
        acol_rect(origin, 7, AIRCRAFT_ROW_H),
        a.snr_db.map_or(String::new(), |v| format!("{v:.0}")),
        AIRCRAFT_BODY_PT,
        match a.snr_db {
            Some(v) if v >= 12.0 => crate::theme::GREEN(),
            Some(_) => crate::theme::YELLOW(),
            None => dim,
        },
    );
    acell_at(ui, acol_rect(origin, 8, AIRCRAFT_ROW_H), count(u64::from(a.msgs)), AIRCRAFT_BODY_PT, dim);

    let dist = acell_at(
        ui,
        acol_rect(origin, 9, AIRCRAFT_ROW_H),
        hfdl_aircraft_km(a, home).map_or(String::new(), |km| format!("{km:.0}")),
        AIRCRAFT_BODY_PT,
        crate::theme::CYAN_DIM(),
    );
    if let Some(w) = hfdl_aircraft_where(a, now, home) {
        dist.on_hover_text(w);
    }

    // Calculated, not reported: marked "≈" in the cell, and the tooltip says
    // how.
    let (trk, kt) = hfdl_calc_cells(a);
    for (t, i) in [(trk, 10usize), (kt, 11)] {
        acell_at(ui, acol_rect(origin, i, AIRCRAFT_ROW_H), t, AIRCRAFT_BODY_PT, crate::theme::gray(170))
            .on_hover_text(tr!("hfdl-col-calc-hint"));
    }

    // The last message takes the width left over: what it said, or — for an
    // aircraft that has sent no ACARS — only what kind of event was last
    // heard from it, dimmer.
    let last_w = (pane_w - ACW_FIXED).max(AIRCRAFT_LAST_MIN_W);
    let last_rect = egui::Rect::from_min_size(
        egui::pos2(origin.x + ACOL_X[11] + ACW_SPD, origin.y),
        egui::vec2(last_w, AIRCRAFT_ROW_H),
    );
    match &a.last_text {
        Some(t) => {
            acell_at(ui, last_rect, t.as_str(), AIRCRAFT_LAST_PT, crate::theme::gray(200))
                .on_hover_text(t.as_str());
        }
        None => {
            acell_at(ui, last_rect, a.last_kind.as_str(), AIRCRAFT_LAST_PT, crate::theme::gray(100));
        }
    }
    action
}

/// Save the channel in force as one of the operator's own chips, keeping the
/// list sorted and refusing a channel already on it — so the file is written
/// only on a real edit and the chip row does not reshuffle under the pointer.
fn add_hfdl_channel(list: &mut Vec<u32>, khz: u32) -> bool {
    if list.contains(&khz) {
        return false;
    }
    list.push(khz);
    list.sort_unstable();
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use sdroxide_types::{HFDL_DEFAULT_HZ, HfdlFix, HfdlStationFreq};

    /// Saving the channel in force is idempotent and keeps the chips sorted, so
    /// the file is only written on a real edit and the row does not reshuffle.
    #[test]
    fn saving_a_channel_is_idempotent_and_sorted() {
        let mut list = Vec::new();
        assert!(add_hfdl_channel(&mut list, 11_184));
        assert!(add_hfdl_channel(&mut list, 5_451));
        assert!(add_hfdl_channel(&mut list, 8_843));
        assert_eq!(list, vec![5_451, 8_843, 11_184]);
        assert!(!add_hfdl_channel(&mut list, 8_843), "the same channel changes nothing");
        assert_eq!(list, vec![5_451, 8_843, 11_184]);
    }

    fn dec(kind: &str, gs: Option<&str>) -> HfdlDecode {
        HfdlDecode {
            unix: 1_700_000_000,
            kind: kind.to_string(),
            gs: gs.map(|s| s.to_string()),
            freq_khz: 21_931,
            snr_db: Some(14.5),
            freq_skew_hz: None,
            fec_corrected: None,
            details: r#"{"aircraft":"A9C-DM"}"#.to_string(),
            position: None,
            acars: None,
        }
    }

    /// The status slots are sized to sit side by side, but a panel lays out
    /// vertically — so without a horizontal layout each took a line of its own
    /// and the header came out five lines tall with the panel's width empty
    /// beside it. Measured, because "it looks right" is what let it ship.
    #[test]
    fn the_status_strip_is_one_row() {
        let status = HfdlStatus {
            running: true,
            level_dbfs: -59.0,
            bursts: 30,
            decodes: 44,
            ..Default::default()
        };
        let mut tall = 0.0;
        egui::__run_test_ui(|ui| {
            let before = ui.min_rect().height();
            hfdl_status_strip(ui, Some(&status), 3);
            tall = ui.min_rect().height() - before;
        });
        // One row of 16pt slots, plus whatever the style puts around it. Five
        // rows could not fit under this however the spacing is set.
        assert!(tall > 0.0, "the strip drew nothing, so this measures nothing");
        assert!(tall < 40.0, "the status strip is {tall} points tall — it has stacked again");
    }

    fn gs(id: u8, name: &str, khz: &[u32], heard_at: i64) -> HfdlStation {
        let mut s = HfdlStation::new(id, Some(name));
        s.freqs = khz
            .iter()
            .enumerate()
            .map(|(i, k)| HfdlStationFreq { freq_hz: k * 1000, slot: i as u8, active: false })
            .collect();
        s.heard_at = heard_at;
        s
    }

    /// The most recently heard station leads; the ones never heard follow by id.
    #[test]
    fn the_stations_list_leads_with_the_latest_heard() {
        let list = [
            gs(7, "Shannon", &[], 0),
            gs(4, "Riverhead", &[], 900),
            gs(2, "Molokai", &[], 0),
            gs(3, "Reykjavik", &[], 950),
        ];
        let ids: Vec<u8> = hfdl_station_order(&list).iter().map(|s| s.gs_id).collect();
        assert_eq!(ids, vec![3, 4, 2, 7]);
    }

    #[test]
    fn a_chip_names_the_stations_that_use_its_channel() {
        let mut riverhead = gs(4, "Riverhead", &[5_451, 21_931], 1_000);
        riverhead.heard_khz = 21_931;
        let list = [riverhead, gs(7, "Shannon", &[3_455, 5_451], 0)];
        // Two stations carry 5 451 kHz; neither is known to be working it yet.
        let tip = hfdl_chip_hint(&list, 5_451, false, 1_010);
        assert!(tip.contains("Riverhead") && tip.contains("Shannon"), "{tip}");
        assert!(!tip.contains("working"), "{tip}");
        // Riverhead was just heard on 21 931 kHz: the hint says so.
        let tip = hfdl_chip_hint(&list, 21_931, true, 1_010);
        assert!(tip.contains("Riverhead") && tip.contains("working"), "{tip}");
        // A channel the table does not give to anyone falls back to the plain text.
        assert_eq!(hfdl_chip_hint(&list, 9_999, false, 1_010), tr!("hfdl-hfdl-assigned-frequency"));
    }

    /// A station row is two lines of wrapped labels, not one tall stack — with
    /// the whole 20-channel table of a busy station it must not run away.
    #[test]
    fn a_station_row_stays_compact_and_reports_a_clicked_channel() {
        let mut s =
            gs(4, "Riverhead, New York", &[2_941, 5_451, 8_912, 11_184, 13_306, 17_919], 990);
        s.heard_khz = 8_912;
        s.snr_db = Some(14.0);
        s.squitters = 6;
        let mut tall = 0.0;
        let mut picked = Some(0);
        egui::__run_test_ui(|ui| {
            let before = ui.min_rect().height();
            picked = hfdl_station_row(ui, &s, 1_000, 8_912);
            tall = ui.min_rect().height() - before;
        });
        assert_eq!(picked, None, "nothing was clicked");
        assert!(tall > 0.0 && tall < 90.0, "a station row is {tall} points tall");
    }

    #[test]
    fn a_station_without_a_table_says_its_channels_are_unknown() {
        let s = gs(4, "Riverhead", &[], 0);
        let mut tall = 0.0;
        egui::__run_test_ui(|ui| {
            let before = ui.min_rect().height();
            let _ = hfdl_station_row(ui, &s, 1_000, 21_931);
            tall = ui.min_rect().height() - before;
        });
        assert!(tall > 0.0, "a station with nothing known still gets a row");
    }

    fn msg(text: &str, decoded: Option<&str>) -> HfdlDecode {
        let mut d = dec("acars", None);
        d.details = r#"{"who":{"dir":"downlink"}}"#.into();
        d.acars = Some(HfdlAcars {
            downlink: true,
            registration: "N123AB".into(),
            flight: "UAL012".into(),
            label: "H1".into(),
            text: text.into(),
            crc_ok: true,
            decoded: decoded.map(str::to_owned),
            ..Default::default()
        });
        d
    }

    /// An ACARS message is found by its aircraft, its label and its words — not
    /// only by the link-layer envelope the log used to show.
    #[test]
    fn the_filter_finds_an_acars_message_by_its_text() {
        let d = msg("REQUEST DIRECT TO BIRD", Some("ETA 1530"));
        assert!(hfdl_matches(&d, "BIRD"), "the message text");
        assert!(hfdl_matches(&d, "N123AB"), "the registration");
        assert!(hfdl_matches(&d, "UAL012"), "the flight");
        assert!(hfdl_matches(&d, "H1"), "the label");
        assert!(hfdl_matches(&d, "ETA 1530"), "what was decoded from it");
        assert!(!hfdl_matches(&d, "WILCO"));
    }

    #[test]
    fn a_long_lead_is_cut_with_an_ellipsis() {
        assert_eq!(hfdl_lead("short", 10), "short");
        let cut = hfdl_lead("abcdefghijklmnop", 10);
        assert_eq!(cut.chars().count(), 10);
        assert!(cut.ends_with('…'));
        // Cut on characters, not bytes: a multi-byte one is never split.
        assert_eq!(hfdl_lead("⏎⏎⏎⏎⏎⏎", 4).chars().count(), 4);
    }

    /// A message with its text, a decoded line and a long body stays a handful
    /// of lines — and a CRC-failed one and a multi-block one draw too.
    #[test]
    fn a_message_row_has_a_bounded_height() {
        let long = "WORD ".repeat(60);
        let mut d = msg(&long, Some("ETA 1530"));
        d.acars.as_mut().unwrap().crc_ok = false;
        d.acars.as_mut().unwrap().more = true;
        let mut tall = 0.0;
        egui::__run_test_ui(|ui| {
            let before = ui.min_rect().height();
            hfdl_message_row(ui, &d);
            tall = ui.min_rect().height() - before;
        });
        assert!(tall > 20.0, "the row drew nothing: {tall}");
        assert!(tall < 220.0, "a message row is {tall} points tall");
    }

    #[test]
    fn a_log_row_with_an_acars_message_draws_it_not_the_envelope() {
        // No panic, and not the empty-details fallback: a row is drawn.
        let d = msg("HELLO", None);
        let mut tall = 0.0;
        egui::__run_test_ui(|ui| {
            let before = ui.min_rect().height();
            hfdl_log_row(ui, &d);
            tall = ui.min_rect().height() - before;
        });
        assert!(tall > 0.0);
    }

    fn plane() -> HfdlAircraft {
        let mut a = HfdlAircraft::new("icao:A1B2C3".into(), 900);
        a.icao = Some("A1B2C3".into());
        a.registration = Some("N123AB".into());
        a.flight = Some("UAL012".into());
        a.gs = Some("Riverhead, New York".into());
        a.freq_khz = 8_912;
        a.last_heard = 990;
        a.msgs = 7;
        a.snr_db = Some(12.0);
        a.lat = Some(40.0);
        a.lon = Some(-50.0);
        a.fix_at = 700;
        a.map_key = Some("icao:A1B2C3".into());
        a.last_kind = "acars".into();
        a.last_text = Some("[H1] REQUEST HIGHER".into());
        a
    }

    fn fleet_of(rows: &[(&str, i64, Option<&str>, u32, Option<f64>)]) -> Vec<HfdlAircraft> {
        rows.iter()
            .map(|(icao, heard, reg, msgs, lat)| {
                let mut a = HfdlAircraft::new(format!("icao:{icao}"), *heard);
                a.icao = Some((*icao).into());
                a.last_heard = *heard;
                a.registration = reg.map(str::to_owned);
                a.msgs = *msgs;
                a.lat = *lat;
                a.lon = lat.map(|_| 0.0);
                a.fix_at = lat.map_or(0, |_| *heard);
                a
            })
            .collect()
    }

    fn order(v: &[&HfdlAircraft]) -> Vec<String> {
        v.iter().map(|a| a.icao.clone().unwrap()).collect()
    }

    #[test]
    fn the_table_sorts_by_the_chosen_column_and_empty_cells_go_last() {
        let f = fleet_of(&[
            ("AAA", 100, Some("N2"), 5, Some(10.0)),
            ("BBB", 300, None, 9, None),
            ("CCC", 200, Some("N1"), 1, Some(50.0)),
        ]);
        let home = Some((0.0, 0.0));
        // Heard: newest first by default, oldest first reversed.
        assert_eq!(
            order(&hfdl_aircraft_sorted(&f, AIRCRAFT_COL_HEARD, false, home)),
            ["BBB", "CCC", "AAA"]
        );
        assert_eq!(
            order(&hfdl_aircraft_sorted(&f, AIRCRAFT_COL_HEARD, true, home)),
            ["AAA", "CCC", "BBB"]
        );
        // Registration A to Z — BBB has none, so it is last either way.
        assert_eq!(
            order(&hfdl_aircraft_sorted(&f, AIRCRAFT_COL_REG, true, home)),
            ["CCC", "AAA", "BBB"]
        );
        assert_eq!(
            order(&hfdl_aircraft_sorted(&f, AIRCRAFT_COL_REG, false, home)),
            ["AAA", "CCC", "BBB"]
        );
        // Messages, biggest first.
        assert_eq!(
            order(&hfdl_aircraft_sorted(&f, AIRCRAFT_COL_MSGS, false, home)),
            ["BBB", "AAA", "CCC"]
        );
        // Distance needs a position *and* a home; without home all tie and fall
        // back to who was heard last.
        assert_eq!(
            order(&hfdl_aircraft_sorted(&f, AIRCRAFT_COL_DIST, true, home)),
            ["AAA", "CCC", "BBB"]
        );
        assert_eq!(
            order(&hfdl_aircraft_sorted(&f, AIRCRAFT_COL_DIST, true, None)),
            ["BBB", "CCC", "AAA"]
        );
    }

    #[test]
    fn a_station_is_shown_by_its_town() {
        assert_eq!(hfdl_short_gs("Riverhead, New York"), "Riverhead");
        assert_eq!(hfdl_short_gs("GS 12"), "GS 12");
        assert_eq!(hfdl_short_gs(""), "");
    }

    #[test]
    fn a_position_tooltip_reads_from_where_we_are() {
        let a = plane();
        let w = hfdl_aircraft_where(&a, 1_000, Some((40.0, -72.0))).unwrap();
        assert!(w.contains("40.000, -50.000"), "{w}");
        assert!(w.contains("km"), "{w}");
        let blind = hfdl_aircraft_where(&a, 1_000, None).unwrap();
        assert!(!blind.contains("km"), "{blind}");
        let none = HfdlAircraft { lat: None, lon: None, fix_at: 0, ..a };
        assert_eq!(hfdl_aircraft_where(&none, 1_000, None), None);
        assert_eq!(hfdl_aircraft_km(&none, Some((0.0, 0.0))), None);
    }

    /// Draw the pinned header and one row into a pane `pane_w` wide, as the
    /// pane does. Returns the pair's height, the row's width and what the row
    /// asked for.
    fn run_table(a: &HfdlAircraft, plotted: bool, pane_w: f32) -> (f32, f32, AircraftAction) {
        let mut out = (0.0, 0.0, AircraftAction::None);
        egui::__run_test_ui(|ui| {
            ui.allocate_ui(egui::vec2(pane_w, 400.0), |ui| {
                let mut act = AircraftAction::None;
                let top = ui.cursor().min.y;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    assert_eq!(hfdl_aircraft_header(ui, AIRCRAFT_COL_HEARD, false, pane_w), None);
                });
                let row = ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    act = hfdl_aircraft_row(ui, a, 1_000, Some((40.0, -72.0)), plotted, false, pane_w, None);
                });
                out = (ui.cursor().min.y - top, row.response.rect.width(), act);
            });
        });
        out
    }

    /// The table fills its pane, so the last message reaches the splitter
    /// whatever the pane's width — wide or dragged narrower — rather than
    /// stopping where its own text does.
    #[test]
    fn the_table_fills_the_pane_and_follows_its_width() {
        let mut a = plane();
        a.last_text = Some("[H1] SHORT".into());
        for w in [700.0_f32, 900.0, 1_200.0] {
            let (_, got, _) = run_table(&a, true, w);
            assert!((got - w).abs() < 2.0, "pane {w} wide, table {got} wide");
        }
        // A long message does not push it wider than the pane either.
        a.last_text = Some(format!("[H1] {}", "LONG WORDS ".repeat(40)));
        let (_, got, _) = run_table(&a, true, 900.0);
        assert!((got - 900.0).abs() < 2.0, "table {got} wide in a 900 pane");
        // A pane too narrow for the fixed columns and the least the message may
        // have scrolls rather than squeezing it: the table is as wide as it must be.
        let (_, narrow, _) = run_table(&a, true, 300.0);
        assert!(narrow > 300.0, "{narrow}");
    }

    #[test]
    fn a_table_row_is_one_line_and_does_nothing_until_clicked() {
        let (tall, _, act) = run_table(&plane(), true, 900.0);
        assert_eq!(act, AircraftAction::None);
        assert!(tall > 20.0 && tall < 110.0, "header and row are {tall} points tall");
        // An aircraft that never sent a position, ACARS or a resolved ICAO,
        // and has logged off, still draws one row.
        let mut bare = HfdlAircraft::new("gs4:ac12".into(), 900);
        bare.aircraft_id = Some(12);
        bare.logged_off = true;
        bare.last_kind = "performance-data".into();
        let (tall, _, act) = run_table(&bare, false, 900.0);
        assert_eq!(act, AircraftAction::None);
        assert!(tall > 20.0 && tall < 110.0, "{tall}");
        // A long message stays one line: it is cut for the cell.
        let mut chatty = plane();
        chatty.last_text = Some(format!("[H1] {}", "WORD ".repeat(80)));
        let (tall, _, _) = run_table(&chatty, true, 900.0);
        assert!(tall < 110.0, "a long last message made the row {tall} points tall");
    }

    #[test]
    fn the_follow_line_says_what_auto_follow_is_doing() {
        use sdroxide_types::{HfdlFollow, HfdlFollowState};
        let parked = HfdlFollow {
            state: HfdlFollowState::Parked,
            band_mhz: 13,
            station: Some("Shannon, Ireland".into()),
            heard_at: 980,
            next_hop_at: 0,
        };
        let (t, _) = hfdl_follow_line(Some(&parked), 1_000);
        assert!(t.contains("13 MHz") && t.contains("Shannon") && t.contains("20 s"), "{t}");
        let listening = HfdlFollow {
            state: HfdlFollowState::Listening,
            station: None,
            heard_at: 0,
            next_hop_at: 1_045,
            ..parked
        };
        let (t, _) = hfdl_follow_line(Some(&listening), 1_000);
        assert!(t.contains("13 MHz") && t.contains("45"), "{t}");
        let (t, _) = hfdl_follow_line(None, 1_000);
        assert!(!t.is_empty());
    }

    #[test]
    fn calculated_cells_say_they_are_estimates() {
        let mut a = plane();
        assert_eq!(hfdl_calc_cells(&a), (String::new(), String::new()));
        a.calc_track_deg = Some(72.4);
        a.calc_speed_kt = Some(464.6);
        assert_eq!(hfdl_calc_cells(&a), ("≈072°".to_string(), "≈465".to_string()));
        a.calc_track_deg = Some(359.7);
        assert_eq!(hfdl_calc_cells(&a).0, "≈000°", "a course wraps at north");
    }

    #[test]
    fn typed_targets_split_on_commas() {
        assert_eq!(split_targets(" 127.0.0.1:5556 ,, host:1 , "), vec!["127.0.0.1:5556", "host:1"]);
        assert!(split_targets("").is_empty());
    }

    #[test]
    fn default_channel_is_in_the_plan() {
        assert!(sdroxide_types::hfdl_builtin_plan_khz().contains(&(HFDL_DEFAULT_HZ as u32 / 1000)));
    }

    #[test]
    fn the_filter_matches_kind_station_and_payload() {
        let d = dec("squitter", Some("Riverhead (GS 4)"));
        assert!(hfdl_matches(&d, "SQUIT"));
        assert!(hfdl_matches(&d, "RIVERHEAD"));
        assert!(hfdl_matches(&d, "A9C-DM"), "the payload details match too");
        assert!(!hfdl_matches(&d, "POSITION"));
    }

    #[test]
    fn the_filter_matches_a_position_aircraft() {
        let mut d = dec("performance-data", None);
        d.details = "{}".into();
        d.position = Some(HfdlFix {
            lat: 40.88,
            lon: -72.64,
            aircraft_id: Some(0x42),
            icao: Some("040087".into()),
            flight: Some("BAW123".into()),
        });
        assert!(hfdl_matches(&d, "BAW123"), "by flight");
        assert!(hfdl_matches(&d, "040087"), "by ICAO");
        assert!(!hfdl_matches(&d, "KLM"));
    }

    #[test]
    fn details_are_tidied_for_the_row() {
        assert_eq!(tidy_details(r#"{"gs_id":4,"lpdus":3}"#), "gs_id:4  lpdus:3");
    }
}
