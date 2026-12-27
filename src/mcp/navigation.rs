mod forms;
mod transitions;

use super::{Session, Value, json};
pub(super) use forms::{delivery, draft_forms, entered, group_links, order_links};
pub(super) use transitions::transitions;

pub(super) const COMPARE: &str = "io.github.kimjooyoon/compareDrafts";
pub(super) const KEY: &str = "io.github.kimjooyoon/links";
pub(super) const STRUCTURED: &str = "io.github.kimjooyoon/structuredOnly";
const SLOT: &str = "io.github.kimjooyoon/session";
const NAMES: &str = "io.github.kimjooyoon/toolNames";

fn metadata(slot: Option<usize>) -> Value {
    let mut meta = json!({(KEY):true});
    if let Some(index) = slot {
        meta[SLOT] = index.into();
    }
    meta
}

pub(super) fn catalog(slot: Option<usize>, names: &[&str]) -> Value {
    let mut meta = metadata(slot);
    if !names.is_empty() {
        meta[NAMES] = json!(names);
    }
    json!({"href":"wtn:tools","method":"tools/list","params":{"_meta":meta}})
}

fn bounded(slot: Option<usize>) -> Value {
    read_link(slot, "reward_queue", json!({"scan":"bounded"}), true)
}

pub(super) fn entry(
    slot: Option<usize>,
    choices: Value,
    linked: bool,
    buyer: Option<(u64, Option<u64>)>,
    sponsor: Option<bool>,
) -> Value {
    let mut all = catalog(slot, &[]);
    all["fields"] = json!([{"path":"/params/_meta/io.github.kimjooyoon~1toolNames","type":"array","minItems":1,"uniqueItems":true,"items":choices}]);
    if let Some((remaining, limit)) = buyer {
        let scope = if limit.is_some() { "ledger" } else { "process" };
        return json!({"buyer":{"remaining":remaining,"scope":scope,"charge":["cost","stake"],"refill":false},"_links":{"start":catalog(slot,&["balance","quotes","buy","receipts"]),"catalog":all}});
    }
    let mut links = json!({"start":catalog(slot,&["work","demand","quote","reuse_costs","ledger_head"]),"catalog":all});
    if linked {
        match sponsor {
            Some(true) => {
                links["queue"] = read_link(slot, "reward_queue", json!({}), true);
                links["bounded_queue"] = bounded(slot);
                links["recover_reward"] = catalog(slot, TRANSFER_READS);
            }
            Some(false) => {
                links["ask"] = catalog(slot, &["complain"]);
                links["status"] = catalog(slot, &["reward_status"]);
                links["quote"] = catalog(slot, &["quote"]);
            }
            None => {}
        }
        for name in ["ledger_head", "phase_totals", "audit", "offers", "phase_alerts"] {
            if name == "phase_alerts" && slot.is_none() {
                continue;
            }
            let args = match name {
                "offers" => json!({"revision":"snapshot"}),
                "phase_alerts" => json!({"with_windows":true,"affected_only":true}),
                _ => json!({}),
            };
            links[name] = read_link(slot, name, args, true);
        }
    }
    json!({"_links":links})
}

pub(super) fn next(slot: Option<usize>, name: &str, args: &Value, page: &Value, structured: bool) -> Option<Value> {
    if name == "reads" && args.get("revision").is_none() {
        let cut = usize::try_from(page["next_index"].as_u64()?).ok()?;
        let ids = args["ids"].as_array()?;
        if cut == 0 || cut >= ids.len() {
            return None;
        }
        let mut suffix = json!({"ids":&ids[cut..],"max_bytes":args["max_bytes"]});
        for flag in ["same_text", "original"] {
            if args[flag] == true {
                suffix[flag] = true.into();
            }
        }
        return Some(read_link(slot, name, suffix, structured));
    }
    if matches!(name, "give" | "read") && page["encoding"] == "wtn-z1" {
        return Some(read_link(slot, "read", json!({"id":args["id"].as_str()?,"zlib":true}), structured));
    }
    let cursor = page["next_cursor"].as_str().filter(|s| !s.is_empty())?;
    if name == "match_work" {
        let kind = match &args["text"] {
            Value::String(s) if !s.is_empty() => "string",
            Value::Array(_) => "array",
            value if super::work_texts(value).is_some() => "object",
            _ => return None,
        };
        let mut next = json!({"who":args["who"].as_str()?,"cursor":cursor,"revision":page["revision"].as_str()?});
        for key in ["limit", "min_earned"] {
            if let Some(v) = args.get(key) {
                next[key] = v.clone();
            }
        }
        let mut link = read_link(slot, name, next, structured);
        link["fields"] = json!([{"path":"/params/arguments/text","from_request":"/params/arguments/text","type":kind}]);
        return Some(link);
    }
    if name == "prepare_group" {
        let mut next = json!({"cursor":cursor});
        if let Some(limit) = args.get("max_bytes") {
            next["max_bytes"] = limit.clone();
        }
        return Some(read_link(slot, name, next, structured));
    }
    if name == "receipts"
        && let Some(token) = page["resume"].as_str()
    {
        let mut next =
            json!({"ids":{"resume":token},"max_bytes":args["max_bytes"],"revision":page["revision"],"cursor":cursor});
        if args["runs"] == true {
            next["runs"] = true.into();
        }
        return Some(read_link(slot, name, next, structured));
    }
    if !(matches!(name, "balance" | "offers" | "plan_work" | "reuse_plan" | "match_paid")
        || name == "receipts" && super::json_bytes(&args["ids"]) <= 1024)
    {
        return None;
    }
    let mut args = args.clone();
    args["cursor"] = cursor.into();
    if let Some(version) = page["revision"].as_str() {
        args["revision"] = version.into();
    }
    Some(read_link(slot, name, args, structured))
}

pub(super) fn poll(slot: Option<usize>, name: &str, args: &Value, page: &Value, structured: bool) -> Option<Value> {
    let (tool, mut options) = match name {
        "watch_phases" => {
            let mut flags = json!({});
            for key in ["counts_only", "with_counts"] {
                if args[key] == true {
                    flags[key] = true.into();
                }
            }
            ("phase_changes", flags)
        }
        "phase_changes" => (name, args.clone()),
        "watch_activity" | "activity_changes" => ("activity_changes", json!({})),
        "earnings" | "earnings_changes" => ("earnings_changes", json!({})),
        "demand" | "subscribe" if name == "subscribe" || args.get("since").is_some() => {
            let mut options = if let Some(policy) = page["policy"].as_str() {
                json!({"who":args["who"],"cost":args["cost"],"policy":policy})
            } else {
                args.clone()
            };
            if let Some(token) = page["poll"].as_str() {
                options["since"] = token.into();
            } else if page["unchanged"] != true {
                return None;
            }
            return Some(read_link(slot, name, options, structured));
        }
        "quotes" | "offer_changes" => {
            let mut options = args.clone();
            options["since"] = page["revision"].as_str()?.into();
            return Some(read_link(slot, name, options, structured));
        }
        "phases" | "window_group"
            if page["poll"].is_string() || page["polls"].is_string() || page["polls"].is_array() =>
        {
            let mut next =
                if name == "phases" { json!({"ids":{"poll":page["poll"]}}) } else { json!({"polls":page["polls"]}) };
            if args["delta"] == true || args["delta"] == "runs" {
                next["delta"] = args["delta"].clone();
            }
            return Some(read_link(slot, name, next, structured));
        }
        "phases" if args["windows"].is_array() && (args.get("revision").is_none() || args["revision"] == "latest") => {
            return Some(read_link(slot, name, args.clone(), structured));
        }
        "phase_alerts" => return Some(read_link(slot, name, args.clone(), structured)),
        _ => return None,
    };
    options["watch"] = page["watch"].as_str()?.into();
    Some(read_link(slot, tool, options, structured))
}

pub(super) fn batch<'a>(slot: Option<usize>, ids: impl Iterator<Item = &'a str>, links: &mut Value) {
    let mut ids: Vec<_> = ids.take(super::MAX_ORDERS + 1).collect();
    if ids.len() < 2 {
        return;
    }
    let more = ids.len() > super::MAX_ORDERS;
    ids.truncate(super::MAX_ORDERS);
    let mut link = read_link(slot, "reads", json!({"ids":ids,"max_bytes":super::LIMIT}), true);
    link["retry_payment"] = false.into();
    if more {
        link["next_batch_index"] = ids.len().into();
    }
    links["delivery_batch"] = link;
}

pub(super) fn read_link(slot: Option<usize>, name: &str, args: Value, structured: bool) -> Value {
    let mut link = call(slot, name, args);
    if structured {
        link["params"]["_meta"][STRUCTURED] = true.into();
    }
    link
}

fn text_form(slot: Option<usize>, name: &str, args: Value, structured: bool) -> Value {
    let mut form = read_link(slot, name, args, structured);
    form["fields"] = json!([{"path":"/params/arguments/text","type":"string","minLength":1}]);
    form
}

fn call(slot: Option<usize>, name: &str, args: Value) -> Value {
    let mut link =
        json!({"href":format!("wtn:tool/{name}"),"method":"tools/call","params":{"name":name,"_meta":metadata(slot)}});
    link["params"]["arguments"] = args;
    link
}

const TRANSFER_READS: &[&str] = &["claim", "claims"];

fn transfer_link(slot: Option<usize>, receipt: &str, payer: &str, by: &str, amount: u64) -> Value {
    let mut link = read_link(slot, "claim", json!({"id":receipt}), true);
    link["match"] = json!({"claim":receipt,"phase":"given","payer":payer,"by":by,"amount":amount});
    link["requires_same_market"] = true.into();
    link["retry_payment"] = false.into();
    link["scope"] = "transfer".into();
    link
}

pub(super) fn recovery_reads(name: &str) -> Option<&'static [&'static str]> {
    match name {
        "leave_fund" => Some(&["receipts", "activity"]),
        "review_reward" | "reward_demand" => Some(TRANSFER_READS),
        _ => None,
    }
}

#[cfg(test)]
pub(super) fn tool_meta(name: &str, read: bool, slot: Option<usize>) -> Value {
    let mut links = json!({"self":catalog(slot,&[name])});
    if let Some(reads) = recovery_reads(name) {
        links["reconcile"] = catalog(slot, reads);
    }
    if read || name == "complain" {
        let mut form = call(slot, name, json!({}));
        form["inputSchema"] = json!("#/inputSchema");
        if name == "complain" {
            form["requires_consent"] = true.into();
        }
        links["form"] = form;
    }
    json!({(KEY):{"_links":links}})
}

#[cfg(test)]
pub(super) fn list_meta(slot: Option<usize>) -> Value {
    json!({(KEY):{"_links":{"catalog":catalog(slot,&[])}}})
}

#[cfg(test)]
mod deltas;
#[cfg(test)]
mod pages;
#[cfg(test)]
mod receipts;
#[cfg(test)]
mod reviews;
#[cfg(test)]
mod windows;
