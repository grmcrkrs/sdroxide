//! Native QRZ download. Imported rows never enter the outgoing upload queue.
use super::SdroxideApp;
use sdroxide_types::{Command, QsoRecord};
use std::sync::mpsc::{Receiver, TryRecvError};

type Page = Result<(Vec<QsoRecord>, u64, bool), String>;

#[derive(Default)]
pub(super) struct Sync {
    pending: Option<Receiver<Page>>,
    key: String,
    cursor: u64,
    due: f64,
    manual: bool,
    added: usize,
    status: String,
    pub(super) upload_status: String,
}

fn parse_page(body: &str, cursor: u64) -> Page {
    // QRZ uses HTML entities inside ADIF, including ampersands. Splitting the
    // entire response as a form would discard everything after ADIF=.
    let (header, data) = body.split_once("ADIF=").unwrap_or((body, ""));
    let field = |name: &str| header.split(['&','\n']).filter_map(|p| p.trim().split_once('='))
        .find(|(k,_)| *k == name).map(|(_,v)| v.trim());
    let count = field("COUNT").and_then(|v| v.parse::<usize>().ok());
    if field("RESULT") == Some("FAIL") && count == Some(0)
        && field("REASON").is_none_or(|s| s.to_ascii_lowercase().contains("no log")) {
        return Ok((Vec::new(), cursor, false));
    }
    if field("RESULT") != Some("OK") {
        return Err("QRZ refused download. Check Logbook key and subscription.".into());
    }
    if count == Some(0) { return Ok((Vec::new(),cursor,false)); }
    let adif = data.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"")
        .replace("&#39;", "'").replace("&amp;", "&");
    let lower = adif.to_ascii_lowercase();
    let ids: Vec<u64> = lower.split("<app_qrzlog_logid:").skip(1).filter_map(|s| {
        let (_, value) = s.split_once('>')?;
        value.trim_start().split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
    }).collect();
    let (rows, swl) = sdroxide_types::adif_to_qso_log_counting_swl(&adif);
    if ids.is_empty() || count != Some(ids.len()) || rows.len() + swl != ids.len()
        || rows.iter().any(|r| r.call.is_empty() || r.start_utc <= 0) {
        return Err("Incomplete QRZ page. Import paused without advancing.".into());
    }
    let next = ids.iter().max().unwrap().saturating_add(1);
    if next <= cursor { return Err("QRZ cursor did not advance".into()); }
    Ok((rows, next, ids.len() >= 250))
}

fn fetch(key: &str, cursor: u64) -> Page {
    let options = format!("MAX:250,AFTERLOGID:{cursor}");
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(35)))
        .max_redirects(0).build().new_agent();
    let body = agent.post("https://logbook.qrz.com/api")
        .send_form([("KEY",key),("ACTION","FETCH"),("OPTION",options.as_str())])
        .and_then(|mut response| response.body_mut().read_to_string())
        .map_err(|_| "QRZ connection failed. Will retry on the next sync.".to_string())?;
    parse_page(&body,cursor)
}

fn fresh(existing: &[QsoRecord], incoming: Vec<QsoRecord>) -> Vec<QsoRecord> {
    let key = |r: &QsoRecord| (r.call.trim().to_ascii_uppercase(),r.band.trim().to_ascii_uppercase(),
        r.mode.trim().to_ascii_uppercase());
    let mut seen = std::collections::HashMap::<_,Vec<i64>>::new();
    for r in existing { seen.entry(key(r)).or_default().push(r.start_utc); }
    incoming.into_iter().filter(|r| {
        let times = seen.entry(key(r)).or_default();
        if times.iter().any(|t| t.abs_diff(r.start_utc) < 120) { return false; }
        times.push(r.start_utc);
        true
    }).collect()
}

impl SdroxideApp {
    pub(super) fn qrz_controls(&mut self, ui: &mut eframe::egui::Ui, cmds: &mut Vec<Command>) {
        ui.group(|ui| {
            ui.strong("QRZ Logbook");
            let cfg = &mut self.net_cfg_edit;
            let ready = !cfg.qrz_logbook_key.trim().is_empty();
            if !ready { ui.label("Enter your Logbook API key in Settings → Uploads → QRZ."); }
            ui.add_enabled_ui(ready, |ui| {
                let mut up = cfg.auto_upload && cfg.auto_upload_qrz;
                let other = !cfg.auto_upload && (cfg.auto_upload_eqsl || cfg.auto_upload_wrl ||
                    cfg.auto_upload_hamqth || cfg.auto_upload_clublog || cfg.wavelog.auto_upload);
                if other {
                    ui.label("Review other enabled targets in Settings → Uploads before enabling automatic upload.");
                } else if ui.checkbox(&mut up, "Upload new contacts to QRZ").changed() {
                    cfg.auto_upload_qrz = up;
                    if up { cfg.auto_upload = true; }
                    cmds.push(Command::SetNetworkConfig(cfg.clone()));
                }
                if ui.checkbox(&mut self.ui_settings.hunter_qrz_download, "Download at startup and every 5 minutes").changed() {
                    super::persist::persist_ui_settings(&self.ui_settings);
                    self.hunter_qrz.due = 0.0;
                    if !self.ui_settings.hunter_qrz_download { self.hunter_qrz.pending = None; }
                }
                if ui.add_enabled(self.hunter_qrz.pending.is_none(), eframe::egui::Button::new("Sync now")).clicked() {
                    self.hunter_qrz.manual = true;
                    self.hunter_qrz.cursor = 0;
                    self.hunter_qrz.due = 0.0;
                }
            });
            for text in [&self.hunter_qrz.status, &self.hunter_qrz.upload_status] {
                if !text.is_empty() { ui.small(text); }
            }
        });
    }

    pub(super) fn qrz_tick(&mut self, now: f64) {
        let key = self.net_cfg_edit.qrz_logbook_key.trim();
        if key != self.hunter_qrz.key {
            self.hunter_qrz = Sync { key: key.to_owned(), manual: self.hunter_qrz.manual, ..Default::default() };
        }
        if key.is_empty() { return; }
        if let Some(rx) = &self.hunter_qrz.pending {
            let result = match rx.try_recv() {
                Err(TryRecvError::Empty) => return,
                Err(_) => Err("QRZ worker stopped".to_string()),
                Ok(x) => x,
            };
            self.hunter_qrz.pending = None;
            self.hunter_qrz.due = now + 300.0;
            self.hunter_qrz.manual = false;
            match result {
                Err(e) => self.hunter_qrz.status = e,
                Ok((records,next,more)) => {
                    let mut rows = fresh(&self.qso_log, records);
                    if !rows.is_empty() {
                        let first = self.next_log_id();
                        for (i,r) in rows.iter_mut().enumerate() {
                            r.id = first + i as u64;
                            r.qrz_sent = true;
                        }
                        let before = self.qso_log.len();
                        self.qso_log.extend(rows);
                        if sdroxide_config::save_qso_log(&self.qso_log).is_err() {
                            self.qso_log.truncate(before);
                            self.hunter_qrz.status = "Could not save QRZ contacts. Cursor unchanged.".into();
                            return;
                        }
                        self.log_index_cache = None;
                        self.hunter_qrz.added += self.qso_log.len() - before;
                    }
                    self.hunter_qrz.cursor = next;
                    if more {
                        self.hunter_qrz.manual = true;
                        self.hunter_qrz.due = now + 1.0;
                    } else {
                        let t = crate::time::now_unix().rem_euclid(86400);
                        self.hunter_qrz.status = format!("Last sync {:02}:{:02} UTC · {} added",t/3600,t/60%60,self.hunter_qrz.added);
                        self.hunter_qrz.added = 0;
                    }
                }
            }
            return;
        }
        let sync = &mut self.hunter_qrz;
        if now < sync.due || !(sync.manual || self.ui_settings.hunter_qrz_download) { return; }
        let (tx,rx) = std::sync::mpsc::channel();
        let cursor = sync.cursor;
        let key = key.to_owned();
        sync.pending = Some(rx);
        sync.status = "Downloading QRZ contacts…".into();
        let _ = std::thread::Builder::new().name("hunter-qrz".into()).spawn(move || {
            let _ = tx.send(fetch(&key,cursor));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn html_page_is_idempotent_and_cross_band_is_preserved() {
        let body = "RESULT=OK&COUNT=1&ADIF=&lt;call:5&gt;W9XYZ&lt;mode:3&gt;FT8&lt;band:3&gt;20m&lt;qso_date:8&gt;20261201&lt;time_on:6&gt;210000&lt;app_qrzlog_logid:2&gt;42&lt;eor&gt;";
        let (rows,next,_) = parse_page(body,0).unwrap();
        assert_eq!(next,43);
        assert!(fresh(&rows,rows.clone()).is_empty());
        let mut other = rows.clone();
        other[0].band = "40m".into();
        assert_eq!(fresh(&rows,other).len(),1);
        assert!(parse_page("RESULT=FAIL&COUNT=0",43).unwrap().0.is_empty());
        assert!(parse_page("RESULT=AUTH&COUNT=0",0).is_err());
        assert!(parse_page("RESULT=OK&COUNT=1&ADIF=",0).is_err());
    }
}