//! The HFDL aircraft picture: every aeroplane the ground network has located,
//! drawn over the same dotted continents the FT8, ADS-B and AIS maps use
//! ([`crate::widgets::worldmap`]) so all of them agree about where the world is.
//!
//! HFDL is not ADS-B. A position arrives only when an aircraft sends a
//! performance-data or frequency-data record — a downlink every few minutes at
//! best, not twice a second — and it carries no altitude, speed or track for
//! the map to draw a leader from. What it does carry is identity: the flight
//! number, and often the ICAO address resolved from the logon-confirm cache. So
//! the symbol is a plain square with the flight beside it, the plot refreshes
//! in place as later fixes for the same aircraft arrive, and nothing is drawn
//! that the data cannot support.
//!
//! The table here is the map's own, not the decode log's: an aircraft stays on
//! the picture while its fixes keep coming, even after its earliest decodes
//! have scrolled out of the log's rolling window. It is retired only when
//! nothing has refreshed it for [`PLOT_STALE_S`], which is far longer than an
//! aircraft stays in range of one ground station.

use crate::i18n::tr;
use std::collections::BTreeMap;

use eframe::egui::{Align2, FontId, Rect, Sense, Ui, pos2, vec2};
use sdroxide_types::HfdlDecode;

use crate::theme;
use crate::widgets::map_labels::{self, MapLabel};
use crate::widgets::worldmap::{MapView, alpha, draw_base, interact, wrap180};

/// Below this height the map is not worth drawing.
pub const MIN_HEIGHT: f32 = 90.0;

/// How close a click has to land, in points.
const HIT_RADIUS: f32 = 14.0;

/// Half the side of a target square, in points.
const TARGET_R: f32 = 3.0;

/// Never auto-fit tighter than this longitudinal span (degrees). HFDL fixes are
/// intercontinental; one aircraft overhead must not blow the map up to street
/// level.
const MIN_LON_SPAN: f64 = 5.0;

/// Extra margin left around the outermost target.
const PAD: f64 = 1.25;

/// Per-frame ease toward the auto-fit.
const EASE: f64 = 0.06;

/// How long an un-refreshed plot stays on the map. An aircraft is in range of
/// one ground station for minutes; half an hour of silence means it has gone,
/// and a marker that old would be a stale claim about where it is.
pub const PLOT_STALE_S: i64 = 30 * 60;

/// Most points a trail keeps; past it the oldest after the start drop out, so
/// the start marker stays where the aircraft was first heard.
const TRAIL_MAX: usize = 256;

/// The aircraft the card is showing, on the map.
const VIEWED: eframe::egui::Color32 = eframe::egui::Color32::from_rgb(255, 72, 72);

/// One aircraft's latest known position, as the map holds it.
#[derive(Debug, Clone, PartialEq)]
pub struct HfdlPlot {
    /// The flight, ICAO or alias to label it by.
    pub label: String,
    pub lat: f64,
    pub lon: f64,
    /// Unix second of the newest fix folded in.
    pub last_at: i64,
    /// EVM-derived SNR of that fix's burst, where the demod measured one.
    pub snr_db: Option<f32>,
    /// The channel the fix arrived on, in kHz.
    pub freq_khz: u32,
    /// How many fixes this aircraft has contributed — a lone fix is a plot, a
    /// dozen is a track.
    pub fixes: u32,
    /// The ICAO address, once a logon has resolved it.
    pub icao: Option<String>,
    /// The flight identifier, when a fix carried one.
    pub flight: Option<String>,
    /// The ground station's local alias for the aircraft.
    pub aircraft_id: Option<u32>,
    /// The registration, once an ACARS message from the same aircraft gave it.
    pub reg: Option<String>,
    /// The ground station the newest fix was heard through, when the decode
    /// named it.
    pub gs_id: Option<u8>,
    /// Every position heard, oldest first: where it was first heard, then on
    /// to [`Self::lat`]/[`Self::lon`].
    pub trail: Vec<(f64, f64)>,
}

/// What the logons and ACARS traffic have said about one alias on a channel.
#[derive(Debug, Default)]
struct Ident {
    icao: Option<String>,
    reg: Option<String>,
}

/// The map's state, owned by the app so the view survives across frames and the
/// table survives the window being closed, and re-opened.
#[derive(Default)]
pub struct HfdlMapState {
    pub view: MapView,
    /// The aircraft whose details are shown, by [`HfdlPlot`] key.
    pub selected: Option<String>,
    /// Latest fix per identity, keyed by [`sdroxide_types::HfdlFix::key`].
    plots: BTreeMap<String, HfdlPlot>,
    /// ICAO and registration by (channel kHz, ground-station alias).
    idents: std::collections::HashMap<(u32, u32), Ident>,
    /// Registration by flight number, from ACARS messages carrying both.
    regs_by_flight: std::collections::HashMap<String, String>,
}

impl HfdlMapState {
    /// Fold a status snapshot's log — newest first — into the table, walking
    /// it oldest first so every fix in it lands on the trail in order.
    ///
    /// Idempotent: a fix already held at the same timestamp is left alone, so a
    /// snapshot re-sent (they carry the whole log every time) cannot inflate the
    /// fix count. Only a strictly newer fix moves a plot.
    ///
    /// A fix newer than any held hands the card back to that aircraft: the
    /// card follows each position as it is decoded, and a selection made on
    /// the map or with the card's arrows lasts until the next one.
    pub fn observe(&mut self, log: &[HfdlDecode], now: i64) {
        let newest_before = self.plots.values().map(|p| p.last_at).max().unwrap_or(i64::MIN);
        let mut moved = false;
        for d in log.iter().rev() {
            self.learn(d);
            let Some(fix) = &d.position else { continue };
            let key = fix.key();
            let gs_id = serde_json::from_str::<serde_json::Value>(&d.details)
                .ok()
                .and_then(|v| v.pointer("/who/gs_id").and_then(|g| g.as_u64()))
                .and_then(|g| u8::try_from(g).ok());
            let fresh =
                d.unix > newest_before && self.plots.get(&key).is_none_or(|p| d.unix > p.last_at);
            moved |= fresh;
            match self.plots.get_mut(&key) {
                Some(p) if d.unix > p.last_at => {
                    p.label = fix.label();
                    p.lat = fix.lat;
                    p.lon = fix.lon;
                    p.last_at = d.unix;
                    p.snr_db = d.snr_db;
                    p.freq_khz = d.freq_khz;
                    p.fixes = p.fixes.saturating_add(1);
                    p.icao = fix.icao.clone().filter(|s| !s.is_empty()).or(p.icao.take());
                    p.flight =
                        fix.flight.clone().filter(|s| !s.trim().is_empty()).or(p.flight.take());
                    p.aircraft_id = fix.aircraft_id.or(p.aircraft_id);
                    p.gs_id = gs_id.or(p.gs_id);
                    if p.trail.last() != Some(&(fix.lat, fix.lon)) {
                        if p.trail.len() >= TRAIL_MAX {
                            p.trail.remove(1);
                        }
                        p.trail.push((fix.lat, fix.lon));
                    }
                }
                Some(_) => {}
                None => {
                    self.plots.insert(
                        key,
                        HfdlPlot {
                            label: fix.label(),
                            lat: fix.lat,
                            lon: fix.lon,
                            last_at: d.unix,
                            snr_db: d.snr_db,
                            freq_khz: d.freq_khz,
                            fixes: 1,
                            icao: fix.icao.clone().filter(|s| !s.is_empty()),
                            flight: fix.flight.clone().filter(|s| !s.trim().is_empty()),
                            aircraft_id: fix.aircraft_id,
                            reg: None,
                            gs_id,
                            trail: vec![(fix.lat, fix.lon)],
                        },
                    );
                }
            }
        }
        if moved {
            self.selected = None;
        }
        // Retire what nothing has refreshed for a long time.
        self.plots.retain(|_, p| now - p.last_at <= PLOT_STALE_S);
        // Fill in what the position records left out from what the logons and
        // ACARS traffic said about the same aircraft.
        for p in self.plots.values_mut() {
            let ident = p.aircraft_id.and_then(|id| self.idents.get(&(p.freq_khz, id)));
            if p.icao.is_none() {
                p.icao = ident.and_then(|i| i.icao.clone());
            }
            if p.reg.is_none() {
                p.reg = ident.and_then(|i| i.reg.clone()).or_else(|| {
                    p.flight.as_deref().and_then(|f| self.regs_by_flight.get(f.trim()).cloned())
                });
            }
        }
    }

    /// Note the identities a logon confirm (alias to ICAO) or an ACARS message
    /// (alias to registration and flight) gives away.
    fn learn(&mut self, d: &HfdlDecode) {
        if d.kind != "acars" && d.kind != "logon-confirm" {
            return;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&d.details) else { return };
        let text = |x: Option<&serde_json::Value>| {
            x.and_then(|x| x.as_str()).map(str::trim).filter(|x| !x.is_empty()).map(str::to_owned)
        };
        let (alias, icao, reg) = if d.kind == "logon-confirm" {
            (v.get("assigned_id"), text(v.get("icao")), None)
        } else {
            (v.pointer("/who/aircraft_id"), text(v.pointer("/who/icao")), text(v.get("reg")))
        };
        if let (Some(reg), Some(flight)) = (&reg, text(v.get("flight"))) {
            self.regs_by_flight.insert(flight, reg.clone());
        }
        if let Some(id) = alias.and_then(|a| a.as_u64()) {
            let e = self.idents.entry((d.freq_khz, id as u32)).or_default();
            if icao.is_some() {
                e.icao = icao;
            }
            if reg.is_some() {
                e.reg = reg;
            }
        }
    }

    /// The aircraft currently plotted, oldest-heard first (a stable order, so
    /// the map's tie-breaks do not shuffle between frames).
    pub fn plots(&self) -> impl Iterator<Item = (&String, &HfdlPlot)> {
        self.plots.iter()
    }

    pub fn len(&self) -> usize {
        self.plots.len()
    }

    /// The aircraft the details card describes: the one selected on the map,
    /// else the most recently heard.
    pub fn featured(&self) -> Option<&HfdlPlot> {
        self.featured_key().and_then(|k| self.plots.get(k))
    }

    /// [`Self::featured`]'s key — the plot the map draws red.
    pub fn featured_key(&self) -> Option<&String> {
        self.selected
            .as_ref()
            .filter(|k| self.plots.contains_key(*k))
            .or_else(|| self.browse_order().into_iter().next())
    }

    /// The order the card steps through: most recently heard first.
    fn browse_order(&self) -> Vec<&String> {
        let mut keys: Vec<&String> = self.plots.keys().collect();
        keys.sort_by_key(|k| std::cmp::Reverse(self.plots[*k].last_at));
        keys
    }

    /// Where the featured aircraft is in [`Self::browse_order`], 1-based, and
    /// how many there are.
    pub fn browse_position(&self) -> Option<(usize, usize)> {
        let order = self.browse_order();
        let at = order.iter().position(|k| Some(*k) == self.featured_key())?;
        Some((at + 1, order.len()))
    }

    /// Select the aircraft `delta` steps on from the featured one, wrapping.
    pub fn step(&mut self, delta: i32) {
        let order = self.browse_order();
        if order.is_empty() {
            return;
        }
        let at = order.iter().position(|k| Some(*k) == self.featured_key()).unwrap_or(0);
        let next = (at as i64 + i64::from(delta)).rem_euclid(order.len() as i64) as usize;
        self.selected = Some(order[next].clone());
    }

    pub fn is_empty(&self) -> bool {
        self.plots.is_empty()
    }
}

/// The view to ease toward: every plot, plus us, framed.
pub(crate) fn target_view(
    home: Option<(f64, f64)>,
    pts: &[(f64, f64)],
    aspect: f64,
) -> (f64, f64, f64) {
    let all: Vec<(f64, f64)> = home.into_iter().chain(pts.iter().copied()).collect();
    if all.is_empty() {
        return (20.0, 0.0, 360.0);
    }
    let (clat, clon) = match home {
        Some(h) => h,
        None => {
            let n = all.len() as f64;
            let lon_ref = all[0].1;
            (
                all.iter().map(|p| p.0).sum::<f64>() / n,
                wrap180(lon_ref + all.iter().map(|p| wrap180(p.1 - lon_ref)).sum::<f64>() / n),
            )
        }
    };
    let mut max_dlat = 0.0f64;
    let mut max_dlon = 0.0f64;
    for &(lat, lon) in &all {
        max_dlat = max_dlat.max((lat - clat).abs());
        max_dlon = max_dlon.max(wrap180(lon - clon).abs());
    }
    let need_lon = 2.0 * max_dlon * PAD;
    let need_lat = 2.0 * max_dlat * PAD;
    let lon_span = need_lon.max(need_lat / aspect.max(1e-3)).clamp(MIN_LON_SPAN, 360.0);
    let lat_span = (lon_span * aspect).min(180.0);
    let clat = if lat_span >= 180.0 {
        0.0
    } else {
        clat.clamp(-90.0 + lat_span / 2.0, 90.0 - lat_span / 2.0)
    };
    (clat, clon, lon_span)
}

/// Draw the map. Returns the key of the aircraft clicked this frame, if any.
pub fn show(
    ui: &mut Ui,
    state: &mut HfdlMapState,
    home: Option<(f64, f64)>,
    now: i64,
    max_h: f32,
) -> Option<String> {
    let avail_w = ui.available_width();
    if avail_w < MIN_HEIGHT {
        return None;
    }
    let h = max_h.min(avail_w).max(MIN_HEIGHT);
    let (rect, resp) = ui.allocate_exact_size(vec2(avail_w, h), Sense::click_and_drag());
    if !ui.is_rect_visible(rect) {
        return None;
    }
    let map = theme::map();
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 0.0, map.sea);

    // A snapshot of the table: it is a handful of aircraft, and copying it
    // leaves `state` free for the selection the interaction sets. The key order
    // is the table's own, which is stable between frames.
    let live: Vec<(String, HfdlPlot)> =
        state.plots().map(|(k, p)| (k.clone(), p.clone())).collect();

    // ── the view ──
    let aspect = (rect.height() / rect.width()) as f64;
    let pts: Vec<(f64, f64)> = live.iter().map(|(_, a)| (a.lat, a.lon)).collect();
    let (t_clat, t_clon, t_span) = target_view(home, &pts, aspect);
    let view = &mut state.view;
    if !view.initialized {
        view.clat = t_clat;
        view.clon = t_clon;
        view.lon_span = t_span;
        view.initialized = true;
    } else if view.manual {
        view.clamp(aspect);
    } else {
        view.clat += (t_clat - view.clat) * EASE;
        view.clon = wrap180(view.clon + wrap180(t_clon - view.clon) * EASE);
        view.lon_span += (t_span - view.lon_span) * EASE;
        let settled = (view.clat - t_clat).abs() < 0.02
            && wrap180(t_clon - view.clon).abs() < 0.02
            && (view.lon_span - t_span).abs() < 0.02;
        if !settled {
            crate::repaint::after_ms(ui.ctx(), 16);
        }
    }
    if interact(ui, view, &resp, aspect) {
        crate::repaint::animate(ui.ctx());
    }
    let (clat, clon, lon_span) = (view.clat, view.clon, view.lon_span);
    let lat_span = lon_span * aspect;

    let dot_r = draw_base(&p, rect, clat, clon, lon_span, lat_span, map);

    // Nothing to plot yet is the normal state on a quiet channel — say so, so a
    // blank map is not read as a broken one. An HFDL position only arrives when
    // an aircraft downlinks a performance- or frequency-data record; squitters
    // carry the ground station, not a fix.
    if state.is_empty() {
        p.text(
            rect.center(),
            Align2::CENTER_CENTER,
            tr!("hfdlmap-no-aircraft-located-yet"),
            FontId::proportional(11.0),
            alpha(map.station, 160.0),
        );
    }

    let project = |lat: f64, lon: f64| {
        let dlon = wrap180(lon - clon);
        pos2(
            rect.left() + (0.5 + (dlon / lon_span) as f32) * rect.width(),
            rect.top() + (0.5 - ((lat - clat) / lat_span) as f32) * rect.height(),
        )
    };

    // Which target the pointer is over, decided before anything is drawn so the
    // hovered one can be drawn last and on top.
    let pointer = resp.hover_pos();
    let mut hover: Option<usize> = None;
    let mut best = HIT_RADIUS;
    for (i, (_, a)) in live.iter().enumerate() {
        let c = project(a.lat, a.lon);
        if !rect.contains(c) {
            continue;
        }
        if let Some(m) = pointer {
            let d = c.distance(m);
            if d <= best {
                best = d;
                hover = Some(i);
            }
        }
    }

    let font = FontId::monospace(9.0);
    let selected = state.featured_key().cloned();
    let tint_for = |key: &str, top: bool| -> eframe::egui::Color32 {
        if selected.as_deref() == Some(key) {
            VIEWED
        } else if top {
            map.hover
        } else {
            map.station
        }
    };

    // ── trails, under everything: a ring where each aircraft was first heard
    // and a line through every fix since. The viewed one's goes on top. ──
    let draw_trail = |key: &str, a: &HfdlPlot| {
        if a.trail.len() < 2 {
            return;
        }
        let viewed = selected.as_deref() == Some(key);
        let tint =
            alpha(if viewed { VIEWED } else { map.station }, if viewed { 220.0 } else { 120.0 });
        let width = if viewed { 1.8 } else { 1.0 };
        let pts: Vec<_> = a.trail.iter().map(|&(lat, lon)| project(lat, lon)).collect();
        for w in pts.windows(2) {
            // A hop across the map's seam would draw the long way round.
            if (w[1].x - w[0].x).abs() < rect.width() * 0.5 {
                p.line_segment([w[0], w[1]], (width, tint));
            }
        }
        p.circle_stroke(pts[0], 2.5, (width, tint));
    };
    for (key, a) in &live {
        if selected.as_deref() != Some(key.as_str()) {
            draw_trail(key, a);
        }
    }
    if let Some((key, a)) = live.iter().find(|(k, _)| selected.as_deref() == Some(k.as_str())) {
        draw_trail(key, a);
    }

    // ── targets, under the data blocks ──
    let draw_target = |key: &str, a: &HfdlPlot, top: bool| {
        let c = project(a.lat, a.lon);
        if !rect.contains(c) && !top {
            return;
        }
        let tint = tint_for(key, top);
        let r = if top || selected.as_deref() == Some(key) { TARGET_R + 1.0 } else { TARGET_R };
        // A halo so it stays readable over the dotted land.
        p.circle_filled(c, r + 2.0, alpha(map.sea, 170.0));
        p.rect_stroke(
            Rect::from_center_size(c, vec2(r * 2.0, r * 2.0)),
            0.0,
            (1.4, tint),
            eframe::egui::StrokeKind::Middle,
        );
    };
    for (i, (key, a)) in live.iter().enumerate() {
        if hover != Some(i) {
            draw_target(key, a, false);
        }
    }
    if let Some(i) = hover {
        let (key, a) = &live[i];
        draw_target(key, a, true);
    }

    // ── the data blocks ──
    // The selected and the hovered always; the rest in the table's stable order,
    // each only where its block misses the symbols already placed. The map
    // carries few enough targets that the greedy placement rarely drops one, but
    // it is the same placement the ADS-B and AIS charts use, so a crowded
    // picture culls the same way rather than piling up.
    let mut labels = Vec::new();
    for (i, (key, a)) in live.iter().enumerate() {
        let c = project(a.lat, a.lon);
        if !rect.contains(c) {
            continue;
        }
        let top = hover == Some(i);
        let is_sel = selected.as_deref() == Some(key.as_str());
        let tint = tint_for(key, top);
        let line2 = match a.snr_db {
            Some(snr) => format!("{snr:.0} dB  {:.3}M", a.freq_khz as f32 / 1e3),
            None => format!("{:.3}M", a.freq_khz as f32 / 1e3),
        };
        labels.push(MapLabel {
            at: c,
            r: if top || is_sel { TARGET_R + 1.0 } else { TARGET_R },
            tick_from: 0.7,
            tick: alpha(tint, 110.0),
            lines: vec![(a.label.clone(), alpha(tint, 240.0)), (line2, alpha(tint, 190.0))],
            must: top || is_sel,
            rank: if top || is_sel { 0 } else { 1 },
            key: i as u32,
        });
    }
    // Our own mark is drawn over the blocks, so they keep off it.
    let marks: Vec<Rect> = home
        .map(|(lat, lon)| Rect::from_center_size(project(lat, lon), vec2(16.0, 16.0)))
        .into_iter()
        .collect();
    map_labels::draw(&p, rect, &font, labels, &marks);

    // ── us ──
    if let Some((lat, lon)) = home {
        let c = project(lat, lon);
        p.circle_filled(c, dot_r + 5.0, alpha(map.home, 55.0));
        p.circle_filled(c, 3.4, map.home);
        p.circle_stroke(c, 6.5, (1.2, alpha(map.home, 170.0)));
    }

    // ── interaction ──
    let mut clicked = None;
    if let Some(i) = hover {
        let (key, a) = &live[i];
        let mut tip = a.label.clone();
        tip.push_str(&format!("\n{:.4}, {:.4}", a.lat, a.lon));
        tip.push_str(&tr!("hfdlmap-mhz", e3 = format!("{:.3}", a.freq_khz as f32 / 1e3)));
        if let Some(snr) = a.snr_db {
            tip.push_str(&format!("\n{snr:.0} dB"));
        }
        tip.push_str(&tr!(
            "hfdlmap-fix",
            fixes = a.fixes,
            es = if a.fixes == 1 { "" } else { "es" }
        ));
        tip.push_str(&tr!("hfdlmap-heard-ago", last_at = fmt_age(now - a.last_at)));
        if let Some((hlat, hlon)) = home {
            let km = sdroxide_types::distance_km((hlat, hlon), (a.lat, a.lon));
            let bear = sdroxide_types::bearing_deg((hlat, hlon), (a.lat, a.lon));
            tip.push_str(&format!("\n{km:.0} km   {bear:.0}°"));
        }
        resp.clone().on_hover_text(tip);
        if resp.clicked() {
            state.selected = Some(key.clone());
            clicked = Some(key.clone());
        }
    } else if resp.clicked() {
        // A click on empty map clears the selection, the way the ADS-B picture
        // does.
        state.selected = None;
    }

    clicked
}

/// A short age, for a tooltip: `12 s`, `4 min`, `2 h`.
fn fmt_age(secs: i64) -> String {
    let s = secs.max(0);
    if s < 90 {
        format!("{s} s")
    } else if s < 5400 {
        format!("{value} min", value = s / 60)
    } else {
        format!("{} h", s / 3600)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sdroxide_types::HfdlFix;

    fn decode(unix: i64, fix: Option<HfdlFix>) -> HfdlDecode {
        HfdlDecode {
            unix,
            kind: "performance-data".into(),
            gs: None,
            freq_khz: 21_931,
            snr_db: Some(12.0),
            freq_skew_hz: None,
            fec_corrected: None,
            details: "{}".into(),
            position: fix,
        }
    }

    fn fix(icao: Option<&str>, id: Option<u32>, lat: f64, lon: f64) -> HfdlFix {
        HfdlFix {
            lat,
            lon,
            aircraft_id: id,
            icao: icao.map(str::to_owned),
            flight: Some("BAW123".into()),
        }
    }

    fn plot_of<'a>(m: &'a HfdlMapState, key: &str) -> Option<&'a HfdlPlot> {
        m.plots().find(|(k, _)| k.as_str() == key).map(|(_, p)| p)
    }

    #[test]
    fn an_acars_registration_reaches_the_plot() {
        let mut m = HfdlMapState::default();
        let mut acars = decode(100, None);
        acars.kind = "acars".into();
        acars.details =
            r#"{"who":{"dir":"downlink","gs_id":4,"aircraft_id":12},"reg":"N160AN"}"#.into();
        m.observe(&[acars, decode(101, Some(fix(None, Some(12), 40.0, -40.0)))], 102);
        assert_eq!(plot_of(&m, "ac:12").unwrap().reg.as_deref(), Some("N160AN"));
    }

    #[test]
    fn a_logon_confirm_resolves_the_icao() {
        let mut m = HfdlMapState::default();
        let mut logon = decode(100, None);
        logon.kind = "logon-confirm".into();
        logon.details = r#"{"icao":"A1B2C3","assigned_id":7}"#.into();
        m.observe(&[logon, decode(101, Some(fix(None, Some(7), 40.0, -40.0)))], 102);
        assert_eq!(plot_of(&m, "ac:7").unwrap().icao.as_deref(), Some("A1B2C3"));
        // Another channel's alias 7 is a different aircraft.
        let mut other = decode(103, Some(fix(None, Some(7), 41.0, -41.0)));
        other.freq_khz = 8_977;
        let mut m2 = HfdlMapState::default();
        m2.observe(&[other], 104);
        assert_eq!(plot_of(&m2, "ac:7").unwrap().icao, None);
    }

    #[test]
    fn observe_keeps_the_newest_fix_per_identity() {
        let mut m = HfdlMapState::default();
        let now = 1_000;
        // Newest first, as the status log is.
        m.observe(
            &[
                decode(now, Some(fix(Some("040087"), Some(0x42), 50.0, -3.0))),
                decode(now - 300, Some(fix(Some("040087"), Some(0x42), 49.0, -2.0))),
            ],
            now,
        );
        assert_eq!(m.len(), 1, "one aircraft, one plot");
        let (key, plot) = m.plots().next().unwrap();
        assert_eq!(key, "icao:040087");
        assert!((plot.lat - 50.0).abs() < 1e-9, "the newer fix wins");
        assert_eq!(plot.fixes, 2, "both fixes count");
        assert_eq!(plot.trail, [(49.0, -2.0), (50.0, -3.0)], "and both are on the trail");
    }

    #[test]
    fn the_trail_starts_where_first_heard_and_follows_each_fix() {
        let mut m = HfdlMapState::default();
        let f = |t, lat, lon| decode(t, Some(fix(Some("040087"), Some(1), lat, lon)));
        m.observe(&[f(100, 10.0, 20.0)], 100);
        m.observe(&[f(200, 11.0, 21.0), f(100, 10.0, 20.0)], 200);
        m.observe(&[f(300, 11.0, 21.0), f(200, 11.0, 21.0)], 300);
        let p = plot_of(&m, "icao:040087").unwrap();
        assert_eq!(p.trail, [(10.0, 20.0), (11.0, 21.0)], "a repeat position adds nothing");
        assert_eq!((p.lat, p.lon), (11.0, 21.0));
    }

    #[test]
    fn the_card_follows_each_new_position() {
        let mut m = HfdlMapState::default();
        let a = decode(100, Some(fix(Some("AAAAAA"), Some(1), 1.0, 1.0)));
        let b = decode(200, Some(fix(Some("BBBBBB"), Some(2), 2.0, 2.0)));
        m.observe(&[b.clone(), a.clone()], 200);
        m.step(1);
        assert_eq!(m.featured_key().unwrap(), "icao:AAAAAA", "stepped back to the older one");
        m.observe(&[b.clone(), a.clone()], 210);
        assert_eq!(m.featured_key().unwrap(), "icao:AAAAAA", "a re-sent snapshot changes nothing");
        let a2 = decode(300, Some(fix(Some("AAAAAA"), Some(1), 1.5, 1.5)));
        m.step(1);
        m.observe(&[a2, b, a], 300);
        assert_eq!(m.featured_key().unwrap(), "icao:AAAAAA", "the aircraft that just reported");
        assert_eq!(m.browse_position(), Some((1, 2)));
    }

    #[test]
    fn stepping_walks_the_aircraft_newest_first_and_wraps() {
        let mut m = HfdlMapState::default();
        m.observe(
            &[
                decode(300, Some(fix(Some("AAAAAA"), Some(1), 1.0, 1.0))),
                decode(200, Some(fix(Some("BBBBBB"), Some(2), 2.0, 2.0))),
                decode(100, Some(fix(Some("CCCCCC"), Some(3), 3.0, 3.0))),
            ],
            300,
        );
        assert_eq!(m.featured_key().unwrap(), "icao:AAAAAA", "newest is shown first");
        assert_eq!(m.browse_position(), Some((1, 3)));
        m.step(1);
        assert_eq!(m.featured_key().unwrap(), "icao:BBBBBB");
        m.step(2);
        assert_eq!(m.featured_key().unwrap(), "icao:AAAAAA", "wraps past the oldest");
        m.step(-1);
        assert_eq!(m.browse_position(), Some((3, 3)));
    }

    #[test]
    fn observe_is_idempotent_on_a_repeated_snapshot() {
        let mut m = HfdlMapState::default();
        let log = [decode(1_000, Some(fix(Some("040087"), None, 50.0, -3.0)))];
        m.observe(&log, 1_000);
        m.observe(&log, 1_000);
        m.observe(&log, 1_000);
        let plot = plot_of(&m, "icao:040087").unwrap();
        assert_eq!(plot.fixes, 1, "the same fix must not count three times");
    }

    #[test]
    fn a_newer_fix_moves_the_plot_and_counts() {
        let mut m = HfdlMapState::default();
        m.observe(&[decode(1_000, Some(fix(Some("040087"), None, 50.0, -3.0)))], 1_000);
        m.observe(&[decode(1_060, Some(fix(Some("040087"), None, 51.0, -4.0)))], 1_060);
        let plot = plot_of(&m, "icao:040087").unwrap();
        assert!((plot.lon + 4.0).abs() < 1e-9);
        assert_eq!(plot.fixes, 2);
    }

    #[test]
    fn old_plots_are_retired() {
        let mut m = HfdlMapState::default();
        m.observe(&[decode(1_000, Some(fix(Some("040087"), None, 50.0, -3.0)))], 1_000);
        m.observe(&[], 1_000 + PLOT_STALE_S + 1);
        assert!(m.is_empty(), "a plot nothing refreshes must come off the map");
    }

    #[test]
    fn a_decode_without_a_position_plots_nothing() {
        let mut m = HfdlMapState::default();
        m.observe(&[decode(1_000, None)], 1_000);
        assert!(m.is_empty());
    }

    #[test]
    fn the_target_view_frames_every_plot() {
        let pts = [(-10.0, -20.0), (30.0, 40.0)];
        let (clat, clon, span) = target_view(None, &pts, 0.5);
        assert!((clat - 10.0).abs() < 1e-6, "mid latitude: {clat}");
        assert!(wrap180(clon - 10.0).abs() < 1e-6, "mid longitude: {clon}");
        // Wide enough that both points fall inside the frame.
        assert!(span >= 2.0 * 30.0 * PAD - 1e-6, "span {span}");
    }
}
