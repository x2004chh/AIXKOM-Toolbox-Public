use super::{Binding, text};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub(super) struct Incoming<'a> {
    pub(super) id: String,
    pub(super) body: &'a str,
    pub(super) context: &'a str,
    pub(super) query_only: bool,
}

fn number(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| value.as_str()?.parse().ok())
}

pub(super) fn accept<'a>(
    binding: &Binding,
    msg: &'a Value,
    since: i64,
    now: i64,
) -> Option<Incoming<'a>> {
    let items = msg["item_list"].as_array()?;
    let at =
        number(&msg["create_time_ms"]).or_else(|| number(&items.first()?["create_time_ms"]))?;
    if at < since
        || at < now - 300_000
        || at > now + 60_000
        || number(&msg["message_type"]) != Some(1)
        || number(&msg["message_state"]) == Some(1)
        || msg["from_user_id"].as_str()? != binding.owner
        || (!msg["to_user_id"].is_null() && msg["to_user_id"] != binding.bot)
        || !(msg["group_id"].is_null() || msg["group_id"] == "")
        || !(msg["delete_time_ms"].is_null() || number(&msg["delete_time_ms"]) == Some(0))
        || !(msg["is_from_group"].is_null()
            || msg["is_from_group"] == false
            || number(&msg["is_from_group"]) == Some(0))
    {
        return None;
    }
    let single = items.len() == 1;
    let item = items.first()?;
    let query_only = !single || !item["ref_msg"].is_null() || number(&item["type"]) != Some(1);
    // Never execute quoted content, speech recognition, or a partial command.
    let body = match number(&item["type"]) {
        Some(1) if single => text(&item["text_item"], "text"),
        Some(3) if single => text(&item["voice_item"], "text"),
        _ => "",
    };
    let context = text(msg, "context_token");
    if context.is_empty() || context.len() > 16384 || item["is_completed"] == false {
        return None;
    }
    let key = [
        &msg["message_id"],
        &msg["client_id"],
        &msg["seq"],
        &item["msg_id"],
    ]
    .into_iter()
    .find_map(|v| {
        let s = if v.is_number() {
            v.to_string()
        } else {
            v.as_str()?.to_owned()
        };
        (!s.is_empty() && s != "0" && s.len() <= 256).then_some(s)
    })?;
    let id = format!("{:x}", Sha256::digest(key.as_bytes()));
    let body = if body.len() <= 8192 { body } else { "" };
    (!binding.seen.contains(&id)).then_some(Incoming {
        id,
        body,
        context,
        query_only: query_only || body.is_empty(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn accepts_only_fresh_direct_owner_messages_once() {
        let mut binding = Binding {
            owner: "me".into(),
            bot: "bot".into(),
            ..Default::default()
        };
        let msg = json!({"from_user_id":"me","to_user_id":"bot","message_type":1,"message_id":u64::MAX,
             "create_time_ms":400_000,"context_token":"context",
             "item_list":[{"type":1,"text_item":{"text":"查看录制"}}]});
        for (field, value) in [
            ("from_user_id", json!("other")),
            ("to_user_id", json!("other")),
            ("group_id", json!("group")),
            ("is_from_group", json!(1)),
            ("message_id", Value::Null),
            ("message_type", json!(2)),
            ("delete_time_ms", json!(1)),
            ("create_time_ms", json!(399999)),
            ("context_token", json!("")),
            ("item_list", json!([])),
            ("message_state", json!(1)),
        ] {
            let mut bad = msg.clone();
            bad[field] = value;
            assert!(
                accept(&binding, &bad, 400_000, 400_010).is_none(),
                "{field}"
            );
        }
        assert!(accept(&binding, &msg, 1, 800_000).is_none());
        for items in [
            json!([{"type":1,"text_item":{"text":"暂停全部"},"ref_msg":{"text":"确认"}}]),
            json!([{"type":3,"voice_item":{"text":"确认"}}]),
            json!([msg["item_list"][0], msg["item_list"][0]]),
            json!([{"type":2}]),
        ] {
            let mut other = msg.clone();
            other["item_list"] = items;
            assert!(accept(&binding, &other, 1, 400_010).unwrap().query_only);
        }
        let mut numeric = msg.clone();
        numeric["is_from_group"] = json!(0);
        numeric["message_type"] = json!("1");
        numeric["item_list"][0]["type"] = json!("1");
        assert_eq!(
            accept(&binding, &numeric, 400_000, 400_010).unwrap().body,
            "查看录制"
        );
        let id = accept(&binding, &msg, 400_000, 400_010).unwrap().id;
        binding.seen.push_back(id);
        assert!(accept(&binding, &msg, 400_000, 400_010).is_none());
    }
}
