//! Read-only reconciliation. Never enqueue anything except the in-memory
//! selection from a current publish action. Durable grants are processed separately.
use super::*;
pub(super) const TIMER_CART_PENDING: &str = "已自动核对定时 · 商品 ID 未核实";
pub(super) const TIMER: &str = "已自动核对定时";
pub(super) const LIVE: &str = "已自动核对发布";

impl Row {
    pub(super) fn blocks_delivery(&self, other: &Row) -> bool {
        if self.a != other.a || !(self.needs_receipt() || self.before_click()) {
            return false;
        }
        if self.id == other.id {
            return !self.can_resume();
        }
        let normalized = |s: &str| s.split_whitespace().collect::<String>().to_lowercase();
        // No reliable identity on a legacy row, or a profile-level stop:
        // require resolution before processing the same account.
        self.title.trim().is_empty()
            || ["定位权限", "账号不符", "账号未核实", "登录", "安全验证", "昵称不一致", "昵称与", "验证码"]
                .iter().any(|s| self.delivery.contains(s))
            || self.time == other.time
            || (!self.path.as_os_str().is_empty() && self.path == other.path)
            || (!self.stamp.is_empty() && self.stamp == other.stamp)
            || normalized(&self.title) == normalized(&other.title)
    }
    pub(super) fn needs_receipt(&self) -> bool {
        self.confirmed && self.uncertain() && !self.before_click()
    }
    pub(super) fn platform_confirmed(&self) -> bool {
        matches!(
            self.delivery.as_str(),
            "平台提示定时成功" | "平台提示发布成功" | TIMER | LIVE | TIMER_CART_PENDING
        )
    }
    pub(super) fn record_work(&mut self, work: &Value, account: &Account) -> bool {
        let id = text(work, "workId");
        let pending = self.linked()
            && !self.immediate
            && work["scheduled"] == true
            && work["cartIdMissing"] == true
            && work["productId"].is_null()
            && !self.cart.trim().is_empty()
            && work["cart"] == self.cart
            && self.len > 0
            && work["seconds"] == self.len
            && work["slot"] == self.time
            && work["caption"] == recovery::caption(self)
            && !self.title.trim().is_empty()
            && !self.tags.trim().is_empty();
        if (self.linked()
            && (self.product.is_empty() || (!pending && work["productId"] != self.product)))
            || (!self.linked() && !text(work, "productId").is_empty())
            || work["handle"] != account.handle
            || !work["scheduled"].is_boolean()
            || !(5..=24).contains(&id.len())
            || !id.bytes().all(|c| c.is_ascii_digit())
        {
            return false;
        }
        self.work_id = id;
        self.delivery = if pending {
            TIMER_CART_PENDING
        } else if work["scheduled"] == true {
            TIMER
        } else {
            LIVE
        }
        .into();
        self.draft_space.clear();
        true
    }
}

impl App {
    pub(super) fn reconcile(&mut self, ids: Vec<u64>, authorized: Vec<u64>, proxy: Proxy) -> R<()> {
        if cfg!(any(test, feature = "test-doubles")) {
            return Err("离线测试不连接抖音".into());
        }
        let jobs: Vec<_> = self
            .d
            .rows
            .iter()
            .filter(|r| ids.contains(&r.id) && r.needs_receipt())
            .map(|r| (r.clone(), self.d.accounts[r.a].clone()))
            .collect();
        if jobs.is_empty() {
            return Err("没有待自动核对的回执".into());
        }
        self.busy = true;
        self.connecting = false;
        self.msg = format!("正在只读核对抖音作品管理 · {} 条，不重复提交", jobs.len());
        self.checking_receipts = ids;
        std::thread::spawn(move || {
            let mut found = Vec::new();
            let mut scans=Vec::new();
            let mut groups=std::collections::BTreeMap::new();
            for (r, a) in jobs {
                let request = json!({"key":r.id.to_string(),"len":r.len,"title":r.title,"tags":r.tags,"time":r.time,
                  "product":r.linked().then_some(&r.product),"cart":r.linked().then_some(&r.cart),"handle":a.handle,"localDue":r.immediate});
                groups.entry(r.a).or_insert_with(|| (a, Vec::new())).1.push((r.id,request));
            }
            for (a, items) in groups.into_values() {
                let since=cart_scan::login_request(&a).ok().map(|v|v["since"].clone());
                let request=json!({"receiptOnly":true,"handle":a.handle,"since":since,
                    "receipts":items.iter().map(|x|&x.1).collect::<Vec<_>>()});
                let Ok(Ok(v))=std::panic::catch_unwind(||services::receipt(&a,request)) else {continue};
                if v["report"]["complete"]==true {
                    scans.push(cart_scan::login_report(&a,v["report"].clone()));
                }
                if let Some(results)=v["results"].as_array(){
                    for result in results {
                        if let Some((id,_))=items.iter().find(|(_,plan)|plan["key"]==result["key"]){
                            found.push((*id,result["proof"].clone()));
                        }
                    }
                }
            }
            let _ = proxy.send_event(Msg::Receipts(found, authorized, scans));
        });
        Ok(())
    }
    pub(super) fn finish_receipts(
        &mut self,
        found: Vec<(u64, Value)>,
        authorized: Vec<u64>,
        scans: Vec<cart_scan::Update>,
        proxy: Proxy,
    ) -> R<()> {
        self.busy = false;
        let requested = std::mem::take(&mut self.checking_receipts);
        let mut d = self.d.clone();
        let mut changed = Vec::new();
        for (id, v) in found {
            if !requested.contains(&id)
                || d.rows.iter().any(|r| {
                    !r.work_id.is_empty() && r.work_id == v["workId"].as_str().unwrap_or("")
                })
            {
                continue;
            }
            if let Some(r) = d.rows.iter_mut().find(|r| r.id == id && r.needs_receipt()) {
                if r.record_work(&v, &d.accounts[r.a]) {
                    r.track_result();
                    changed.push(r.id)
                }
            }
        }
        if !changed.is_empty() {
            d.save_rows(&changed)?;
            self.d = d;
        }
        let mut fresh=BTreeSet::new();
        for scan in scans {
            if self.scanning.contains(&scan.key){continue}
            let k=scan.key.clone();
            self.finish_cart(scan);
            if !self.scan_errors.contains(&k) && self.d.scans.get(&k).is_some_and(|s|s.complete){
                fresh.insert(k);
            }
        }
        let (seen,missing):(Vec<_>,Vec<_>)=changed.iter().copied().partition(|id|
            self.d.rows.iter().any(|r|r.id==*id && fresh.contains(&cart_scan::key(&self.d.accounts[r.a]))));
        self.quota_changed(&seen,false,proxy.clone());
        self.quota_changed(&missing,true,proxy.clone());
        for &id in &requested {
            if changed.contains(&id) {
                self.receipt_checks.remove(&id);
            } else {
                self.receipt_retry(id);
            }
        }
        if changed.len() != requested.len() {
            self.msg = format!(
                "{} 条已核对，{} 条作品或商品 ID 待核对，未重复提交",
                changed.len(),
                requested.len() - changed.len()
            );
            if requested.iter().any(|id| self.receipt_checks.get(id).is_some_and(|x| x.1.is_some())) {
                self.msg.push_str(" · 稍后自动复查，已保留后续授权")
            } else {
                self.msg.push_str(" · 自动复查已暂停，请检查账号或作品管理")
            }
            return Ok(());
        }
        self.msg = format!("已自动核对 {} 条抖音回执", changed.len());
        if authorized.is_empty() {
            return Ok(());
        }
        let list = self.authorized_rows(&authorized)?;
        self.submit_selection(list, proxy)
    }
    fn authorized_rows(&self, ids: &[u64]) -> R<Vec<Row>> {
        let mut list: Vec<_> = self
            .d
            .rows
            .iter()
            .filter(|r| {
                ids.contains(&r.id)
                    && r.confirmed
                    && !self.armed.contains_key(&r.id)
                    && (r.delivery.is_empty() || r.can_resume())
            })
            .cloned()
            .collect();
        if list.len() != ids.len() {
            return Err("排期已变化，未追加发布".into());
        }
        list.sort_by_key(|r| (r.time.clone(), r.id));
        Ok(list)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recovery_respects_selection_and_quota() {
        let mut app = App::default();
        let r = Row {
            id: 8,
            time: "2026-12-24T18:00".into(),
            confirmed: true,
            delivery: "发布结果待核对，请勿重复提交".into(),
            submitted_on: "2026-12-24".into(),
            ..Default::default()
        };
        app.d.rows = vec![
            r,
            Row {
                id: 7,
                confirmed: true,
                ..Default::default()
            },
            Row {
                id: 9,
                confirmed: true,
                ..Default::default()
            },
        ];
        let r = &mut app.d.rows[0];
        assert!(r.needs_receipt());
        let a = &app.d.accounts[0];
        let mut v = json!({"workId":"7000000000000000010","scheduled":true,"handle":"wrong"});
        assert!(!r.record_work(&v, a));
        v["handle"] = json!(a.handle);
        r.attach = Some(true);
        r.product = "123456789123456789".into();
        assert!(!r.record_work(&v, a));
        v["productId"] = json!("123456789123456788");
        assert!(!r.record_work(&v, a));
        v["productId"] = json!(r.product);
        assert!(r.record_work(&v, a));
        assert!(r.platform_confirmed() && !r.uncertain() && !r.needs_receipt());
        assert_eq!(r.submitted_on, "2026-12-24");
        assert!(app.authorized_rows(&[]).unwrap().is_empty());
        assert_eq!(app.authorized_rows(&[7]).unwrap()[0].id, 7);
        assert!(app.authorized_rows(&[8]).is_err());
        assert!(app.authorized_rows(&[7, 7]).is_err());
    }
}

// Runs alone with a disposable database. The test host blocks the next
// dispatch before any browser, media, or network action.
#[cfg(all(test, feature = "test-doubles"))]
#[test]
#[ignore = "requires a dedicated process for the temporary data root"]
fn offline_receipt_queue() {
    let dir = tempfile::tempdir().unwrap();
    ROOT.set(dir.path().into()).unwrap();
    let base = home();
    fs::create_dir_all(&base).unwrap();
    let mut app = App::default();
    app.d = Db::load_at(&base).unwrap();
    app.d.seq = 2;
    app.d.accounts[0].quota.tier=4;
    app.d.rows = vec![
        Row {
            id: 1,
            confirmed: true,
            delivery: "发布结果待核对，请勿重复提交".into(),
            attach:Some(true), product:"98981".into(), submitted_on:quota::today(),
            ..Default::default()
        },
        Row {
            id: 2,
            confirmed: true,
            ..Default::default()
        },
    ];
    app.d.save_at(&base).unwrap();
    let (tx, _rx) = mpsc::channel();
    let proxy = Proxy(Arc::new(tx));
    let v =
        json!({"handle":app.d.accounts[0].handle,"workId":"7000000000000000010","productId":"98981","scheduled":true});
    app.checking_receipts = vec![1];
    let before=app.snapshot()["accounts"][0]["quota"].clone();
    assert_eq!(before["held"],1);
    assert_eq!(before["freeNow"],9);
    let now=chrono::Utc::now().timestamp();
    let scan=cart_scan::login_report(&app.d.accounts[0],json!({"complete":true,"items":[
        {"id":"7000000000000000010","t":now,"scheduled":false,"caption":"已核对"}
    ]}));
    app.receive(Msg::Receipts(vec![(1, v)], vec![],vec![scan]), proxy.clone()).unwrap();
    let view=app.snapshot();
    let after=&view["accounts"][0]["quota"];
    assert_eq!(after["held"],0);
    assert_eq!(after["used"],1);
    assert_eq!(after["freeNow"],9);
    assert_eq!(after["external"],0);
    assert!(after["scan"]["checked"].is_string() && after["scan"]["updated"].is_string());
    assert!(view["accounts"][1]["quota"]["scan"]["updated"].is_null());
    assert!(app.queue.is_empty() && !app.busy);
    let saved = Db::load_at(&base).unwrap();
    assert_eq!(saved.rows[0].work_id, "7000000000000000010");
    assert_eq!(saved.rows[0].delivery, TIMER);
    app.queue = vec![saved.rows[1].clone()];
    app.total = 2;
    let error = app
        .receive(Msg::Delivery(saved.rows[0].clone()), proxy.clone())
        .unwrap_err();
    assert_eq!(error.to_string(), "测试环境禁止上传或发布");
    assert_eq!(app.queue[0].id, 2);
    let mut ambiguous = saved.rows[0].clone();
    ambiguous.work_id.clear();
    ambiguous.delivery = "发布结果待核对，请勿重复提交".into();
    app.receive(Msg::Delivery(ambiguous), proxy).unwrap();
    assert!(app.queue.is_empty());
    assert!(Db::load_at(&base).unwrap().rows[1].delivery.is_empty());
}
