use super::{Session, Value, json};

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

fn catalog(slot: Option<usize>, names: &[&str]) -> Value {
    let mut meta = metadata(slot);
    if !names.is_empty() {
        meta[NAMES] = json!(names);
    }
    json!({"href":"wtn:tools","method":"tools/list","params":{"_meta":meta}})
}

pub(super) fn entry(slot: Option<usize>, choices: Value, linked: bool) -> Value {
    let mut all = catalog(slot, &[]);
    all["fields"] = json!([{"path":"/params/_meta/io.github.kimjooyoon~1toolNames","type":"array","minItems":1,"uniqueItems":true,"items":choices}]);
    let mut links = json!({"start":catalog(slot,&["work","demand","quote","reuse_costs","ledger_head"]),"catalog":all});
    if linked {
        for name in ["ledger_head", "audit", "offers", "phase_alerts"] {
            if name == "phase_alerts" && slot.is_none() {
                continue;
            }
            let args = if name == "offers" { json!({"revision":"snapshot"}) } else { json!({}) };
            links[name] = call(slot, name, args);
            links[name]["params"]["_meta"][STRUCTURED] = true.into();
        }
    }
    json!({"_links":links})
}

pub(super) fn next(slot: Option<usize>, name: &str, args: &Value, page: &Value, structured: bool) -> Option<Value> {
    let cursor = page["next_cursor"].as_str().filter(|s| !s.is_empty())?;
    if !matches!(name, "balance" | "offers" | "plan_work" | "reuse_plan" | "match_paid") {
        return None;
    }
    let mut args = args.clone();
    args["cursor"] = cursor.into();
    if let Some(version) = page["revision"].as_str() {
        args["revision"] = version.into();
    }
    let mut link = call(slot, name, args);
    if structured {
        link["params"]["_meta"][STRUCTURED] = true.into();
    }
    Some(link)
}

fn call(slot: Option<usize>, name: &str, args: Value) -> Value {
    json!({"href":format!("wtn:tool/{name}"),"method":"tools/call","params":{"name":name,"arguments":args,"_meta":metadata(slot)}})
}

#[cfg(test)]
pub(super) fn tool_meta(name: &str, read: bool, slot: Option<usize>) -> Value {
    let mut links = json!({"self":catalog(slot,&[name])});
    if read {
        let mut form = call(slot, name, json!({}));
        form["inputSchema"] = json!("#/inputSchema");
        links["form"] = form;
    }
    json!({(KEY):{"_links":links}})
}

#[cfg(test)]
pub(super) fn list_meta(slot: Option<usize>) -> Value {
    json!({(KEY):{"_links":{"catalog":catalog(slot,&[])}}})
}

pub(super) fn transitions(
    value: &Value,
    failed: bool,
    name: &str,
    session: &Session,
    slot: Option<usize>,
    actor: Option<&str>,
    sponsor: bool,
) -> Value {
    let write = actor.is_some() && !sponsor;
    let mut links = json!({"catalog":catalog(slot,&[])});
    if failed {
        if value["verify_ids"].is_string() || value["verify_ids"].is_object() {
            links["reconcile"] = catalog(slot, &["earnings", "phases"]);
        }
    } else {
        match name {
            "quote"
                if write
                    && value["payer"].as_str() == actor
                    && value["quote_id"].is_string()
                    && value["shortfall"] == 0 =>
            {
                links["review"] = call(slot, "buy", json!({"need":value["need"],"quote_id":value["quote_id"]}));
            }
            "review_reward"
                if sponsor
                    && actor.is_some()
                    && value["sponsor"].as_str() == actor
                    && value["review_id"].is_string() =>
            {
                links["review"] = call(
                    slot,
                    "reward_demand",
                    json!({"id":value["id"],"reward":value["gross"],"review_id":value["review_id"]}),
                );
            }
            "reuse_exact"
                if write
                    && value["eligible"] == true
                    && session
                        .pending
                        .as_ref()
                        .is_some_and(|p| value["ticket"] == *p.ticket && value["revision"] == p.revision) =>
            {
                links["review"] = call(slot, "commit_exact", json!({"ticket":value["ticket"]}));
            }
            "reuse_costs" if write => links["inspect"] = catalog(slot, &["reuse_exact"]),
            "work" => links["inspect"] = catalog(slot, &["preview", "draft_plan", "match_work"]),
            "demand" => links["inspect"] = catalog(slot, &["plan_work", "draft_plan"]),
            "buy" | "commit_exact" | "commit_group" | "give" | "give_many" | "reward_demand" => {
                links["reconcile"] = catalog(slot, &["activity", "earnings", "phases"])
            }
            _ => {}
        }
        if let Some(review) = links.get_mut("review") {
            review["requires_review"] = true.into();
        }
        let poll = match name {
            "watch_activity" | "activity_changes" => Some("activity_changes"),
            "watch_phases" | "phase_changes" => Some("phase_changes"),
            "earnings" | "earnings_changes" => Some("earnings_changes"),
            _ => None,
        };
        if let Some(tool) = poll
            && value["watch"].is_string()
        {
            links["poll"] = call(slot, tool, json!({"watch":value["watch"]}));
        }
    }
    json!({(KEY):{"_links":links}})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::market::Market;
    #[test]
    fn navigation_follows_start_without_prior_tool_names() {
        let dir = std::env::temp_dir().join(format!("wtn-nav-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("market.deals"), "").unwrap();
        let mut m = Market::connect(dir.to_str().unwrap());
        let mut slots = [Session::default(), Session::default()];
        let mut cache = Default::default();
        let mut follow = |link: &Value| {
            let req = json!({"jsonrpc":"2.0","id":1,"method":link["method"],"params":link["params"]});
            let res = super::super::reply(&mut m, None, false, &mut slots, &mut cache, req).unwrap();
            assert!(res.get("error").is_none(), "{res}");
            res["result"].clone()
        };
        let init = follow(&json!({"method":"initialize","params":{"_meta":{(SLOT):1}}}));
        let list = follow(&init["capabilities"]["experimental"][KEY]["_links"]["start"]);
        let tools = list["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 5);
        for t in tools {
            let links = &t["_meta"][KEY]["_links"];
            assert_eq!(links["form"]["params"]["_meta"][SLOT], 1);
            assert_eq!(follow(&links["self"])["tools"][0], *t);
        }
        let head = tools.iter().find(|t| t["name"] == "ledger_head").unwrap();
        let res = follow(&head["_meta"][KEY]["_links"]["form"]);
        assert_ne!(res["isError"], true);
        let all = follow(&res["_meta"][KEY]["_links"]["catalog"]);
        assert!(all["tools"].as_array().unwrap().iter().all(|t| t["name"] != "buy"));
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn linked_entry_reads_and_pages_without_a_catalog_round_trip() {
        let dir = std::env::temp_dir().join(format!("wtn-direct-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("market.deals");
        let mut text = String::from("deposit ann 1000\n");
        for i in 0..51 {
            text.push_str(&format!("offer j{i} ann 5\n"));
        }
        std::fs::write(&path, &text).unwrap();
        for count in [1, 2] {
            let mut market = Market::connect(dir.to_str().unwrap());
            let mut slots: Vec<_> = (0..count).map(|_| Session::default()).collect();
            let mut cache = Default::default();
            let mut follow = |link: &Value| {
                let request = json!({"jsonrpc":"2.0","id":1,"method":link["method"],"params":link["params"]});
                let reply = super::super::reply(&mut market, None, false, &mut slots, &mut cache, request).unwrap();
                assert!(reply.get("error").is_none(), "{reply}");
                reply["result"].clone()
            };
            let init = |enabled| json!({"method":"initialize","params":{"_meta":{(SLOT):count-1,(KEY):enabled}}});
            assert!(follow(&init(false))["capabilities"]["experimental"][KEY]["_links"].get("offers").is_none());
            let start = follow(&init(true));
            let links = &start["capabilities"]["experimental"][KEY]["_links"];
            assert_eq!(links.get("phase_alerts").is_some(), count == 2);
            for (name, link) in links.as_object().unwrap() {
                if link["method"] != "tools/call" {
                    continue;
                }
                assert!(matches!(name.as_str(), "ledger_head" | "audit" | "offers" | "phase_alerts"));
                assert_eq!(link["params"]["_meta"][SLOT].as_u64(), (count == 2).then_some(1));
                let result = follow(link);
                assert!(result["structuredContent"].is_object(), "{result}");
                assert_eq!(result["content"], json!([]));
                if name != "offers" {
                    continue;
                }
                let page = &result["structuredContent"];
                let next = &result["_meta"][KEY]["_links"]["next"];
                assert_eq!(next["params"]["_meta"], link["params"]["_meta"]);
                assert_eq!(next["params"]["arguments"]["cursor"], page["next_cursor"]);
                assert_eq!(next["params"]["arguments"]["revision"], page["revision"]);
                assert!(page["revision"].as_str().unwrap().starts_with("snapshot-"));
                let last = follow(next);
                assert_eq!(last["structuredContent"]["offers"].as_array().unwrap().len(), 1);
                assert!(last["_meta"][KEY]["_links"].get("next").is_none());
            }
        }
        assert_eq!(std::fs::read_to_string(path).unwrap(), text);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn next_links_keep_filters_without_exposing_drafts_or_replaying_writes() {
        let page = json!({"next_cursor":"page2","revision":"r","items":[]});
        for name in ["match_work", "give", "commit_exact", "offer_changes"] {
            assert!(next(None, name, &json!({"text":"private"}), &page, false).is_none());
        }
        for name in ["balance", "plan_work", "match_paid", "reuse_plan", "offers"] {
            let args = json!({"revision":"latest","cursor":"old","min_earned":3});
            let link = next(Some(255), name, &args, &page, false).unwrap();
            assert_eq!(link["params"]["arguments"], json!({"cursor":"page2","revision":"r","min_earned":3}));
            assert_eq!(link["params"]["_meta"], metadata(Some(255)));
            assert!(next(None, name, &args, &json!({"next_cursor":null}), true).is_none());
        }
    }

    #[test]
    fn navigation_limits_review_to_matching_funded_actor() {
        let review = |actor, sponsor, shortfall, err| {
            let value = json!({"need":"n","payer":"a","quote_id":"q","shortfall":shortfall});
            transitions(&value, err, "quote", &Session::default(), None, actor, sponsor)[KEY]["_links"]["review"]
                .clone()
        };
        let link = review(Some("a"), false, 0, false);
        assert_eq!(link["requires_review"], true);
        assert_eq!(link["params"]["arguments"], json!({"need":"n","quote_id":"q"}));
        for denied in [
            review(None, false, 0, false),
            review(Some("b"), false, 0, false),
            review(Some("a"), true, 0, false),
            review(Some("a"), false, 1, false),
            review(Some("a"), false, 0, true),
        ] {
            assert!(denied.is_null());
        }
    }
}
