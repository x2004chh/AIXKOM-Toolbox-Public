//! Typed presentation boundary. Do not serialize Db or Row directly to the webview.
use super::*;

impl App {
    pub(super) fn snapshot(&self) -> Value {
        let d = &self.d;
        let clock = overnight::clock();
        let quota_date = clock.date().to_string();
        let next = overnight::reset(clock);
        let next_date=next.date().to_string();
        let ids = self.ids();
        let preview = if self.modal == "preview" {
            let mut copy = d.clone();
            copy.allocate(&ids);
            copy.rows
                .into_iter()
                .filter(|r| ids.contains(&r.id) && r.linked())
                .map(|r| (r.id, r.product))
                .collect::<std::collections::BTreeMap<_, _>>()
        } else {
            Default::default()
        };
        let mut assets = std::collections::BTreeMap::new();
        let rows:Vec<_>=d.rows.iter().map(|r|{
            let visible=self.matches(r);
            if visible && !r.frozen() {*assets.entry(&r.path).or_insert(true) &= r.processed;}
            let editing=self.modal=="edit" && self.focus==r.id;
            let mut row=json!({
             "id":r.id,"batch":r.batch,"name":r.name(),"a":r.a,"shop":r.shop,"thumb":r.thumb,"len":r.len,
             "error":r.error,"processed":r.processed,"reused":r.reused,"transcribed":!r.stamp.is_empty(),"backend":r.backend,"voice":editing.then_some(&r.voice),"risks":r.risks,
             "kind":r.kind,"linked":r.linked(),"customAttach":r.custom_attach,"sku":r.sku,"product":r.product,"originalProduct":r.original_product,"manual":r.manual,"time":r.time,
             "design":r.design,"title":r.title,"tags":r.tags,"cart":r.cart,"confirmed":r.confirmed,"delivery":r.delivery,"uncertain":r.uncertain(),"armed":self.armed.contains_key(&r.id),"inFlight":self.dispatching==Some(r.id),"localDue":timing::local(&r.time,clock),"canResume":r.can_resume(),"beforeClick":r.before_click(),"submittedOn":r.submitted_on,
             "visible":visible,"state":self.state(r),"problem":r.problem(d,true),
             "draftBlock":r.problem(d,false),"voiceReviewed":r.voice_reviewed,"canWrite":r.title.is_empty()&&r.tags.is_empty()&&r.cart.is_empty()&&r.problem(d,false).is_empty()
            });
            row["noQuota"]=json!(r.time.is_empty()&&r.linked()&&!r.frozen()&&d.accounts[r.a].quota.tier!=0&&d.cart_block(r).is_some());
            row["removedAt"]=json!(if r.removed(){r.removed_at}else{0});
            row["queued"]=json!(self.armed.get(&r.id).is_some_and(|t|t.queued));
            row["waitingReceipt"]=json!(self.armed.contains_key(&r.id)&&self.blocked(r.id));
            let (attempt, retry)=self.receipt_checks.get(&r.id).copied().unwrap_or_default();
            row["retryReceipt"]=json!(r.needs_receipt()&&retry.is_some());
            row["retryAttempt"]=json!(attempt);
            row["retryTime"]=json!(retry.map(|at| (clock+chrono::Duration::seconds(at.saturating_duration_since(std::time::Instant::now()).as_secs() as i64)).format("%H:%M:%S").to_string()));
            row["deferAt"]=json!(self.armed.get(&r.id).filter(|t|t.rollover).map(|t|t.at.format("%Y-%m-%dT%H:%M").to_string()));
            row["workId"]=json!(r.work_id);
            row["immediate"]=json!(r.immediate);
            row["localAfterReset"]=json!(timing::seconds(&r.time,next).is_ok_and(|s|s<timing::LOCAL_WINDOW));
            row["expired"]=json!(!r.time.is_empty() && timing::seconds(&r.time,clock).is_ok_and(|s|s<=0));
            if self.dispatching==Some(r.id){ row["dispatchStep"]=json!(self.dispatch_step); }
            row["checkingReceipt"]=json!(self.checking_receipts.contains(&r.id));
            row
        }).collect();
        let progress = if self.busy && !self.connecting {
            self.progress
        } else {
            (assets.values().filter(|v| **v).count(), assets.len())
        };
        let accounts:Vec<_>=d.accounts.iter().enumerate().map(|(i,cfg)|{
            let s=self.status.get(i).map(String::as_str).unwrap_or_default();
            let (ok,label,checked)=self.health(i,clock);
            let photo=self.portraits.get(i).map(String::as_str).unwrap_or_default();
            let mut quota=d.quota_view(i);
            quota["scan"]=self.scan_info(i);
            quota["freeNow"]=json!(self.available(i,&quota_date));
            quota["freeNext"]=json!(self.available(i,&next_date));
            quota["resetTomorrow"]=json!(!cfg.quota.same(&quota_date,&next_date));
            json!({"name":if ok{s}else{&cfg.nickname},"handle":cfg.handle,"online":ok,
             "photo":photo,"cfg":cfg,"quota":quota,"status":label,"loginChecked":checked})
        }).collect();
        json!({"pendingLogin":d.pending_login,"availableProfiles":self.available_profiles,"rows":rows,"accounts":accounts,"shops":d.shops,"checks":d.checks,"checking":self.syncing,"shopProfiles":self.shop_profiles.as_ref().filter(|(i,_)|*i==self.shop).map(|(_,p)|p),"catalog":d.catalog.iter().map(|p|json!({"id":p.id,"sku":p.sku,"name":p.name,"sales":p.sales,"shop":p.shop,"url":p.url,"stock":p.stock,"usable":d.usable(p)})).collect::<Vec<_>>(),"day":d.day,"today":day(0),"tomorrow":day(1),"last":day(14),
           "targets":d.targets,"ratios":d.ratios,"mode":d.mode,"banned":d.banned,
           "pauseReason":self.pause_reason,"rolloverAt":next.format("%Y-%m-%dT%H:%M").to_string(),"calendarDay":self.calendar_day,"armedCount":self.armed.len(),"page":self.page,"filter":self.filter,"batch":self.batch,"account":self.account,"ids":ids,"preview":preview,"afterTomorrow":day(2),"selected":self.selected,
           "modal":self.modal,"focus":self.focus,"shop":self.shop,"asc":self.asc,"query":self.query,
           "model":self.model,"msg":self.msg,"progress":progress,"connecting":self.connecting,"busy":self.busy})
    }
}
