use super::{Binding, text};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub(super) struct Incoming<'a> {
    pub(super) id: String,
    pub(super) body: &'a str,
    pub(super) context: &'a str,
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
    let at = number(&msg["create_time_ms"])?;
    if at < since
        || at < now - 300_000
        || at > now + 60_000
        || msg["message_type"] != 1
        || msg["from_user_id"].as_str()? != binding.owner
        || (!msg["to_user_id"].is_null() && msg["to_user_id"] != binding.bot)
        || !(msg["group_id"].is_null() || msg["group_id"] == "")
        || !(msg["delete_time_ms"].is_null() || number(&msg["delete_time_ms"]) == Some(0))
        || msg["is_from_group"] == true
    {
        return None;
    }
    let [item] = msg["item_list"].as_array()?.as_slice() else {
        return None;
    };
    let body = text(&item["text_item"], "text");
    let context = text(msg, "context_token");
    if item["type"] != 1
        || body.is_empty()
        || body.len() > 8192
        || context.is_empty()
        || context.len() > 16384
        || !item["ref_msg"].is_null()
    {
        return None;
    }
    let key = ["message_id", "client_id", "seq"].iter().find_map(|k| {
        let v = &msg[*k];
        let s = if v.is_number() {
            v.to_string()
        } else {
            v.as_str()?.to_owned()
        };
        (!s.is_empty() && s != "0" && s.len() <= 256).then_some(s)
    })?;
    let id = format!("{:x}", Sha256::digest(key.as_bytes()));
    (!binding.seen.contains(&id)).then_some(Incoming { id, body, context })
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
            ("message_id", Value::Null),
            ("message_type", json!(2)),
            ("delete_time_ms", json!(1)),
            ("create_time_ms", json!(399999)),
            ("context_token", json!("")),
            ("item_list", json!([{"type":2}])),
            (
                "item_list",
                json!([msg["item_list"][0], msg["item_list"][0]]),
            ),
        ] {
            let mut bad = msg.clone();
            bad[field] = value;
            assert!(
                accept(&binding, &bad, 400_000, 400_010).is_none(),
                "{field}"
            );
        }
        assert!(accept(&binding, &msg, 1, 800_000).is_none());
        let id = accept(&binding, &msg, 400_000, 400_010).unwrap().id;
        binding.seen.push_back(id);
        assert!(accept(&binding, &msg, 400_000, 400_010).is_none());
    }
}
