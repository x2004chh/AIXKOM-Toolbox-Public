//! Transactional plan storage. Legacy plan.json is read only on first initialization.
//! The generation check also fences off stale in-memory plans from another process.
use super::*;
use rusqlite::{Connection, Transaction, TransactionBehavior, params, OptionalExtension};

// The monitor can update settings while the workbench is closed. Older
// monitors know nothing about authorizations, so never nest them in settings.
fn grants_table(tx:&Transaction)->R<()>{
    tx.execute_batch("CREATE TABLE IF NOT EXISTS publish_cart_usage_v1(id INTEGER PRIMARY KEY CHECK(id=1),body TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS publish_grants_v1(
        id INTEGER PRIMARY KEY CHECK(id=1), body TEXT NOT NULL)")?;
    Ok(())
}
fn open(root: &Path) -> R<Connection> {
    let db = Connection::open(root.join("plan.sqlite3"))?;
    db.busy_timeout(std::time::Duration::from_secs(3))?;
    db.execute_batch("PRAGMA synchronous=FULL;")?;
    Ok(db)
}
pub(super) fn has_daily(root: &Path) -> R<bool> {
    let db = Connection::open_with_flags(
        root.join("plan.sqlite3"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let body: String =
        db.query_row("SELECT body FROM settings WHERE id=1", [], |row| row.get(0))?;
    let d: Db = serde_json::from_str(&body)?;
    Ok(d.checks.values().any(|s| s.enabled))
}
fn rows<T: serde::de::DeserializeOwned>(tx: &Transaction, table: &str) -> R<Vec<T>> {
    let mut stmt = tx.prepare(&format!("SELECT body FROM {table} ORDER BY position"))?;
    let mut data = stmt.query([])?;
    let mut out = Vec::new();
    while let Some(row) = data.next()? {
        out.push(serde_json::from_str(&row.get::<_, String>(0)?)?);
    }
    Ok(out)
}
fn sync<T: Serialize>(
    tx: &Transaction,
    table: &str,
    values: &[T],
    id: impl Fn(&T) -> String,
) -> R<()> {
    let mut old = tx
        .prepare(&format!("SELECT id FROM {table}"))?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<Result<BTreeSet<_>, _>>()?;
    let mut put = tx.prepare(&format!(
        "INSERT INTO {table}(id,position,body) VALUES(?1,?2,?3)
         ON CONFLICT(id) DO UPDATE SET position=excluded.position,body=excluded.body
         WHERE position<>excluded.position OR body<>excluded.body"
    ))?;
    for (i, v) in values.iter().enumerate() {
        let key = id(v);
        old.remove(&key);
        put.execute(params![key, i, serde_json::to_string(v)?])?;
    }
    for key in old {
        tx.execute(&format!("DELETE FROM {table} WHERE id=?1"), [key])?;
    }
    Ok(())
}
impl Db {
    pub(super) fn load() -> R<Self> {
        let mut d=Self::load_at(&home())?;
        d.import_rotation(&home())?;
        style::seed(&mut d, &home())?;
        d.import_quota(&home())?;
        design::import(&mut d,&home())?;
        if let Ok(bytes)=fs::read(home().join("pending-editor.json"))
            && let Ok(seed)=serde_json::from_slice::<Value>(&bytes){
            d.attach_editor(&seed);
        }
        Ok(d)
    }
    // Legacy plans did not persist their editor name. Import only a matching
    // pre-click checkpoint, without changing delivery state or starting a job.
    fn attach_editor(&mut self,s:&Value){
        let Some(r)=self.rows.iter_mut().find(|r|Some(r.id)==s["id"].as_u64()) else{return};
        let Some(a)=self.accounts.get(r.a) else{return};
        let name=text(s,"space");
        if r.draft_space.is_empty() && r.confirmed && r.before_click()
            && s["handle"]==a.handle && valid_space(&name,a.profile)
            && s["stamp"]==r.stamp && s["time"]==r.time && s["delivery"]==r.delivery
            && s["product"]==r.product && s["cover"]==r.design.cover
            && s["title"]==r.title && s["tags"]==r.tags && s["cart"]==r.cart {
            r.draft_space=name;
        }
    }
    pub(super) fn save_scans(&self)->R<()>{
        let db=open(&home())?;
        db.execute("INSERT INTO publish_cart_usage_v1(id,body) VALUES(1,?1)
            ON CONFLICT(id) DO UPDATE SET body=excluded.body",[serde_json::to_string(&self.scans)?])?;
        Ok(())
    }
    pub(super) fn save(&self) -> R<()> {
        self.save_at(&home())
    }
    fn migrate_accounts(&mut self) {
        if cfg!(any(test,feature="test-doubles")) && self.accounts.len() == 2
            && self
                .accounts
                .iter()
                .all(|a| a.handle.is_empty() && a.profile == 0)
        {
            for (i, a) in self.accounts.iter_mut().enumerate() {
                a.handle = IDS[i].into();
                a.nickname = NAMES[i].into();
                a.profile = i + 1;
            }
        }
    }
    fn validate(&self) -> R<()> {
        let mut keys = BTreeSet::new();
        let mut products = BTreeSet::new();
        let mut profiles = BTreeSet::new();
        let mut handles = BTreeSet::new();
        if self.pending_login.as_ref().is_some_and(|p| {
            p.profile == 0
                || p.shop >= self.shops.len()
                || self.accounts.iter().any(|a| a.profile == p.profile)
        }) || self.shops.is_empty()
            || (self.accounts.is_empty() && !self.rows.is_empty())
            || self.targets.len() != self.accounts.len()
            || self.mode >= self.ratios.len()
            || self.ratios.iter().any(|&(a, b)| a == 0 || a > 99 || b > 99)
            || self.accounts.iter().any(|a| {
                a.shop >= self.shops.len()
                    || a.profile == 0
                    || !valid_handle(&a.handle)
                    || !profiles.insert(a.profile)
                    || !handles.insert(a.handle.to_ascii_lowercase())
                    || !(1..=100).contains(&a.count)
                    || !a.valid_slots()
                    || a.gap == 0
                    || a.gap > 1440
                    || minutes(&a.start).is_none()
            })
            || self.rows.iter().any(|r| {
                r.a >= self.accounts.len()
                    || r.shop >= self.shops.len()
                    || r.id > self.seq
                    || !keys.insert(r.id)
                    || (!r.time.is_empty()
                        && chrono::NaiveDateTime::parse_from_str(&r.time, "%Y-%m-%dT%H:%M")
                            .is_err())
            })
            || self
                .catalog
                .iter()
                .any(|p| p.shop >= self.shops.len() || !products.insert((p.shop, &p.id)))
        {
            return Err("计划数据异常，已保留原文件，请检查账号、任务和商品".into());
        }
        Ok(())
    }
    pub(super) fn load_at(root: &Path) -> R<Self> {
        let mut db = open(root)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let version: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        let mut d: Self = match version {
            0 => {
                let legacy = root.join("plan.json");
                let mut d: Self = if legacy.try_exists()? {
                    serde_json::from_slice(&fs::read(legacy)?)?
                } else {
                    Self::default()
                };
                tx.execute_batch("CREATE TABLE settings(id INTEGER PRIMARY KEY CHECK(id=1),generation INTEGER NOT NULL,body TEXT NOT NULL);
                    INSERT INTO settings VALUES(1,0,'{}');
                    CREATE TABLE videos(id TEXT PRIMARY KEY,position INTEGER NOT NULL,body TEXT NOT NULL);
                    CREATE TABLE products(id TEXT PRIMARY KEY,position INTEGER NOT NULL,body TEXT NOT NULL);
                    PRAGMA user_version=1;")?;
                d.migrate_accounts();
                d.write(tx,&[],"",&[])?;
                d
            }
            1 => {
                let (rev, body): (i64, String) =
                    tx.query_row("SELECT generation,body FROM settings WHERE id=1", [], |r| {
                        Ok((r.get(0)?, r.get(1)?))
                    })?;
                let mut d: Self = serde_json::from_str(&body)?;
                grants_table(&tx)?;
                if let Some(serialized)=tx.query_row("SELECT body FROM publish_grants_v1 WHERE id=1",[],|r|r.get::<_,String>(0)).optional()?{
                    d.grants=serde_json::from_str(&serialized)?;
                }
                if let Some(s)=tx.query_row("SELECT body FROM publish_cart_usage_v1 WHERE id=1",[],|r|r.get::<_,String>(0)).optional()?{
                    d.scans=serde_json::from_str(&s)?;
                }
                d.generation.set(rev);
                d.rows = rows(&tx, "videos")?;
                d.catalog = rows(&tx, "products")?;
                d.migrate_accounts();
                d.validate()?;
                tx.commit()?;
                d
            }
            _ => return Err("计划库版本不兼容，未修改数据".into()),
        };
        if !valid_day(&d.day) {
            d.day = day(1)
        }
        Ok(d)
    }
    pub(super) fn save_rows(&self, ids: &[u64]) -> R<()> {
        let mut db = open(&home())?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let rev = self.generation.get();
        if tx.execute(
            "UPDATE settings SET generation=generation+1 WHERE id=1 AND generation=?1",
            [rev],
        )? != 1
        {
            return Err("计划已变化，请重新打开核对".into());
        }
        for r in self.rows.iter().filter(|r| ids.contains(&r.id)) {
            remote::transition(&tx,self,r)?;
            if tx.execute(
                "UPDATE videos SET body=?1 WHERE id=?2",
                params![serde_json::to_string(r)?, r.id.to_string()],
            )? != 1
            {
                return Err("计划记录缺失".into());
            }
        }
        tx.commit()?;
        self.generation.set(rev + 1);
        Ok(())
    }
    pub(super) fn save_at(&self, root: &Path) -> R<()> {
        let mut db = open(root)?;
        self.write(db.transaction_with_behavior(TransactionBehavior::Immediate)?,&[],"",&[])
    }
    pub(super) fn save_failures(&self,ids:&[u64],reason:&str,report:&[u64])->R<()>{
        let mut db=open(&home())?;
        self.write(db.transaction_with_behavior(TransactionBehavior::Immediate)?,ids,reason,report)
    }
    fn write(&self, tx: Transaction,failures:&[u64],reason:&str,report:&[u64]) -> R<()> {
        for &id in failures{remote::queue(&tx,self,id,reason)?;}
        batch_report::record(&tx,self,report,failures,reason)?;
        self.validate()?;
        let rev = self.generation.get();
        grants_table(&tx)?;
        if self.grants.is_empty(){
            tx.execute("DELETE FROM publish_grants_v1 WHERE id=1",[])?;
        }else{
            tx.execute("INSERT INTO publish_grants_v1(id,body) VALUES(1,?1)
                        ON CONFLICT(id) DO UPDATE SET body=excluded.body WHERE body<>excluded.body",
                        [serde_json::to_string(&self.grants)?])?;
        }
        let cfg = json!({"checks":self.checks,"pending_login":self.pending_login,"accounts":self.accounts,"shops":self.shops,"day":self.day,"targets":self.targets,
              "round":self.round,"seq":self.seq,"ratios":self.ratios,"mode":self.mode,"banned":self.banned});
        if tx.execute(
            "UPDATE settings SET generation=generation+1,body=?1 WHERE id=1 AND generation=?2",
            params![cfg.to_string(), rev],
        )? != 1
        {
            return Err("发布计划已被其他窗口更新，请重新打开工具箱后核对".into());
        }
        sync(&tx, "videos", &self.rows, |r| r.id.to_string())?;
        sync(&tx, "products", &self.catalog, |p| {
            format!("{}:{}", p.shop, p.id)
        })?;
        tx.commit()?;
        self.generation.set(rev + 1);
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unverified_login_survives_restart_without_enrolling() {
        let dir = tempfile::tempdir().unwrap();
        let mut d = Db::load_at(dir.path()).unwrap();
        d.pending_login = Some(onboarding::Pending {
            shop: 1,
            profile: 3,
        });
        d.save_at(dir.path()).unwrap();
        let mut saved = Db::load_at(dir.path()).unwrap();
        assert_eq!(saved.pending_login.as_ref().unwrap().profile, 3);
        assert_eq!(saved.accounts.len(), 2);
        saved.pending_login.as_mut().unwrap().profile = 2;
        assert!(saved.save_at(dir.path()).is_err());
    }
    #[test]
    fn fresh_profile_can_have_no_publish_accounts(){
        let mut db=Db::default();
        db.accounts.clear(); db.targets.clear();
        db.validate().unwrap();
        db.rows.push(Row::default());
        assert!(db.validate().is_err());
    }
    #[test]
    fn dynamic_legacy_profiles_and_shop_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        let mut old = serde_json::to_value(Db::default()).unwrap();
        for a in old["accounts"].as_array_mut().unwrap() {
            for k in ["profile", "handle", "nickname"] {
                a.as_object_mut().unwrap().remove(k);
            }
        }
        fs::write(path.join("plan.json"), serde_json::to_vec(&old).unwrap()).unwrap();
        let mut d = Db::load_at(path).unwrap();
        assert_eq!(d.accounts[1].handle, IDS[1]);
        d.shops.push("第三店".into());
        d.accounts.push(Account {
            shop: 2,
            handle: "trial_3".into(),
            nickname: "测试".into(),
            profile: 7,
            ..d.accounts[0].clone()
        });
        d.targets.push(true);
        d.save_at(path).unwrap();
        let mut saved = Db::load_at(path).unwrap();
        assert_eq!(saved.accounts[2].profile, 7);
        assert_eq!(saved.accounts[2].shop, 2);
        saved.accounts[2].profile = 1;
        assert!(saved.save_at(path).is_err());
    }
    #[test]
    fn migrate_fence_and_keep_receipt() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let legacy = root.join("plan.json");
        let raw = r#"{"seq":1,"rows":[{"id":1,"delivery":"交接中"}]}"#;
        fs::write(&legacy, raw).unwrap();
        let mut d = Db::load_at(root).unwrap();
        let stale = d.clone();
        d.rows[0].delivery = "已核对".into();
        d.save_at(root).unwrap();
        assert!(stale.save_at(root).is_err());
        let d = Db::load_at(root).unwrap();
        assert_eq!(d.rows[0].delivery, "已核对");
        assert!(d.rows[0].frozen());
        assert_eq!(fs::read_to_string(legacy).unwrap(), raw);
    }
    #[test]
    fn draft_is_scoped_to_account_and_preclick_plan() {
        let mut app=App::default();
        let mut r=Row{id:6,confirmed:true,time:"2099-12-24T12:00".into(),
            delivery:"停在「切回视频预览核对账号」，工具箱未点击发布，请核对窗口".into(),..Default::default()};
        r.design.cover="cover".into();
        let mut seed=json!({"id":6,"time":r.time,"space":"AIXKOM-Rust-1-7000000000000000001","handle":app.d.accounts[0].handle,
            "stamp":"","delivery":r.delivery,"cover":"cover","product":"","title":"","tags":"","cart":""});
        app.d.rows.push(r);
        app.d.attach_editor(&seed);
        assert!(app.deliverable().is_empty());
        seed["space"]=json!("AIXKOM-Rust-0-7000000000000000001");
        seed["title"]=json!("different");
        app.d.attach_editor(&seed);
        assert!(app.deliverable().is_empty());
        seed["title"]=json!("");
        app.d.attach_editor(&seed);
        assert!(app.d.rows[0].can_resume());
        app.d.rows.insert(0,Row{id:7,confirmed:true,time:"2099-12-24T15:00".into(),..Default::default()});
        assert_eq!(app.deliverable().iter().map(|r|r.id).collect::<Vec<_>>(),vec![6,7]);
        app.focus=6;
        assert_eq!(app.deliverable().len(),1);
        for state in ["已开始交接 · 请先核对平台","发布结果待核对，请勿重复提交","平台提示定时成功"]{
            app.d.rows[1].delivery=state.into();
            assert!(app.deliverable().is_empty());
        }
    }
    #[test]
    fn malformed_legacy_can_retry_and_bad_writes_rollback() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let file = root.join("plan.json");
        fs::write(&file, "{").unwrap();
        assert!(Db::load_at(root).is_err());
        fs::write(&file, "{}").unwrap();
        let mut d = Db::load_at(root).unwrap();
        open(root)
            .unwrap()
            .execute_batch(
                "CREATE TRIGGER fail BEFORE INSERT ON videos BEGIN SELECT RAISE(ABORT,'stop');END;",
            )
            .unwrap();
        d.seq = 1;
        d.rows.push(Row {
            id: 1,
            ..Default::default()
        });
        assert!(d.save_at(root).is_err());
        assert_eq!(Db::load_at(root).unwrap().seq, 0);
    }
}

// The recorder owns ClawBot. Never start the publisher, acquire its lease,
// migrate its database or open a browser just to answer a chat query.
pub(crate) fn publish_summary(root: &Path, query: &str) -> String {
    let read = || -> R<String> {
        let path = root.join("douyin-publish/plan.sqlite3");
        if !path.is_file() { return Ok("暂时没有发布记录".into()) }
        let mut db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.busy_timeout(std::time::Duration::from_millis(350))?;
        let tx = db.transaction()?;
        let body: String = tx.query_row("SELECT body FROM settings WHERE id=1", [], |r|r.get(0))?;
        let mut d: Db = serde_json::from_str(&body)?;
        for (sql, grants) in [
            ("SELECT body FROM publish_grants_v1 WHERE id=1",true),
            ("SELECT body FROM publish_cart_usage_v1 WHERE id=1",false)
        ] {
            if let Some(s) = tx.query_row(sql,[],|r|r.get::<_,String>(0)).optional()? {
                if grants { d.grants=serde_json::from_str(&s)? } else { d.scans=serde_json::from_str(&s)? }
            }
        }
        d.rows=rows(&tx,"videos")?;
        tx.commit()?;
        Ok(format_publication(&d,query))
    };
    read().unwrap_or_else(|_|"发布记录暂时无法读取，请稍后再查。未执行发布。".into())
}
fn format_publication(d:&Db, query:&str)->String {
    let date=day(i64::from(query=="明日排期"));
    let now=overnight::clock().format("%Y-%m-%dT%H:%M").to_string();
    let mut lines=vec![format!("{query} · 工具箱记录 · {date}")];
    let short=|s:&str|s.chars().filter(|c|!c.is_control()).take(16).collect::<String>();
    for (i,a) in d.accounts.iter().enumerate() {
        let name=short(&a.nickname);
        if query=="挂车额度" {
            let q=d.quota_view(i);
            let span=if a.quota.tier==1 {"本周"}else{"今日"};
            let checked=d.scans.get(&format!("{}:{}",a.profile,a.handle)).map(|o|o.summary()).unwrap_or("未核对");
            lines.push(format!("{name} · {span}预计剩 {}/{}，待核对 {}，其他渠道 {}，{}",q["remaining"],q["limit"],q["held"],q["external"],checked));
            continue
        }
        let mut list:Vec<_>=d.rows.iter().filter(|r| r.a==i && !r.removed() &&
            if query=="发布异常" {r.uncertain() || (r.delivery.is_empty() &&
                (!r.error.is_empty() || (r.confirmed && r.time.as_str() < now.as_str())))}
            else {r.time.starts_with(&date) && (r.frozen() || query=="发布进度")}).collect();
        list.sort_by_key(|r|&r.time);
        if query=="发布进度" {
            let mut counts=[0usize;5];
            for r in list {
                counts[if r.uncertain(){0}else if !r.delivery.is_empty(){1}else if d.grants.contains_key(&r.id){2}else if r.confirmed{3}else{4}]+=1;
            }
            lines.push(format!("{name} · 已有结果 {}，已授权待提交 {}，待核对 {}，未授权排期 {}，待准备 {}",counts[1],counts[2],counts[0],counts[3],counts[4]));
            continue
        }
        if list.is_empty(){continue}
        lines.push(format!("{name} · {} 条",list.len()));
        for r in list {
            let status=if r.before_click() {"发布前暂停"}
                else if r.needs_receipt() {"待核对，勿重复提交"}
                else if !r.delivery.is_empty() && !r.uncertain() {r.delivery.as_str()}
                else if r.uncertain() {"待核对"}
                else if !r.error.is_empty() {"素材处理异常"}
                else if r.time.as_str() < now.as_str() {"时间已过，需核对"}
                else if let Some(t)=d.grants.get(&r.id) {
                    if d.rows.iter().any(|x|x.blocks_delivery(r)) {"关联作品待核对"}
                    else if t.rollover {"待跨天续交"} else if t.queued {"排队中"} else {"软件定时"}
                } else {"本地排期未授权"};
            let when=r.time.get(if query=="发布异常"{5}else{11}..16).unwrap_or("未定").replace('T'," ");
            lines.push(format!("{when} {} · {}",short(if r.title.is_empty(){&r.sku}else{&r.title}),status));
        }
    }
    if lines.len()==1 { lines.push("暂无相关记录".into()); }
    if query=="发布进度" {lines.push("发「今日排期」「明日排期」「挂车额度」「发布异常」查看详情。".into());}
    let mut out=String::new();
    for line in lines {
        if out.len()+line.len()>1650 {out.push_str("更多请看工具箱排期日历。");break}
        out.push_str(&line);
        out.push('\n');
    }
    out
}
#[test]
fn publication_view_is_read_only_and_omits_private_fields(){
    let tmp=tempfile::tempdir().unwrap();
    let path=tmp.path().join("douyin-publish");
    let _=publish_summary(tmp.path(),"发布进度");
    assert!(!path.exists());
    std::fs::create_dir(&path).unwrap();
    let mut db=Db::load_at(&path).unwrap();
    db.accounts=vec![account_defaults(0)];
    db.accounts[0].nickname="测试账号".into();
    db.rows=vec![Row{id:7,confirmed:true,time:format!("{}T15:00",day(1)),title:"明日作品".into(),path:"hidden-path".into(),..Default::default()}];
    assert!(format_publication(&db,"明日排期").contains("明日作品"));
    assert!(!format_publication(&db,"今日排期").contains("明日作品"));
    db.rows[0].delivery="交接未确认 · 尚未查到平台回执".into();
    let s=format_publication(&db,"发布异常");
    assert!(s.contains("勿重复提交") && !s.contains("hidden-path"));
    assert!(format_publication(&db,"挂车额度").contains("预计剩"));
    assert!(publish_summary(tmp.path(),"发布进度").contains("工具箱记录"));
}
