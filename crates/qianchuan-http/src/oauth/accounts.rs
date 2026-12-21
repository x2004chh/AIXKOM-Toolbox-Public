//! Authorized roots, descendants and completeness. Seed IDs never confer a role.
use super::{
    Secret, scrub,
    transport::{AccountEndpoint as Ep, AccountError, Transport},
};
use serde_json::{Map, Value, json};
use std::{
    collections::BTreeSet,
    time::{Duration, Instant},
};

pub fn discover(
    transport: &Transport,
    token: &Secret,
    seeds: &[String],
    active: &dyn Fn() -> bool,
) -> Result<Value, AccountError> {
    discover_with(
        &|ep, p| transport.account(ep, p, token),
        token,
        seeds,
        active,
    )
}
fn aid(v: &Value) -> Result<String, AccountError> {
    if !v.is_string() && !v.is_i64() && !v.is_u64() {
        return Err(AccountError::local("账户记录缺少完整数字 ID"));
    }
    super::id(v, "").map_err(|_| AccountError::local("账户记录缺少完整数字 ID"))
}
fn rows<'a>(v: &'a Value, message: &str) -> Result<&'a Vec<Value>, AccountError> {
    v.as_array().ok_or_else(|| AccountError::local(message))
}
fn fallback(e: &AccountError) -> bool {
    !e.limit && !matches!(e.code, Some(40100 | 40110 | 61002 | 61003 | 429 | 50000))
}

struct Scan<'a> {
    request: &'a dyn Fn(Ep, &Value) -> Result<Value, AccountError>,
    active: &'a dyn Fn() -> bool,
    start: Instant,
    sent: usize,
    stop: String,
    records: Map<String, Value>,
    warnings: Vec<String>,
}
impl Scan<'_> {
    fn partial(&mut self, m: String) {
        if !self.warnings.contains(&m) {
            self.warnings.push(m);
        }
    }
    fn limit(&mut self, m: &str) -> AccountError {
        self.stop = m.into();
        AccountError {
            message: m.into(),
            code: None,
            limit: true,
        }
    }
    fn get(&mut self, ep: Ep, p: &Value) -> Result<Value, AccountError> {
        let invalid = || AccountError {
            message: "本次授权已取消或过期".into(),
            code: Some(40102),
            limit: false,
        };
        if !(self.active)() {
            return Err(invalid());
        }
        if !self.stop.is_empty() {
            return Err(AccountError {
                message: self.stop.clone(),
                code: None,
                limit: true,
            });
        }
        if self.sent >= 1000 {
            return Err(self.limit("本次读取达到 1000 次请求，剩余账户未读全"));
        }
        if self.start.elapsed() >= Duration::from_secs(300) {
            return Err(self.limit("本次读取达到时间上限，剩余账户未读全"));
        }
        self.sent += 1;
        let result = (self.request)(ep, p)?;
        if !(self.active)() {
            return Err(invalid());
        }
        if !result.is_object() {
            return Err(AccountError::local("官方账户数据结构不完整"));
        }
        Ok(result)
    }
    fn add(
        &mut self,
        id: String,
        name: &Value,
        owner: Option<&str>,
        source: &str,
    ) -> Result<(), AccountError> {
        if !self.records.contains_key(&id) && self.records.len() >= 100000 {
            return Err(self.limit("本次已读取 100000 个投放户，剩余账户未读全"));
        }
        let row = self
            .records
            .entry(id.clone())
            .or_insert_with(|| json!({"id":id,"name":"","workspace_ids":[],"source":source}));
        if row["name"] == ""
            && let Some(s) = name.as_str()
        {
            row["name"] = json!(s.chars().take(256).collect::<String>());
        }
        if let Some(owner) = owner {
            let ids = row["workspace_ids"].as_array_mut().unwrap();
            if !ids.contains(&json!(owner)) {
                ids.push(json!(owner));
            }
        }
        if source == "listed" {
            row["source"] = json!(source);
        }
        Ok(())
    }
    fn pages(
        &mut self,
        ep: Ep,
        mut params: Value,
        field: &str,
        owner: &str,
        cap: bool,
    ) -> Result<BTreeSet<String>, AccountError> {
        let (mut page, mut seen, mut total_before, mut pages_before) = (1, 0, None, None);
        let mut ids = BTreeSet::new();
        loop {
            params["page"] = json!(page);
            params["page_size"] = json!(100);
            let result = self.get(ep, &params)?;
            let info = &result["page_info"];
            if !info.is_object() {
                return Err(AccountError::local("官方未返回账户分页"));
            }
            let (total, pages) = (info["total_number"].as_i64(), info["total_page"].as_i64());
            if info["page"].as_i64() != Some(page)
                || total.is_none_or(|t| t < 0)
                || pages.is_none_or(|t| t < 0)
                || total_before.is_some_and(|t| Some(t) != total)
                || pages_before.is_some_and(|t| Some(t) != pages)
            {
                return Err(AccountError::local("账户分页或总数发生变化"));
            }
            let (total, pages) = (total.unwrap(), pages.unwrap());
            let items = if ep == Ep::Shop {
                let (plain, named) = (&result["list"], &result["adv_id_list"]);
                if !plain.is_array() && !named.is_array() {
                    return Err(AccountError::local("缺少店铺投放账户明细"));
                }
                let mut joined = Map::new();
                if !plain.is_null() {
                    for item in rows(plain, "账户明细列表缺失")? {
                        joined.insert(aid(item)?, json!({"adv_id":item}));
                    }
                }
                if !named.is_null() {
                    for item in rows(named, "账户明细列表缺失")? {
                        if !item.is_object() {
                            return Err(AccountError::local("店铺投放户明细结构无效"));
                        }
                        joined.insert(aid(&item["adv_id"])?, item.clone());
                    }
                }
                joined.into_values().collect::<Vec<_>>()
            } else {
                rows(&result[field], "账户明细列表缺失")?.clone()
            };
            for row in &items {
                if !row.is_object() {
                    return Err(AccountError::local("投放账户明细结构无效"));
                }
                let (id, name) = match ep {
                    Ep::Shop => (aid(&row["adv_id"])?, &row["adv_name"]),
                    Ep::Standard => {
                        let typ = row
                            .get("advertiser_type")
                            .filter(|v| !v.is_null() && **v != "")
                            .unwrap_or(&row["account_type"]);
                        if !typ.is_null() && typ != "QIANCHUAN" {
                            return Err(AccountError::local("普通工作台返回了其他平台的投放户"));
                        }
                        let id = row
                            .get("advertiser_id")
                            .filter(|v| !v.is_null() && **v != "")
                            .unwrap_or(&row["account_id"]);
                        let name = row
                            .get("advertiser_name")
                            .filter(|v| !v.is_null() && **v != "")
                            .unwrap_or(&row["account_name"]);
                        (aid(id)?, name)
                    }
                    _ => {
                        if !row["account_type"].is_null() && row["account_type"] != "QIANCHUAN" {
                            return Err(AccountError::local("工作台返回了其他平台的投放户"));
                        }
                        (aid(&row["account_id"])?, &row["account_name"])
                    }
                };
                if !ids.insert(id.clone()) {
                    return Err(AccountError::local("投放户分页返回了重复账户"));
                }
                self.add(id, name, Some(owner), "listed")?;
            }
            seen += items.len() as i64;
            if cap && seen >= 10000 && total >= 10000 {
                return Err(AccountError {
                    message: "工作台在线列表达到一万户上限".into(),
                    code: None,
                    limit: true,
                });
            }
            if page >= pages {
                if seen != total || (total != 0 && page != pages) {
                    return Err(AccountError::local("投放账户明细与官方分页总数不符"));
                }
                return Ok(ids);
            }
            if items.is_empty() || seen >= total {
                return Err(AccountError::local("账户分页提前结束"));
            }
            total_before = Some(total);
            pages_before = Some(pages);
            page += 1;
        }
    }
    fn standard(&mut self, root: &str) -> Result<(), AccountError> {
        match self.pages(
            Ep::StandardV3,
            json!({"account_id":root,"filter":{"account_type":"QIANCHUAN"}}),
            "accounts",
            root,
            true,
        ) {
            Ok(_) => Ok(()),
            Err(e) if !e.token_invalid() && fallback(&e) => {
                let first = self
                    .records
                    .iter()
                    .filter(|(_, v)| {
                        v["workspace_ids"]
                            .as_array()
                            .unwrap()
                            .contains(&json!(root))
                    })
                    .map(|(k, _)| k.clone())
                    .collect::<BTreeSet<_>>();
                let confirmed = self.pages(
                    Ep::Standard,
                    json!({"cc_account_id":root,"account_source":"QIANCHUAN"}),
                    "list",
                    root,
                    true,
                )?;
                if !first.is_subset(&confirmed) {
                    self.partial(format!("工作台 {root} 两次查询的投放户范围发生变化"));
                }
                Ok(())
            }
            Err(e) => Err(e),
        }
    }
    fn enterprise_direct(
        &mut self,
        root: &str,
        traversed: &mut BTreeSet<String>,
    ) -> Result<(), AccountError> {
        let mut params = json!({"enterprise_organization_id":root,"account_type":"QIANCHUAN","query_type":"TRAVERSE"});
        let mut cursors = BTreeSet::new();
        loop {
            let r = self.get(Ep::Enterprise, &params)?;
            let accounts = rows(&r["accounts"], "账户明细列表缺失")?;
            for row in accounts {
                if !row.is_object() {
                    return Err(AccountError::local("团队投放账户结构无效"));
                }
                let id = aid(&row["account_id"])?;
                if !traversed.insert(id.clone()) {
                    return Err(AccountError::local("升级版工作台游标返回了重复账户"));
                }
                self.add(id, &row["name"], Some(root), "listed")?;
            }
            let cursor = &r["cursor"];
            if cursor.is_null() || cursor == "" {
                return Ok(());
            }
            let Some(c) = cursor.as_str().filter(|_| !accounts.is_empty()) else {
                return Err(AccountError::local("团队账户游标未推进"));
            };
            if !cursors.insert(c.to_owned()) {
                return Err(AccountError::local("团队账户游标未推进"));
            }
            params["cursor"] = cursor.clone();
        }
    }
    fn team(
        &mut self,
        team: &str,
        root: &str,
        confirmed: &mut BTreeSet<String>,
    ) -> Result<(), AccountError> {
        match self.pages(
            Ep::Team,
            json!({"enterprise_organization_id":team,"account_source":"QIANCHUAN"}),
            "account_list",
            root,
            true,
        ) {
            Ok(ids) => confirmed.extend(ids),
            Err(e) => {
                if e.token_invalid() || !self.stop.is_empty() {
                    return Err(e);
                }
                self.partial(format!("团队 {team} 的直属投放户未读全：{}", e.message));
            }
        }
        Ok(())
    }
    fn enterprise(&mut self, root: &str) -> Result<(), AccountError> {
        let mut traversed = BTreeSet::new();
        if let Err(e) = self.enterprise_direct(root, &mut traversed) {
            if e.token_invalid() || !fallback(&e) {
                return Err(e);
            }
        } else {
            return Ok(());
        }
        let mut confirmed = BTreeSet::new();
        self.team(root, root, &mut confirmed)?;
        let tree = (|| {
            let r = self.get(Ep::Tree, &json!({"enterprise_organization_id":root}))?;
            let mut remaining = rows(&r["sub_team"], "账户明细列表缺失")?.clone();
            let mut seen = BTreeSet::from([root.to_owned()]);
            while let Some(node) = remaining.pop() {
                if !node.is_object() {
                    return Err(AccountError::local("子团队结构无效"));
                }
                let team = aid(&node["team_id"])?;
                if !seen.insert(team.clone()) {
                    return Err(AccountError::local("子团队层级重复，请重新读取组织范围"));
                }
                self.team(&team, root, &mut confirmed)?;
                if !node["sub_team"].is_null() {
                    remaining.extend(rows(&node["sub_team"], "账户明细列表缺失")?.clone());
                }
            }
            Ok(())
        })();
        if let Err(e) = tree {
            if e.token_invalid() {
                return Err(e);
            }
            self.partial(format!("工作台 {root} 的下级团队范围未读全：{}", e.message));
        }
        if !traversed.is_subset(&confirmed) {
            self.partial(format!("工作台 {root} 的两次查询未能确认同一投放户范围"));
        }
        Ok(())
    }
    fn agent(&mut self, root: &str, companies: &Value) -> Result<(), AccountError> {
        let mut params = json!({"advertiser_id":root,"count":100});
        if !companies.is_null() {
            let mut restricted = Vec::new();
            for company in rows(companies, "账户明细列表缺失")? {
                if !company.is_object() {
                    return Err(AccountError::local("代理商授权的客户范围缺少公司 ID"));
                }
                restricted.push(
                    aid(&company["customer_company_id"])?
                        .parse::<i64>()
                        .unwrap(),
                );
            }
            if !restricted.is_empty() {
                params["company_ids"] = json!(restricted);
            }
        }
        let (mut seen, mut cursors, mut expected) = (BTreeSet::new(), BTreeSet::new(), None);
        loop {
            let data = self.get(Ep::Agent, &params)?;
            if !data["account_source"].is_null() && data["account_source"] != "QIANCHUAN" {
                return Err(AccountError::local("代理商列表返回了其他平台的账户"));
            }
            let list = rows(&data["list"], "账户明细列表缺失")?;
            for item in list {
                let id = aid(item)?;
                if !seen.insert(id.clone()) {
                    return Err(AccountError::local("代理商分页返回了重复投放户"));
                }
                self.add(id, &Value::Null, Some(root), "listed")?;
            }
            let info = &data["cursor_page_info"];
            if !info.is_object() {
                return Err(AccountError::local("代理商账户游标分页信息缺失"));
            }
            let total = info["total_number"].as_i64();
            let more = info["has_more"]
                .as_i64()
                .or_else(|| info["has_more"].as_bool().map(i64::from));
            if total.is_none_or(|t| t < seen.len() as i64)
                || expected.is_some_and(|v| Some(v) != total)
                || !matches!(more, Some(0 | 1))
            {
                return Err(AccountError::local("代理商账户分页范围不完整"));
            }
            expected = total;
            if more == Some(0) {
                if total != Some(seen.len() as i64) {
                    return Err(AccountError::local("代理商投放户明细与官方总数不符"));
                }
                return Ok(());
            }
            let c = &info["cursor"];
            let cursor = if c.is_string() {
                c.as_str().unwrap().to_owned()
            } else if c.is_i64() || c.is_u64() {
                c.to_string()
            } else {
                String::new()
            };
            if cursor.is_empty() || list.is_empty() || !cursors.insert(cursor.clone()) {
                return Err(AccountError::local("代理商账户分页游标未推进"));
            }
            params["cursor"] = json!(cursor);
        }
    }
}

pub fn discover_with(
    request: &dyn Fn(Ep, &Value) -> Result<Value, AccountError>,
    token: &Secret,
    seeds: &[String],
    active: &dyn Fn() -> bool,
) -> Result<Value, AccountError> {
    let mut scan = Scan {
        request,
        active,
        start: Instant::now(),
        sent: 0,
        stop: String::new(),
        records: Map::new(),
        warnings: Vec::new(),
    };
    let authorized = match scan
        .get(Ep::Roots, &json!({"access_token":token.expose()}))
        .and_then(|r| rows(&r["list"], "账户明细列表缺失").cloned())
    {
        Ok(v) => v,
        Err(e) => {
            if e.token_invalid() {
                return Err(e);
            }
            scan.partial(e.message);
            Vec::new()
        }
    };
    let (mut blocked, mut revoked, mut roots, mut companies) =
        (BTreeSet::new(), BTreeSet::new(), Map::new(), Map::new());
    for row in &authorized {
        if !row.is_object() {
            scan.partial("有授权记录结构不完整".into());
            continue;
        }
        let role = ["account_role", "account_type", "advertiser_role"]
            .iter()
            .find_map(|k| row[*k].as_str().filter(|s| !s.is_empty()))
            .unwrap_or("");
        let id = match aid(row
            .get("account_id")
            .filter(|v| !v.is_null() && **v != "")
            .unwrap_or(&row["advertiser_id"]))
        {
            Ok(v) => v,
            Err(_) => {
                if role != "PLATFORM_ROLE_AWEME" {
                    scan.partial("有授权记录缺少账户 ID".into());
                }
                continue;
            }
        };
        let name = row
            .get("account_name")
            .filter(|v| !v.is_null() && **v != "")
            .unwrap_or(&row["advertiser_name"]);
        if row["is_valid"] == false {
            blocked.insert(id.clone());
            revoked.insert(id);
            continue;
        }
        if row.get("is_valid").is_some_and(|v| v != true) {
            blocked.insert(id);
            scan.partial("有授权记录未能确认有效性".into());
            continue;
        }
        match role {
            "ADVERTISER" | "QIANCHUAN" => {
                if let Err(e) = scan.add(id, name, None, "direct") {
                    scan.partial(e.message);
                    break;
                }
            }
            "CUSTOMER_ADMIN"
            | "CUSTOMER_OPERATOR"
            | "PLATFORM_ROLE_ENTERPRISE_BP_ADMIN"
            | "PLATFORM_ROLE_ENTERPRISE_BP_OPERATOR"
            | "PLATFORM_ROLE_ENTERPRISE_BP_CUSTOM"
            | "PLATFORM_ROLE_SHOP_ACCOUNT"
            | "PLATFORM_ROLE_QIANCHUAN_AGENT" => {
                blocked.insert(id.clone());
                roots.insert(
                    id.clone(),
                    json!({"id":id,"name":name.as_str().unwrap_or(""),"role":role}),
                );
                if role == "PLATFORM_ROLE_QIANCHUAN_AGENT" {
                    companies.insert(id, row["company_list"].clone());
                }
            }
            "" => {
                blocked.insert(id);
                scan.partial("有授权记录缺少账户类型".into());
            }
            _ => {
                blocked.insert(id);
                if matches!(role, "AGENT" | "AGENT_SYSTEM_ACCOUNT" | "CHILD_AGENT")
                    || role.contains("BP_")
                {
                    scan.partial("有管理账户的下属投放户范围需要单独核验".into());
                }
            }
        }
    }
    for (id, root) in &roots {
        if !scan.stop.is_empty() {
            break;
        }
        if revoked.contains(id) {
            continue;
        }
        let result = match root["role"].as_str().unwrap() {
            "CUSTOMER_ADMIN" | "CUSTOMER_OPERATOR" => scan.standard(id),
            "PLATFORM_ROLE_SHOP_ACCOUNT" => scan
                .pages(Ep::Shop, json!({"shop_id":id}), "adv_id_list", id, false)
                .map(|_| ()),
            "PLATFORM_ROLE_QIANCHUAN_AGENT" => scan.agent(id, &companies[id]),
            _ => scan.enterprise(id),
        };
        if let Err(e) = result {
            if e.token_invalid() {
                return Err(e);
            }
            scan.partial(format!("管理账户 {id} 的投放户未读全：{}", e.message));
        }
    }
    if !seeds.is_empty() && authorized.is_empty() {
        scan.partial("未确认授权记录的账户类型".into());
    }
    let private = [token.expose()];
    let mut advertisers = scan
        .records
        .into_iter()
        .filter(|(id, _)| !blocked.contains(id))
        .map(|(_, v)| v)
        .collect::<Vec<_>>();
    let mut workspaces = roots
        .into_iter()
        .filter(|(id, _)| !revoked.contains(id))
        .map(|(_, v)| v)
        .collect::<Vec<_>>();
    for row in advertisers.iter_mut().chain(workspaces.iter_mut()) {
        if let Some(name) = row["name"].as_str() {
            row["name"] = json!(scrub(name, &private));
        }
    }
    Ok(
        json!({"advertisers":advertisers,"blocked_ids":blocked,"workspaces":workspaces,"complete":scan.warnings.is_empty(),"message":scrub(&scan.warnings.join("；"),&private)}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn direct_revoked_management_and_seed_roles_are_not_confused() {
        let token = Secret::new("synthetic-only".into());
        let r=discover_with(&|_,_|Ok(json!({"list":[{"account_id":"12","account_role":"ADVERTISER","account_name":"synthetic-only"},{"account_id":"13","account_role":"ADVERTISER","is_valid":false}]})),&token,&["14".into()],&||true).unwrap();
        assert_eq!(r["advertisers"].as_array().unwrap().len(), 1);
        assert_eq!(r["blocked_ids"], json!(["13"]));
        assert_eq!(r["complete"], true);
        assert!(!r.to_string().contains(token.expose()));
        let r = discover_with(
            &|_, _| {
                Err(AccountError {
                    message: "官方接口返回 HTTP 401".into(),
                    code: Some(401),
                    limit: false,
                })
            },
            &token,
            &[],
            &|| true,
        )
        .unwrap();
        assert_eq!(r["complete"], false);
        assert!(
            discover_with(
                &|_, _| Err(AccountError {
                    message: "rejected".into(),
                    code: Some(40102),
                    limit: false
                }),
                &token,
                &[],
                &|| true
            )
            .is_err()
        );
    }
}
