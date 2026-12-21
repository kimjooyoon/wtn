use super::{Session, Value, json};

pub(super) const KEY: &str = "io.github.kimjooyoon/links";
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

pub(super) fn entry(slot: Option<usize>, choices: Value) -> Value {
    let mut all = catalog(slot, &[]);
    all["fields"] = json!([{"path":"/params/_meta/io.github.kimjooyoon~1toolNames","type":"array","minItems":1,"uniqueItems":true,"items":choices}]);
    json!({"_links":{"start":catalog(slot,&["work","demand","quote","reuse_costs","ledger_head"]),"catalog":all} })
}

fn call(slot: Option<usize>, name: &str, args: Value) -> Value {
    json!({"href":format!("wtn:tool/{name}"),"method":"tools/call","params":{"name":name,"arguments":args,"_meta":metadata(slot)}})
}

pub(super) fn tool_meta(name: &str, read: bool, slot: Option<usize>) -> Value {
    let mut links = json!({"self":catalog(slot,&[name])});
    if read {
        let mut form = call(slot, name, json!({}));
        form["inputSchema"] = json!("#/inputSchema");
        links["form"] = form;
    }
    json!({(KEY):{"_links":links}})
}

pub(super) fn list_meta(slot: Option<usize>) -> Value {
    json!({(KEY):{"_links":{"catalog":catalog(slot,&[])}}})
}

pub(super) fn transitions(
    result: &mut Value,
    name: &str,
    session: &Session,
    slot: Option<usize>,
    actor: Option<&str>,
    sponsor: bool,
) {
    let value = &result["structuredContent"];
    let mut links = json!({"catalog":catalog(slot,&[])});
    if result["isError"] == true {
        if value["verify_ids"].is_string() || value["verify_ids"].is_object() {
            links["reconcile"] = catalog(slot, &["earnings", "phases"]);
        }
    } else {
        let write = actor.is_some() && !sponsor;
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
                        .is_some_and(|p| value["ticket"] == p.ticket && value["revision"] == p.revision) =>
            {
                links["review"] = call(slot, "commit_exact", json!({"ticket":value["ticket"]}));
            }
            "work" => links["inspect"] = catalog(slot, &["preview", "draft_plan", "match_work"]),
            "demand" => links["inspect"] = catalog(slot, &["plan_work", "draft_plan"]),
            "reuse_costs" if write => links["inspect"] = catalog(slot, &["reuse_exact"]),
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
    result["_meta"][KEY]["_links"] = links;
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
    fn navigation_limits_review_to_matching_funded_actor() {
        let review = |actor, sponsor, shortfall, err| {
            let mut res = json!({"isError":err,"structuredContent":{"need":"n","payer":"a","quote_id":"q","shortfall":shortfall}});
            transitions(&mut res, "quote", &Session::default(), None, actor, sponsor);
            res["_meta"][KEY]["_links"]["review"].clone()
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
