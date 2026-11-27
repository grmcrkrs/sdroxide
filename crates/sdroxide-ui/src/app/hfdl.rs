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
use sdroxide_types::{Command, HfdlDecode, HfdlStatus, Mode};

use crate::app::SdroxideApp;

/// One HFDL ground station and the channels it is assigned, in kHz.
struct HfdlStation {
    /// The ground-station id the squitters carry (`GS n` in the log).
    id: u8,
    name: &'static str,
    /// Antenna site, from the same systable.conf.
    lat: f64,
    lon: f64,
    khz: &'static [u32],
}

/// Where the ground station an aircraft was heard through stands: by the id
/// the decode named, else by the channel when only one station uses it.
fn hfdl_gs_site(gs_id: Option<u8>, khz: u32) -> Option<(f64, f64)> {
    let by_id = gs_id.and_then(|id| HFDL_STATIONS.iter().find(|s| s.id == id));
    let station = by_id.or_else(|| {
        let mut on = HFDL_STATIONS.iter().filter(|s| s.khz.contains(&khz));
        let first = on.next()?;
        on.next().is_none().then_some(first)
    })?;
    Some((station.lat, station.lon))
}

/// The HFDL ground network, station by station — the system table (version
/// 52, as distributed in dumphfdl's `etc/systable.conf`), ids, names and sites as the
/// decoder reports them. A channel can belong to more than one station:
/// 21 931 kHz is Riverhead's primary and Muan's too, and Riverhead is listed
/// first among them so it stays the default.
const HFDL_STATIONS: &[HfdlStation] = &[
    HfdlStation {
        id: 1,
        name: "San Francisco, USA",
        lat: 38.384587,
        lon: -121.759647,
        khz: &[5_508, 6_559, 8_927, 10_081, 11_327, 13_276, 17_919, 21_934],
    },
    HfdlStation {
        id: 2,
        name: "Molokai, Hawaii",
        lat: 21.184428,
        lon: -157.186846,
        khz: &[
            5_514, 6_565, 8_912, 8_936, 10_027, 11_312, 11_348, 13_276, 13_312, 13_324, 17_919,
            21_937,
        ],
    },
    HfdlStation {
        id: 3,
        name: "Reykjavik, Iceland",
        lat: 63.847168,
        lon: -22.455754,
        khz: &[3_900, 5_720, 6_712, 8_977, 11_184, 15_025, 17_985],
    },
    HfdlStation {
        id: 4,
        name: "Riverhead, New York",
        lat: 40.881922,
        lon: -72.63762,
        khz: &[5_652, 6_661, 8_912, 11_387, 13_276, 17_919, 21_931],
    },
    HfdlStation {
        id: 5,
        name: "Auckland, New Zealand",
        lat: -37.015757,
        lon: 174.809637,
        khz: &[5_583, 6_535, 8_921, 10_084, 13_351, 17_916],
    },
    HfdlStation {
        id: 6,
        name: "Hat Yai, Thailand",
        lat: 6.937536,
        lon: 100.388451,
        khz: &[5_655, 6_535, 8_825, 10_066, 13_270, 17_928, 21_949],
    },
    HfdlStation {
        id: 7,
        name: "Shannon, Ireland",
        lat: 52.744089,
        lon: -8.926752,
        khz: &[2_998, 3_455, 5_547, 6_532, 8_843, 8_942, 10_081, 11_384],
    },
    HfdlStation {
        id: 8,
        name: "Johannesburg, South Africa",
        lat: -26.129658,
        lon: 28.206078,
        khz: &[3_016, 4_681, 5_529, 8_834, 11_321, 13_321, 17_922, 21_949],
    },
    HfdlStation {
        id: 9,
        name: "Barrow, Alaska",
        lat: 71.25849,
        lon: -156.577447,
        khz: &[
            2_944, 2_992, 3_007, 3_497, 4_654, 4_687, 5_529, 5_538, 5_544, 6_646, 8_927, 8_936,
            10_027, 10_093, 11_354, 17_919, 17_934, 21_928, 21_937,
        ],
    },
    HfdlStation {
        id: 10,
        name: "Muan, South Korea",
        lat: 35.032377,
        lon: 126.238644,
        khz: &[2_941, 5_502, 6_619, 8_939, 10_060, 13_342, 17_958, 21_931],
    },
    HfdlStation {
        id: 11,
        name: "Albrook, Panama",
        lat: 9.084681,
        lon: -79.373969,
        khz: &[5_589, 6_589, 8_894, 10_063, 13_264, 17_901],
    },
    HfdlStation {
        id: 13,
        name: "Santa Cruz, Bolivia",
        lat: -17.671199,
        lon: -63.157088,
        khz: &[4_660, 6_628, 8_957, 11_318, 13_315, 17_916, 21_997],
    },
    HfdlStation {
        id: 14,
        name: "Krasnoyarsk, Russia",
        lat: 56.152603,
        lon: 92.583337,
        khz: &[5_622, 6_596, 8_886, 10_087, 13_321, 17_912, 21_990],
    },
    HfdlStation {
        id: 15,
        name: "Al Muharraq, Bahrain",
        lat: 26.308529,
        lon: 50.472318,
        khz: &[2_986, 5_544, 6_646, 8_885, 10_030, 13_312, 17_967, 21_982],
    },
    HfdlStation {
        id: 16,
        name: "Agana, Guam",
        lat: 13.488833,
        lon: 144.828233,
        khz: &[5_451, 6_652, 8_927, 11_306, 13_312, 17_919, 21_928],
    },
    HfdlStation {
        id: 17,
        name: "Canarias, Spain",
        lat: 27.960945,
        lon: -15.405608,
        khz: &[6_529, 8_948, 11_348, 13_303, 17_928, 21_955],
    },
];

/// Whether a channel is one of the network's assigned frequencies.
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

fn hfdl_in_plan(khz: u32) -> bool {
    HFDL_STATIONS.iter().any(|s| s.khz.contains(&khz))
}

/// The station the picker opens on: the first that has the channel in force,
/// Riverhead (the default channel's) when none does.
fn hfdl_station_for(khz: u32) -> usize {
    HFDL_STATIONS
        .iter()
        .position(|s| s.khz.contains(&khz))
        .or_else(|| HFDL_STATIONS.iter().position(|s| s.id == 4))
        .unwrap_or(0)
}

/// The station the picker should move to when the channel has changed from
/// `seen` to `now` without a station chip being pressed: the one a waterfall
/// mark for `now` names. `None` keeps the picker where it is — nothing
/// changed, nothing seen yet, or a channel of the operator's own that no
/// station has.
fn hfdl_station_after_retune(seen: Option<u32>, now: u32) -> Option<usize> {
    (seen.is_some_and(|s| s != now) && hfdl_in_plan(now)).then(|| hfdl_station_for(now))
}

/// Every station that transmits on a channel, for the chip's hover text.
fn hfdl_stations_on(khz: u32) -> String {
    let names: Vec<&str> =
        HFDL_STATIONS.iter().filter(|s| s.khz.contains(&khz)).map(|s| s.name).collect();
    names.join(" · ")
}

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

        // The controls and channel chips on the left, the aircraft card on the
        // right above the map; stacked when the panel is too narrow for both.
        let top_w = ui.available_width();
        if top_w >= 640.0 {
            let card_w = (top_w * 0.45).clamp(380.0, 620.0);
            let h = ui.available_height();
            ui.horizontal_top(|ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(top_w - card_w - 8.0, h),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| self.hfdl_controls(ui, &mut cfg),
                );
                ui.allocate_ui_with_layout(
                    egui::vec2(card_w, h),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| self.hfdl_aircraft_card(ui, now),
                );
            });
        } else {
            self.hfdl_controls(ui, &mut cfg);
            self.hfdl_aircraft_card(ui, now);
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
        // With the map switched off (the 3D globe's HFDL layer can show the
        // aircraft instead) the log has the whole width.
        let map_shown = self.view.hfdl_map_shown;
        let pane = pane.filter(|_| map_shown);
        let log_w = if map_shown {
            (full_w * self.view.hfdl_split_fraction)
                .clamp(220.0, (full_w - HANDLE_W - 180.0).max(220.0))
        } else {
            full_w
        };

        ui.horizontal_top(|ui| {
            if pane.is_none_or(|p| p == 0) {
                ui.allocate_ui_with_layout(
                    egui::vec2(if pane.is_some() { full_w } else { log_w }, avail_h),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| self.hfdl_log_pane(ui),
                );
            }
            if pane.is_none() && map_shown {
                let h = crate::chrome::split_handle(ui, egui::vec2(HANDLE_W, avail_h), None);
                if h.dragged() {
                    self.view.hfdl_split_fraction =
                        ((log_w + h.drag_delta().x) / full_w.max(1.0)).clamp(0.15, 0.85);
                }
            }
            if map_shown && pane.is_none_or(|p| p == 1) {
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

    /// The decode log, newest first, with a filter over it.
    fn hfdl_log_pane(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.set_min_height(20.0);
            ui.label(
                RichText::new(tr!("hfdl-decodes"))
                    .size(10.5)
                    .strong()
                    .color(crate::theme::CYAN_DIM()),
            );
            ui.add(
                egui::TextEdit::singleline(&mut self.hfdl_filter)
                    .hint_text("filter")
                    .desired_width(90.0),
            );
            ui.checkbox(&mut self.view.hfdl_map_shown, RichText::new(tr!("hfdl-map")).size(10.5))
                .on_hover_text(tr!("hfdl-map-tip"));
            for (i, label) in HFDL_KIND_GROUPS.iter().enumerate() {
                let bit = 1u8 << i;
                let mut shown = self.hfdl_hidden_kinds & bit == 0;
                if ui.checkbox(&mut shown, RichText::new(*label).size(10.5)).changed() {
                    self.hfdl_hidden_kinds ^= bit;
                }
            }
        });
        let hidden = self.hfdl_hidden_kinds;

        let filter = self.hfdl_filter.trim().to_ascii_uppercase();
        // The log is carried whole in every status snapshot, newest first.
        let log = self.hfdl_status.as_ref().map(|s| s.log.as_slice()).unwrap_or(&[]);
        // What is left under the header, measured rather than assumed: the
        // header's real height is a font and a touch-metric question.
        let room = ui.available_height().max(48.0);
        egui::ScrollArea::vertical()
            .id_salt("hfdl-log")
            .max_height(room)
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .show(ui, |ui| {
                // Bottom-anchored: a short log sits on the floor of the pane
                // and grows upward, padded by last frame's measured height.
                let height_id = ui.id().with("hfdl-log-height");
                let last_h: f32 = ui.data(|d| d.get_temp(height_id)).unwrap_or(0.0);
                let pad = (ui.clip_rect().height() - last_h - ui.spacing().item_spacing.y).max(0.0);
                if pad > 0.0 {
                    ui.allocate_space(egui::vec2(ui.available_width(), pad));
                }
                let rows_top = ui.cursor().top();
                let mut shown = 0;
                // Oldest first, so the newest decode is the bottom row.
                for d in log.iter().rev() {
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
                let rows_h = ui.min_rect().bottom() - rows_top;
                if (rows_h - last_h).abs() > 0.5 {
                    ui.data_mut(|d| d.insert_temp(height_id, rows_h));
                    ui.ctx().request_repaint();
                }
            });
    }

    /// The LISTEN chip, channel box, audio switch, station picker and the
    /// operator's own channel chips.
    fn hfdl_controls(&mut self, ui: &mut egui::Ui, cfg: &mut sdroxide_types::HfdlSettings) {
        ui.horizontal(|ui| {
            if crate::chrome::chip_enabled(ui, true, cfg.enabled, &tr!("hfdl-listen"))
                .on_hover_text(tr!("hfdl-switches-engine-s-hfdl-downconverter"))
                .clicked()
            {
                cfg.enabled = !cfg.enabled;
            }
            if crate::chrome::chip_enabled(ui, cfg.enabled, cfg.all_channels, "ALL CHANNELS")
                .on_hover_text(
                    "Also decode every other HFDL channel inside the receiver's span \
                     at once — up to seven more, nearest the centre first, each its \
                     own 24 kHz lane and worker thread. The log merges them all.",
                )
                .clicked()
            {
                cfg.all_channels = !cfg.all_channels;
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
            ui.checkbox(&mut cfg.monitor_audio, "Audio").on_hover_text(
                "Play the channel as USB audio on the speakers while it decodes. \
                 Decoding carries on either way.",
            );
            crate::chrome::row_tail(ui, |ui| {
                let log = self.hfdl_status.as_ref().map(|s| s.log.as_slice()).unwrap_or(&[]);
                crate::app::panels::save_text_chip(
                    ui,
                    !log.is_empty(),
                    "sdroxide-hfdl-log.txt",
                    &tr!("hfdl-save-hfdl-decode-log-file"),
                    || crate::app::save_text::hfdl_log_text(log),
                );
            });
        });
        ui.add_space(4.0);

        // The plan as pick chips, so a spot of a few kHz on the band is a
        // single click away rather than a DragValue spin. The operator's own
        // saved channels follow it, then a "+" to save the one in force — the
        // busy assigned frequencies that are not in the published plan.
        let mut remove_khz: Option<u32> = None;
        let mut add_now = false;
        let cur_khz = (cfg.frequency_hz / 1e3).round() as u32;
        let station_id = ui.id().with("hfdl-station");
        let mut station: usize =
            ui.data(|d| d.get_temp(station_id)).unwrap_or_else(|| hfdl_station_for(cur_khz));
        station = station.min(HFDL_STATIONS.len() - 1);
        // A channel tuned from outside the chips — a waterfall mark, mostly —
        // brings the picker round to the station that mark is labelled with.
        let seen_id = ui.id().with("hfdl-seen-khz");
        let seen: Option<u32> = ui.data(|d| d.get_temp(seen_id));
        if let Some(st) = hfdl_station_after_retune(seen, cur_khz) {
            station = st;
        }
        ui.data_mut(|d| d.insert_temp(seen_id, cur_khz));
        ui.horizontal_wrapped(|ui| {
            egui::ComboBox::from_id_salt(crate::layout::salted_id(ui.ctx(), "hfdl-station"))
                .selected_text(HFDL_STATIONS[station].name)
                .show_ui(ui, |ui| {
                    for (i, s) in HFDL_STATIONS.iter().enumerate() {
                        ui.selectable_value(&mut station, i, format!("{} (GS {})", s.name, s.id));
                    }
                })
                .response
                .on_hover_text("The ground station whose assigned frequencies the chips show.");
            for &khz in HFDL_STATIONS[station].khz {
                if crate::chrome::chip(ui, cur_khz == khz, format!("{:.3} M", khz as f32 / 1e3))
                    .on_hover_text(hfdl_stations_on(khz))
                    .clicked()
                {
                    cfg.frequency_hz = f64::from(khz) * 1e3;
                    ui.data_mut(|d| d.insert_temp(seen_id, khz));
                }
            }
        });
        ui.data_mut(|d| d.insert_temp(station_id, station));
        ui.horizontal_wrapped(|ui| {
            for &khz in &self.hfdl_channels {
                let resp =
                    crate::chrome::chip(ui, cur_khz == khz, format!("{:.3} M", khz as f32 / 1e3))
                        .on_hover_text(tr!("hfdl-one-your-saved-channels-click"));
                if resp.clicked() {
                    cfg.frequency_hz = f64::from(khz) * 1e3;
                }
                if resp.secondary_clicked() {
                    remove_khz = Some(khz);
                }
            }
            let already = self.hfdl_channels.contains(&cur_khz) || hfdl_in_plan(cur_khz);
            let add = crate::chrome::chip_enabled(ui, !already, false, "+");
            let add = if already {
                add.on_disabled_hover_text(tr!("hfdl-khz-already-has-chip", cur_khz = cur_khz))
            } else {
                add.on_hover_text(tr!("hfdl-save-current-channel-khz-one", cur_khz = cur_khz))
            };
            if add.clicked() {
                add_now = true;
            }
        });
        if let Some(khz) = remove_khz {
            self.hfdl_channels.retain(|&k| k != khz);
            crate::app::persist::persist_hfdl_channels(&self.hfdl_channels);
        }
        if add_now {
            let cur_khz = (cfg.frequency_hz / 1e3).round() as u32;
            if !hfdl_in_plan(cur_khz) && add_hfdl_channel(&mut self.hfdl_channels, cur_khz) {
                crate::app::persist::persist_hfdl_channels(&self.hfdl_channels);
            }
        }
    }

    /// Every HFDL channel on the visible span, for the waterfall: the published
    /// plan and the operator's own. Clicking one switches to HFDL there.
    pub(in crate::app) fn hfdl_waterfall_marks(
        &self,
        lo: f64,
        hi: f64,
    ) -> Vec<crate::widgets::memories::MemMark> {
        let mut khz: Vec<u32> = HFDL_STATIONS
            .iter()
            .flat_map(|s| s.khz.iter().copied())
            .chain(self.hfdl_channels.iter().copied())
            .collect();
        khz.sort_unstable();
        khz.dedup();
        khz.into_iter()
            .filter(|&k| (lo..=hi).contains(&(f64::from(k) * 1e3)))
            .map(|k| crate::widgets::memories::MemMark {
                target: crate::widgets::memories::MarkTarget::Hfdl,
                freq_hz: f64::from(k) * 1e3,
                text: hfdl_mark_text(k),
                tag: "HFDL".into(),
            })
            .collect()
    }

    /// The card above the map: the aircraft selected on the map, or else the
    /// most recently heard, with what the decodes have said about it.
    fn hfdl_aircraft_card(&mut self, ui: &mut egui::Ui, now: i64) {
        let plot = self.hfdl_map.featured().cloned();
        let ctx = ui.ctx().clone();
        let photo = plot
            .as_ref()
            .and_then(|p| self.hfdl_photos.get(&ctx, p.icao.as_deref(), p.reg.as_deref()));
        let browse = self.hfdl_map.browse_position().filter(|&(_, of)| of > 1);
        let mut step = 0;
        egui::Frame::group(ui.style()).inner_margin(6.0).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let pics = ui.vertical(|ui| {
                    match photo {
                        Some(photo) => {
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
                        }
                        None => hfdl_airliner_picture(ui),
                    }
                    if let Some((at, of)) = browse {
                        ui.horizontal(|ui| {
                            let tip = "Step through the aircraft heard, newest first \
                                       (or scroll over the photo); the one shown is red on the map";
                            if ui.small_button("◀").on_hover_text(tip).clicked() {
                                step = -1;
                            }
                            ui.label(RichText::new(format!("{at} / {of}")).size(10.0));
                            if ui.small_button("▶").on_hover_text(tip).clicked() {
                                step = 1;
                            }
                        });
                    }
                });
                // The wheel over the photo steps too, one aircraft per notch's
                // worth of scroll however finely the device reports it.
                if browse.is_some() && ui.rect_contains_pointer(pics.response.rect) {
                    let id = ui.id().with("hfdl-photo-wheel");
                    let acc: f32 = ui.data(|d| d.get_temp(id)).unwrap_or(0.0)
                        + ui.input(|i| i.smooth_scroll_delta.y);
                    let acc = if acc.abs() >= 40.0 {
                        step = if acc < 0.0 { 1 } else { -1 };
                        0.0
                    } else {
                        acc
                    };
                    ui.data_mut(|d| d.insert_temp(id, acc));
                }
                ui.vertical(|ui| {
                    let Some(p) = &plot else {
                        ui.label(
                            RichText::new("No aircraft position heard yet.")
                                .size(10.5)
                                .color(crate::theme::gray(120)),
                        );
                        return;
                    };
                    ui.label(
                        RichText::new(&p.label).size(14.0).strong().color(crate::theme::CYAN()),
                    );
                    let mut ids = Vec::new();
                    if let Some(f) = &p.flight {
                        ids.push(format!("Flight {}", f.trim()));
                    }
                    if let Some(i) = &p.icao {
                        ids.push(format!("ICAO {i}"));
                    }
                    if let Some(r) = &p.reg {
                        ids.push(format!("Reg {r}"));
                    }
                    if let Some(a) = p.aircraft_id {
                        ids.push(format!("alias #{a}"));
                    }
                    if !ids.is_empty() {
                        ui.label(RichText::new(ids.join(" · ")).size(10.5));
                    }
                    let ago = (now - p.last_at).max(0);
                    ui.label(
                        RichText::new(format!(
                            "{:.3}, {:.3} · {:.3} MHz · {} ago · {} fix{}",
                            p.lat,
                            p.lon,
                            p.freq_khz as f32 / 1e3,
                            if ago < 60 { format!("{ago} s") } else { format!("{} min", ago / 60) },
                            p.fixes,
                            if p.fixes == 1 { "" } else { "es" },
                        ))
                        .size(10.5)
                        .color(crate::theme::gray(150)),
                    );
                });
            });
        });
        if step != 0 {
            self.hfdl_map.step(step);
        }
        ui.add_space(4.0);
    }

    /// The aircraft for the 3D globe's HFDL layer: every plot, the one the
    /// card shows marked, with its track and the ground station it was heard
    /// through.
    pub(in crate::app) fn hfdl_globe(&mut self) -> crate::solar3d::HfdlTraffic {
        let now = crate::time::now_unix();
        let featured = self.hfdl_map.featured_key();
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
                let is_featured = featured == Some(k);
                crate::solar3d::GlobePlane {
                    lat: p.lat,
                    lon: p.lon,
                    label: p.label.clone(),
                    featured: is_featured,
                    trail: if is_featured { p.trail.clone() } else { Vec::new() },
                    gs: hfdl_gs_site(p.gs_id, p.freq_khz),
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
        crate::solar3d::HfdlTraffic { planes, center }
    }

    /// The aircraft map, fed by the app's plot table.
    fn hfdl_map_pane(&mut self, ui: &mut egui::Ui, now: i64, avail_h: f32) {
        let home = self.hfdl_home();
        crate::hfdl_map::show(ui, &mut self.hfdl_map, home, now, avail_h);
    }

    /// The operator's own position, from the grid in the digital-mode setup —
    /// the same source the FT8, APRS and ADS-B maps use, so they never
    /// disagree about where the station is.
    fn hfdl_home(&self) -> Option<(f64, f64)> {
        let grid = self.digi_cfg_edit.my_grid.trim();
        (!grid.is_empty()).then(|| sdroxide_types::grid_to_latlon(grid)).flatten()
    }
}

/// `HFDL 8977 Shannon`, or `HFDL 8977 Shannon +2` for a shared channel —
/// the city alone, the country would crowd the waterfall.
fn hfdl_mark_text(khz: u32) -> String {
    let names: Vec<&str> = HFDL_STATIONS
        .iter()
        .filter(|s| s.khz.contains(&khz))
        .map(|s| s.name.split(',').next().unwrap_or(s.name))
        .collect();
    match names.as_slice() {
        [] => format!("{khz}"),
        [one] => format!("{khz} {one}"),
        [first, rest @ ..] => format!("{khz} {first} +{}", rest.len()),
    }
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
    let blank = HfdlStatus::default();
    let crc = status.unwrap_or(&blank);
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
    let crc_ink =
        if crc.crc_bad_msgs > 0 { crate::theme::YELLOW() } else { crate::theme::gray(150) };
    slot(ui, 112.0, &tr!("hfdl-crc", ok = count(crc.crc_ok), bad = count(crc.crc_bad())), crc_ink)
        .on_hover_text(tr!(
            "hfdl-crc-tip",
            hdr = count(crc.crc_bad_frames),
            msg = count(crc.crc_bad_msgs)
        ));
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
        } else if !d.details.is_empty() && d.details != "null" {
            ui.label(
                RichText::new(tidy_details(&d.details)).size(10.0).color(crate::theme::gray(120)),
            );
        }
    });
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
fn slot(ui: &mut egui::Ui, w: f32, text: &str, color: egui::Color32) -> egui::Response {
    // At least `w`, so the slots stand still as the counts change, but never
    // narrower than the text: the widths were measured on English, and
    // „0 Dekodierungen“ was cut off after „0 Dekodie“ (HDZ 2026-11-08).
    let font = egui::FontId::monospace(10.5);
    let w = w.max(crate::chrome::text_width(ui, text, font.clone()) + 4.0);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, 16.0), egui::Sense::hover());
    if !ui.is_rect_visible(rect) {
        return resp;
    }
    ui.painter_at(rect).text(
        egui::pos2(rect.left(), rect.center().y),
        egui::Align2::LEFT_CENTER,
        text,
        font,
        color,
    );
    resp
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
    use sdroxide_types::{HFDL_DEFAULT_HZ, HfdlFix};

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

    #[test]
    fn default_channel_is_in_the_plan() {
        let khz = HFDL_DEFAULT_HZ as u32 / 1000;
        assert!(hfdl_in_plan(khz));
        assert_eq!(HFDL_STATIONS[hfdl_station_for(khz)].name, "Riverhead, New York");
    }

    #[test]
    fn the_station_table_is_well_formed() {
        let mut ids: Vec<u8> = HFDL_STATIONS.iter().map(|s| s.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), HFDL_STATIONS.len(), "station ids are unique");
        for s in HFDL_STATIONS {
            assert!(!s.khz.is_empty(), "{} has channels", s.name);
            assert!(s.khz.windows(2).all(|w| w[0] < w[1]), "{} is sorted, no repeats", s.name);
            assert!(s.khz.iter().all(|k| (2_800..=30_000).contains(k)), "{} is in band", s.name);
        }
    }

    #[test]
    fn retune_moves_the_station_picker() {
        let shannon = HFDL_STATIONS.iter().position(|s| s.name.starts_with("Shannon")).unwrap();
        let khz = HFDL_STATIONS[shannon].khz[0];
        assert_eq!(hfdl_station_after_retune(Some(21_931), khz), Some(hfdl_station_for(khz)));
        assert_eq!(hfdl_station_after_retune(Some(khz), khz), None, "unchanged");
        assert_eq!(hfdl_station_after_retune(None, khz), None, "first look");
        assert_eq!(hfdl_station_after_retune(Some(khz), 2_800), None, "own channel");
    }

    #[test]
    fn waterfall_marks_name_the_station() {
        assert!(hfdl_mark_text(21_931).starts_with("21931 Riverhead"));
        assert!(hfdl_mark_text(17_919).contains('+'), "17919 is shared");
        assert_eq!(hfdl_mark_text(2_800), "2800");
    }

    #[test]
    fn every_kind_lands_in_a_checkbox() {
        assert_eq!(HFDL_KIND_GROUPS[hfdl_kind_group("squitter")], "Squitter");
        assert_eq!(HFDL_KIND_GROUPS[hfdl_kind_group("logon-confirm")], "Logon");
        assert_eq!(HFDL_KIND_GROUPS[hfdl_kind_group("logoff-request")], "Logon");
        assert_eq!(HFDL_KIND_GROUPS[hfdl_kind_group("performance-data")], "Performance");
        assert_eq!(HFDL_KIND_GROUPS[hfdl_kind_group("frequency-data")], "Freq data");
        assert_eq!(HFDL_KIND_GROUPS[hfdl_kind_group("acars")], "ACARS");
        assert_eq!(HFDL_KIND_GROUPS[hfdl_kind_group("systable-partial")], "Systable");
        assert_eq!(HFDL_KIND_GROUPS[hfdl_kind_group("lpdu")], "Other");
        assert!(HFDL_KIND_GROUPS.len() <= 8, "the hidden set is a u8");
    }

    #[test]
    fn an_unknown_channel_opens_on_riverhead() {
        assert_eq!(HFDL_STATIONS[hfdl_station_for(14_000)].id, 4);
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
