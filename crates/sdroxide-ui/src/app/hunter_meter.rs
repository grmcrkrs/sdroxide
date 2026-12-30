use eframe::egui;
use sdroxide_types::TxMeters;

#[derive(Default)]
pub(super) struct RigStrip {
    last: Option<TxMeters>,
    keyed: bool,
    zero_since: Option<f64>,
    updated: Option<f64>,
}

impl RigStrip {
    pub(super) fn update(&mut self, sample: Option<TxMeters>, now: f64) {
        if self.updated.is_some_and(|t| now - t > 1.5) { self.zero_since = None; }
        self.updated = Some(now);
        self.keyed = sample.is_some();
        if let Some(tx) = sample {
            self.last = Some(tx);
            if tx.po == Some(0.0) {
                self.zero_since.get_or_insert(now);
                return;
            }
        }
        self.zero_since = None;
    }

    fn warn(&self, now: f64) -> bool {
        self.keyed && self.updated.is_some_and(|t| now - t < 1.5)
            && self.zero_since.is_some_and(|t| now - t >= 2.0)
    }

    pub(super) fn draw(&self, ui: &mut egui::Ui, ft8: bool) {
        let now = ui.input(|i| i.time);
        let live = self.keyed && self.updated.is_some_and(|t| now - t < 1.5);
        let tx = self.last.filter(|_| !self.keyed || live);
        let pct = |v: Option<f32>| v.map_or_else(|| "--".into(), |x| {
            if x > 0.0 && x < 0.01 { "<1%".into() } else { format!("{:.0}%", 100.0*x) }
        });
        let label = if live { "TX" } else if tx.is_some() { "LAST TX" } else { "RIG" };
        let msg = format!("{}   ALC {}   RF {}   SWR {}", label, pct(tx.and_then(|t| t.rig_alc)),
            pct(tx.and_then(|t| t.po)), tx.and_then(|t| t.swr).filter(|v| *v >= 1.0)
                .map_or_else(|| "--".into(), |v| format!("{v:.1}")));
        let warn = ft8 && self.warn(now);
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 17.0), egui::Sense::hover());
        let text = if warn { "TX ACTIVE — NO RF OUTPUT" } else { &msg };
        let color = if warn { egui::Color32::from_rgb(255,85,65) } else if live {
            egui::Color32::from_rgb(90,240,160)
        } else { egui::Color32::from_rgb(159,201,218) };
        let size = (rect.width() / (0.63 * text.chars().count() as f32)).clamp(8.0, 14.0);
        ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, text, egui::FontId::monospace(size), color);
        resp.on_hover_text(format!("{msg}\nX6100 CAT meter levels. RF is a fraction of the radio scale, not amplifier watts. SWR uses the CI-V curve. -- means unavailable."));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_sustained_measured_zero_warns() {
        let mut s = RigStrip::default();
        let sample = |po| Some(TxMeters { po, rig_alc: None, alc: 0.0, swr: None, fwd_w: None,
            rfl_w: None, fwd_detector: None, rev_detector: None });
        for t in 0..=2 { s.update(sample(Some(0.0)), t as f64); }
        assert!(s.warn(2.0));
        assert!(!s.warn(4.0));
        s.update(sample(None), 4.0);
        assert!(!s.warn(4.0));
        s.update(sample(Some(0.1)), 5.0);
        assert!(!s.warn(5.0));
        s.update(None, 6.0);
        assert!(!s.warn(6.0));
    }
}