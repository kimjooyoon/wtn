use super::{Market, Value, json};
use lines::events::{LONG_NAME, NAME, NEW_NAME_V1, new_name};

pub(super) const INVALID: &str = "invalid_ascii_name";
pub(super) fn contract() -> Value {
    json!({"v":NEW_NAME_V1,"pattern":"^[A-Za-z0-9.-]+$","max_bytes":[NAME,LONG_NAME],"references":"exact",
        "create":{"complain":"/id","publish_need":"/id","publish_product":"/id","publish_many":"/items/*/id","want":"/id","want_many":"/ids/*","want_groups":"/groups/*/ids/*","join_fund":"/fund","reserve_fund":"/request"}})
}

pub(super) fn violation(m: &mut Market, name: &str, args: &Value, actor: Option<&str>) -> Option<(String, usize)> {
    let invalid = |v: &Value, limit| v.as_str().is_some_and(|s| !new_name(s, limit));
    let id = |limit| invalid(&args["id"], limit).then(|| ("/id".to_owned(), limit));
    let first = |row: &Value| row["ids"].as_array()?.iter().position(|v| invalid(v, LONG_NAME));
    match name {
        "complain" if args["public"] == false => None,
        "complain" | "want" => id(LONG_NAME),
        "publish_need" | "publish_product" | "product_effect" => id(NAME),
        "publish_many" => args["items"].as_array()?.iter().enumerate().find_map(|(i, row)| {
            if let Some(s) = row.as_str() {
                (!new_name(s.split(' ').next()?, NAME)).then(|| (format!("/items/{i}"), NAME))
            } else {
                invalid(&row["id"], NAME).then(|| (format!("/items/{i}/id"), NAME))
            }
        }),
        "want_many" => first(args).map(|i| (format!("/ids/{i}"), LONG_NAME)),
        "want_groups" if args["groups"].is_object() => {
            first(&args["groups"]).map(|i| (format!("/groups/ids/{i}"), LONG_NAME))
        }
        "want_groups" => args["groups"]
            .as_array()?
            .iter()
            .enumerate()
            .find_map(|(i, row)| first(row).map(|j| (format!("/groups/{i}/ids/{j}"), LONG_NAME))),
        "join_fund" if invalid(&args["fund"], LONG_NAME) => {
            let fund = args["fund"].as_str()?;
            if m.deals.read().ok().and_then(|l| l.fund(fund)).is_some() {
                None
            } else {
                Some(("/fund".into(), LONG_NAME))
            }
        }
        "reserve_fund" if invalid(&args["request"], LONG_NAME) => {
            let fund = args["fund"].as_str()?;
            let repeated =
                m.deals.read().ok().and_then(|l| l.fund(fund)).and_then(|f| f.right).is_some_and(|right| {
                    Some(&*right.maker) == actor && Some(&*right.request) == args["request"].as_str()
                });
            (!repeated).then(|| ("/request".into(), LONG_NAME))
        }
        _ => None,
    }
}
