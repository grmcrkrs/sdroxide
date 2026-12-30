use super::{SdroxideApp,settings::SettingsTab};
use eframe::egui::{self, RichText,Color32};
use sdroxide_types::{QsoRecord, Band,Command,SpotKind};
use crate::time::now_unix;

impl SdroxideApp {
    pub(super) fn hunt_results(&mut self){
        for i in (0..self.post_jobs.len()).rev(){
            if self.post_jobs[i].is_finished(){
                self.spot_notice=self.post_jobs.swap_remove(i).join().unwrap_or_else(|_|"POTA status unknown".into());
                self.push_net_log(self.spot_notice.clone());
            }
        }
    }
    pub(super) fn hunt_panel(&mut self,ui:&mut egui::Ui,cmds:&mut Vec<Command>){
        let green=Color32::from_rgb(84,237,172);
        let cyan=Color32::from_rgb(81,215,247);
        let muted=Color32::from_rgb(157,180,205);
        let dial=self.state.rx_freq_hz();
        egui::Panel::right(crate::layout::salted_id(ui.ctx(),"hunter-right"))
        .resizable(true).default_size(330.).size_range(286.0..=440.0)
        .frame(egui::Frame::new().fill(Color32::from_rgb(8,18,32)).inner_margin(10))
        .show(ui,|ui|{
            ui.horizontal(|ui|{
                ui.label(RichText::new("LIVE SPOTS").strong().size(16.).color(cyan));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center),|ui|{
                    if ui.small_button("Hide").clicked(){self.hunt_dock=false;}
                    if ui.small_button("All filters").clicked(){self.show_spots=true;}
                });
            });
            ui.horizontal(|ui|{
                egui::ComboBox::from_id_salt("hunter-band").width(65.).selected_text(self.hunt_band.map_or("All bands",Band::label)).show_ui(ui,|ui|{
                    ui.selectable_value(&mut self.hunt_band,None,"All bands");
                    for b in Band::ALL {if b!=Band::Gen{ui.selectable_value(&mut self.hunt_band,Some(b),b.label());}}
                });
                egui::ComboBox::from_id_salt("hunter-mode").width(70.).selected_text(self.hunt_mode).show_ui(ui,|ui|{
                    for m in ["All","SSB","CW","FM","AM","FT8","FT4","RTTY","Digital"]{ui.selectable_value(&mut self.hunt_mode,m,m);}
                });
                ui.checkbox(&mut self.hunt_fresh,"10 min");
            });
            ui.horizontal(|ui|{
                for k in [SpotKind::Pota,SpotKind::Sota,SpotKind::DxCluster] {
                    ui.checkbox(&mut self.view.spot_kinds_shown[k.index()],k.label());
                }
            });
            ui.checkbox(&mut self.show_worked,"Show worked today (UTC)");
            if !self.spot_notice.is_empty(){
                ui.label(RichText::new(&self.spot_notice).size(12.).color(cyan));
            }
            let mut rows:Vec<_>=self.spots.iter().chain(self.tci_spots.iter()).filter(|s|self.spot_visible(s)).cloned().collect();
            rows.sort_by_key(|s|std::cmp::Reverse(s.when_utc));
            let at=|s:&sdroxide_types::Spot| (s.freq_hz-dial).abs()<=250.;
            let tuned=self.hunt_selection.as_ref().filter(|s|at(s) && self.spot_visible(s)).or_else(||rows.iter().find(|s|at(s))).cloned();
            ui.separator();
            if let Some(mut s)=tuned {
                let button=egui::Button::new(RichText::new(&s.call).monospace().size(29.).strong().color(green))
                    .fill(Color32::from_rgb(10,49,48)).stroke(egui::Stroke::new(1.,green));
                if ui.add_sized([ui.available_width(),48.],button).on_hover_text("Open a log entry for this station").clicked(){
                    s.freq_hz=dial;self.hunt_entry(&s);
                }
                ui.label(RichText::new(format!("LOG CONTACT    {:.4}   {}   {}",dial/1e6,s.mode,s.reference.as_deref().unwrap_or(""))).size(12.).color(green));
                ui.add(egui::Label::new(RichText::new(&s.comment).size(12.).color(muted)).truncate()).on_hover_text(&s.comment);
            }else{
                ui.label(RichText::new(format!("{:.4} MHz",dial/1e6)).strong().size(23.));
                ui.label("Choose a spot to tune");
            }
            ui.separator();
            ui.horizontal(|ui|{
                let has=self.net_cfg_edit.auto_upload;
                let q=if has && self.net_cfg_edit.auto_upload_qrz && !self.net_cfg_edit.qrz_logbook_key.is_empty() {"QRZ on"}else{"QRZ off"};
                let w=if self.net_cfg_edit.wrl_api_key.is_empty() {"Set WRL key"}else if has && self.net_cfg_edit.auto_upload_wrl {"WRL on"}else{"WRL off"};
                if ui.small_button(q).clicked(){
                    self.show_settings=true;self.settings_tab=SettingsTab::Uploads;
                    self.settings_upload_tab=sdroxide_types::UploadTarget::QrzLogbook;
                }
                if ui.small_button(format!("LoTW export   ·   {w}")).clicked(){
                    self.show_settings=true;self.settings_tab=SettingsTab::Uploads;
                    self.settings_upload_tab=sdroxide_types::UploadTarget::Wrl;
                }
            });
            if !self.wrl_status.is_empty(){ui.label(RichText::new(&self.wrl_status).size(11.).color(muted));}
            if let Some(r)=self.qso_log.last(){
                let status=|sent|if sent {"sent"}else{"—"};
                ui.label(RichText::new(format!("{}   QRZ {}   LoTW {}   WRL {}",r.call,status(r.qrz_sent),status(r.lotw_sent),status(r.wrl_sent))).size(11.).color(muted));
            }
            ui.separator();
            ui.label(RichText::new(format!("{} spots   ·   Newest first   ·   Click to tune",rows.len())).size(12.).color(muted));
            egui::ScrollArea::vertical().id_salt("hunter-list").show(ui,|ui|{
                if rows.is_empty(){ui.label("No matching reports. Try All bands or clear 10 min.");}
                for s in &rows {
                    ui.push_id(s.id,|ui|{
                        let age=(now_unix()-s.when_utc).max(0);
                        let time=if age<60{format!("{age}s")}else{format!("{}m",age/60)};
                        let (rect,resp)=ui.allocate_exact_size(egui::vec2(ui.available_width(),56.),egui::Sense::click());
                        if ui.is_rect_visible(rect){
                            let p=ui.painter_at(rect);
                            let bg=if at(s){Color32::from_rgb(15,57,65)}else if resp.hovered(){Color32::from_rgb(29,52,77)}else{Color32::from_rgb(14,29,48)};
                            p.rect_filled(rect.shrink(1.),4.,bg);
                            let left=rect.left_top()+egui::vec2(9.,6.);
                            p.text(left,egui::Align2::LEFT_TOP,&s.call,egui::FontId::monospace(17.),if at(s){green}else{Color32::WHITE});
                            p.text(rect.right_top()+egui::vec2(-9.,6.),egui::Align2::RIGHT_TOP,format!("{:.4}",s.freq_hz/1e6),egui::FontId::monospace(16.),cyan);
                            p.text(left+egui::vec2(0.,24.),egui::Align2::LEFT_TOP,format!("{}   {}   {}",s.kind.label(),s.mode,s.reference.as_deref().unwrap_or("")),egui::FontId::proportional(12.),muted);
                            p.text(rect.right_top()+egui::vec2(-9.,30.),egui::Align2::RIGHT_TOP,time,egui::FontId::proportional(12.),muted);
                        }
                        if resp.on_hover_text(&s.comment).clicked(){self.select_spot(s,cmds);}
                    });
                }
            });
        });
    }
}

fn same_activation(r:&QsoRecord,s:&sdroxide_types::Spot,now:i64)->bool {
    if r.start_utc.div_euclid(86400)!=now.div_euclid(86400)
        || !r.call.eq_ignore_ascii_case(&s.call)
        || Band::containing(r.freq_hz)!=Band::containing(s.freq_hz)
        || !(r.mode.eq_ignore_ascii_case(&s.mode) ||
             (super::spots::mode_matches("SSB",&r.mode) && super::spots::mode_matches("SSB",&s.mode))) {return false;}
    if !r.sig_info.is_empty(){
        return s.reference.as_deref().is_some_and(|p|p.eq_ignore_ascii_case(&r.sig_info));
    }
    (r.freq_hz-s.freq_hz).abs()<=250.
}
fn pota_body(r:&QsoRecord,source:Option<&str>, now:i64)->Option<String>{
    if !r.sig.eq_ignore_ascii_case("POTA") || !source?.eq_ignore_ascii_case(&r.call)
       || r.my_call.is_empty() || r.my_call.eq_ignore_ascii_case(&r.call)
       || r.sig_info.trim().is_empty() || !r.freq_hz.is_finite() || r.freq_hz<=0.
       || !(-60..=600).contains(&(now-r.start_utc)) { return None; }
    let mode=match r.mode.to_ascii_uppercase().as_str(){
        "SSB"|"USB"|"LSB"|"PHONE"=>"SSB","CW"=>"CW","FM"|"NFM"=>"FM","AM"=>"AM",
        "FT8"=>"FT8","FT4"=>"FT4","RTTY"=>"RTTY",_=>return None,
    };
    Some(serde_json::json!({"activator":r.call,"spotter":r.my_call,
        "frequency":format!("{:.1}",r.freq_hz/1000.),"reference":r.sig_info,
        "mode":mode,"source":"SDRoxide Hunter","comments":""}).to_string())
}
fn post_spot(url:&str,call:&str,body:&str)->String {
    let agent:ureq::Agent=ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(12)))
        .max_redirects(0).http_status_as_error(false).build().into();
    let result=agent.post(url).header("Content-Type","application/json")
        .header("User-Agent","SDRoxide-Hunter/1.9").send(body);
    match result {
        Ok(mut r) if r.status().is_success()=>{
            let reply=r.body_mut().read_to_string().unwrap_or_default();
            let json=serde_json::from_str::<serde_json::Value>(&reply).unwrap_or_default();
            if json["success"]==false || !json["error"].is_null() || reply.trim_start().starts_with('<'){
                format!("{call} saved · POTA re-spot unconfirmed")
            }else{format!("{call} saved · POTA accepted re-spot (HTTP {})",r.status().as_u16())}
        }
        Ok(r)=>format!("{call} saved · POTA re-spot failed (HTTP {})",r.status().as_u16()),
        Err(_)=>format!("{call} saved · POTA status unknown. Check feed.")
    }
}
impl SdroxideApp {
    pub(super) fn hunt_worked(&self,s:&sdroxide_types::Spot)->bool {
        if !matches!(s.kind,SpotKind::Pota|SpotKind::Sota|SpotKind::DxCluster|SpotKind::Tci){return false;}
        let now=now_unix();
        self.qso_log.iter().rev().any(|r|same_activation(r,s,now))
    }
    pub(super) fn after_contact(&mut self,r:&QsoRecord,enabled:bool,source:Option<&str>){
        self.spot_notice=format!("{} saved",r.call);
        if !enabled{return;}
        let now=now_unix();
        let Some(body)=pota_body(r,source,now) else {
            self.spot_notice.push_str(" · POTA skipped (check time, call or mode)");return;
        };
        if self.qso_log.iter().any(|a|a.id!=r.id && a.call==r.call && a.sig_info==r.sig_info && a.band==r.band && a.mode==r.mode && (r.start_utc-a.start_utc).abs()<600){
            self.spot_notice.push_str(" · repeat re-spot skipped"); return;
        }
        self.spot_notice.push_str(" · sending POTA re-spot");
        let call=r.call.clone();
        self.post_jobs.push(std::thread::spawn(move||post_spot("https://api.pota.app/spot/",&call,&body)));
    }
}
