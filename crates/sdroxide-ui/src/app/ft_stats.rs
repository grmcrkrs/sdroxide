use sdroxide_types::{DigiStatus, Mode, QsoRecord, QsoStep, adif_band, grid_distance_km};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap,BTreeSet};

#[derive(Serialize,Deserialize,PartialEq,Clone,Default)]
struct Attempt {
    #[serde(default)] setup:String,
    call:String, band:String, start:i64, first:i64, tx:usize, km:Option<u32>,
    sent:Option<i16>, received:Option<i16>, elapsed:Option<i64>,
}

#[derive(Default)]
pub(super) struct Stats {
    setup:String, rows:Vec<Attempt>, open:bool, error:bool,
}

fn path()->Option<std::path::PathBuf>{
    Some(sdroxide_config::config_dir().ok()?.join("ft8-attempts.json"))
}

fn rate(rows:impl Iterator<Item=impl std::borrow::Borrow<Attempt>>)->String {
    let mut all=BTreeSet::new();
    let mut wins=BTreeSet::new();
    for item in rows {
        let r=item.borrow();
        all.insert(r.call.clone());
        if r.elapsed.is_some(){wins.insert(r.call.clone());}
    }
    if all.is_empty(){return "0/0".into()}
    format!("{}/{} · {:.0}%",wins.len(),all.len(),100.*wins.len() as f64/all.len() as f64)
}

fn bucket(km:Option<u32>)->&'static str {
    match km {Some(0..=999)=>"Under 1,000 km",Some(1000..=4999)=>"1,000–4,999 km",
        Some(_)=>"5,000+ km",None=>"Unknown distance"}
}

impl Stats {
    pub(super) fn load()->Self {
        let mut stats=Self::default();
        if let Some(p)=path().filter(|p|p.exists()){
            match std::fs::read(p).ok().and_then(|b|serde_json::from_slice(&b).ok()){
                Some(rows)=>stats.rows=rows,None=>stats.error=true
            }
        }
        stats.setup=stats.rows.last().map(|r|r.setup.clone()).unwrap_or_default();
        stats
    }
    fn save(&mut self){
        if self.error{return}
        self.error=(||{
            let p=path()?;
            let tmp=p.with_extension("json.tmp");
            std::fs::write(&tmp,serde_json::to_vec(&self.rows).ok()?).ok()?;
            std::fs::rename(tmp,p).ok()
        })().is_none();
    }
    pub(super) fn observe(&mut self,s:&DigiStatus,hz:f64,now:i64){
        if s.mode!=Mode::Ft8 || matches!(s.step,QsoStep::Idle|QsoStep::WaitCq|QsoStep::Confirming){return}
        let (Some(call),Some(q))=(&s.dx_call,&s.qso) else{return};
        let tx=s.transcript.iter().filter(|l|l.tx && l.text.split_whitespace().next().is_some_and(|c|c.trim_matches(['<','>']).eq_ignore_ascii_case(call))).count();
        if tx==0{return}
        let call=call.to_ascii_uppercase();
        let km=s.dx_grid.as_deref().and_then(|g|grid_distance_km(&s.config.my_grid,g)).map(|d|d.round() as u32);
        let row=self.rows.iter_mut().rev().find(|r|r.start==q.started_utc && r.call==call);
        if let Some(r)=row{
            if r.elapsed.is_some(){return}
            let old=r.clone();
            r.tx=r.tx.max(tx);
            r.km=km.or(r.km);
            r.sent=q.rpt_sent.or(r.sent);
            r.received=q.rpt_rcvd.or(r.received);
            if old==*r{return}
        }else{
            self.rows.push(Attempt{setup:self.setup.trim().to_owned(),call,band:adif_band(hz).into(),start:q.started_utc,first:now,
                tx,km,sent:q.rpt_sent,received:q.rpt_rcvd,elapsed:None});
        }
        self.save();
    }
    pub(super) fn finish(&mut self,q:&QsoRecord){
        if !q.mode.eq_ignore_ascii_case("FT8"){return}
        if let Some(r)=self.rows.iter_mut().rev().find(|r|r.start==q.start_utc && r.call.eq_ignore_ascii_case(&q.call)){
            r.elapsed=Some((q.end_utc-r.first).max(0));
            r.sent=q.rst_sent;
            r.received=q.rst_rcvd;
            r.km=q.grid.as_deref().and_then(|g|grid_distance_km(&q.my_grid,g)).map(|d|d.round() as u32).or(r.km);
            self.save();
        }
    }
    fn csv(&self)->String {
        let mut out=String::from("program,mode,first_tx_unix_utc,setup,call,band,km,tx_count,completed,seconds,sent_db,received_db\n");
        for r in &self.rows {
            let setup=r.setup.replace('"',"\"\"");
            let guard=if setup.starts_with(['=', '+', '-', '@']){"'"}else{""};
            out.push_str(&format!("Hunter,FT8,{},\"{guard}{setup}\",{},{},{},{},{},{},{},{}\n",
                r.first,r.call,r.band,r.km.map(|x|x.to_string()).unwrap_or_default(),r.tx,r.elapsed.is_some(),
                r.elapsed.map(|x|x.to_string()).unwrap_or_default(),r.sent.map(|x|x.to_string()).unwrap_or_default(),
                r.received.map(|x|x.to_string()).unwrap_or_default()));
        }
        out
    }
    pub(super) fn show(&mut self,ui:&mut eframe::egui::Ui){
        use eframe::egui::{self,RichText};
        let today=crate::time::now_unix().div_euclid(86400);
        let day=rate(self.rows.iter().filter(|r|r.first.div_euclid(86400)==today));
        let label = if ui.available_width() >= 415.0 { format!("FT8 STATS   {day}   ›") }
            else { "FT8 STATS  ›".to_string() };
        let hint = if self.error { "FT8 stats storage unavailable".to_string() }
            else { format!("Today (UTC) · {day} · Open station statistics") };
        if ui.button(RichText::new(label).size(12.0).color(crate::theme::CYAN()))
            .on_hover_text(hint).clicked() { self.open = true; }

        if !self.open{return}
        let mut export=false;
        egui::Window::new("FT8 · Station statistics").open(&mut self.open).resizable(true).vscroll(true).show(ui.ctx(),|ui|{
            ui.horizontal(|ui|{
                ui.label("Setup");
                ui.add(egui::TextEdit::singleline(&mut self.setup).char_limit(48).hint_text("Antenna / radio / power"));
                export=ui.button("Export CSV").clicked();
            });
            ui.small("Setup applies from the next first transmission.");
            ui.heading(format!("{}  all time",rate(self.rows.iter())));
            ui.label("Unique stations completed / called · begins at first directed TX");
            let wins:Vec<_>=self.rows.iter().filter(|r|r.elapsed.is_some()).collect();
            if !self.rows.is_empty(){
                ui.label(format!("{}/{} attempts completed · {:.0}%",wins.len(),self.rows.len(),100.*wins.len() as f64/self.rows.len() as f64));
            }
            if !wins.is_empty(){
                ui.label(format!("{} QSOs   ·   {:.1} TX per QSO   ·   {:.0} s average",wins.len(),
                    wins.iter().map(|r|r.tx).sum::<usize>() as f64/wins.len() as f64,
                    wins.iter().filter_map(|r|r.elapsed).sum::<i64>() as f64/wins.len() as f64));
            }
            let mut groups=BTreeMap::new();
            for r in &self.rows{
                for key in [format!("Band · {}",r.band),format!("Range · {}",bucket(r.km)),format!("Setup · {}",if r.setup.is_empty(){"Unlabeled"}else{&r.setup})]{groups.entry(key).or_insert_with(Vec::new).push(r);}
            }
            ui.separator();
            egui::Grid::new("ft8_rates").show(ui,|ui|{
                for h in ["Group","Unique stations","QSOs / attempts"]{ui.strong(h);}ui.end_row();
                for (k,v) in groups{ui.label(k);ui.label(rate(v.iter().copied()));ui.label(format!("{} / {}",v.iter().filter(|r|r.elapsed.is_some()).count(),v.len()));ui.end_row();}
            });
            ui.separator();
            ui.label("Attempts · newest first · reports in dB");
            egui::Grid::new("ft8_table").striped(true).show(ui,|ui|{
                for h in ["Call","Band","km","TX","Time","Sent","Rcvd"]{ui.strong(h);}ui.end_row();
                let db=|v:Option<i16>|v.map_or("—".into(),|n|format!("{n:+}"));
                for r in self.rows.iter().rev(){
                    ui.label(&r.call);ui.label(&r.band);ui.label(r.km.map_or("—".into(),|n|n.to_string()));
                    ui.label(r.tx.to_string());ui.label(r.elapsed.map_or("—".into(),|n|format!("{n}s")));
                    ui.label(db(r.sent));ui.label(db(r.received));ui.end_row();
                }
            });
        });
        if export {crate::download::save("hunter-ft8.csv",self.csv().as_bytes());}
    }
}
