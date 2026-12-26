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
        assert_eq!(links["phase_totals"]["method"], "tools/call");
        for (name, link) in links.as_object().unwrap() {
            if link["method"] != "tools/call" {
                continue;
            }
            assert!(matches!(name.as_str(), "ledger_head" | "phase_totals" | "audit" | "offers" | "phase_alerts"));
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
    let request = json!({"who":"maker","text":["private","other"],"limit":3,"min_earned":1});
    let link = next(Some(1), "match_work", &request, &page, true).unwrap();
    assert_eq!(
        link["params"]["arguments"],
        json!({"who":"maker","cursor":"page2","revision":"r","limit":3,"min_earned":1})
    );
    assert_eq!(link["fields"][0]["from_request"], "/params/arguments/text");
    assert!(!link.to_string().contains("private"));
    let mut wrapped = request.clone();
    wrapped["text"] = json!({"wrap":["private","suffix"],"texts":["one","two"]});
    let mut object = next(Some(1), "match_work", &wrapped, &page, true).unwrap();
    assert_eq!(object["fields"][0]["type"], "object");
    object["fields"][0]["type"] = "array".into();
    assert_eq!(object, link);
    let mut scalar = request.clone();
    scalar["text"] = "private".into();
    let mut single = next(Some(1), "match_work", &scalar, &page, true).unwrap();
    assert_eq!(single["fields"][0]["type"], "string");
    single["fields"][0]["type"] = "array".into();
    assert_eq!(single, link);
    assert!(next(None, "match_work", &json!({"text":"private"}), &page, false).is_none());
    assert!(next(None, "match_work", &scalar, &json!({"next_cursor":"page2"}), false).is_none());
    for name in ["give", "commit_exact", "offer_changes"] {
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
fn poll_links_follow_live_tokens_preserve_counts_and_stop_on_expiry() {
    let dir = std::env::temp_dir().join(format!("wtn-poll-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let initial = "deposit ann 100\noffer a ann 10\n";
    std::fs::write(&path, initial).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut slots = [0, 1].map(|i| Session { slot: Some(i), ready: true, reset_watches: true, ..Session::default() });
    let mut cache = Default::default();
    let mut follow = |link: &Value| {
        let request = json!({"jsonrpc":"2.0","id":1,"method":link["method"],"params":link["params"]});
        let reply = super::super::reply(&mut market, None, false, &mut slots, &mut cache, request).unwrap();
        assert!(reply.get("error").is_none(), "{reply}");
        reply["result"].clone()
    };
    let windows = read_link(
        Some(1),
        "phases",
        json!({"ids":{"prefix":"j","first":"000","count":256},"windows":[[0,128],[1,128,2]],"revision":"latest"}),
        true,
    );
    let rows = follow(&windows);
    let poll = &rows["_meta"][KEY]["_links"]["poll"];
    assert_eq!(poll, &windows);
    assert_eq!(follow(poll)["structuredContent"]["rows"], json!([[128], [128]]));
    let mut fixed = windows;
    fixed["params"]["arguments"]["revision"] = "snapshot".into();
    assert!(follow(&fixed)["_meta"][KEY]["_links"].get("poll").is_none());
    let start = read_link(Some(1), "watch_phases", json!({"ids":["a","b"],"repeat":16384,"counts_only":true}), true);
    let page = follow(&start);
    let link = &page["_meta"][KEY]["_links"]["poll"];
    assert_eq!(link["params"]["_meta"], start["params"]["_meta"]);
    assert_eq!(link["params"]["arguments"], json!({"counts_only":true,"watch":page["structuredContent"]["watch"]}));
    std::fs::write(&path, format!("{initial}cancel a ann\noffer b ann 10\n")).unwrap();
    let changed = follow(link);
    assert_eq!(changed["content"], json!([]));
    assert!(changed["structuredContent"].get("changes").is_none());
    assert_eq!(changed["structuredContent"]["counts"], json!({"cancelled":16384,"offered":16384}));
    let next = &changed["_meta"][KEY]["_links"]["poll"];
    assert_ne!(link, next);
    assert_eq!(next["params"]["arguments"]["watch"], changed["structuredContent"]["watch"]);
    let stale = follow(link);
    assert_eq!(stale["isError"], true);
    assert!(stale["_meta"][KEY]["_links"].get("poll").is_none());
    assert_eq!(follow(next)["structuredContent"], changed["structuredContent"]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn poll_links_keep_format_and_drop_inputs_on_watch_creation() {
    let page = json!({"watch":"fresh","revision":"v2"});
    for flags in [
        json!({"compact":true,"distinct":true}),
        json!({"by_id":true,"packed":true,"with_counts":true}),
        json!({"bitmap":true}),
        json!({"ranges":true}),
    ] {
        let mut args = flags;
        args["watch"] = "old".into();
        let link = poll(None, "phase_changes", &args, &page, false).unwrap();
        args["watch"] = "fresh".into();
        assert_eq!(link, call(None, "phase_changes", args));
    }
    let args = json!({"who":"m","costs":[1,2],"min_margins":[2,3],"since":"v1"});
    let link = poll(Some(255), "offer_changes", &args, &page, true).unwrap();
    assert_eq!(link["params"]["arguments"], json!({"who":"m","costs":[1,2],"min_margins":[2,3],"since":"v2"}));
    assert_eq!(
        poll(None, "offer_changes", &json!({}), &page, false).unwrap()["params"]["arguments"],
        json!({"since":"v2"})
    );
    for (source, target) in [("watch_activity", "activity_changes"), ("earnings", "earnings_changes")] {
        assert_eq!(
            poll(None, source, &args, &page, true),
            Some(read_link(None, target, json!({"watch":"fresh"}), true))
        );
    }
    assert!(poll(None, "earnings_changes", &json!({"release":true}), &json!({"watch":null}), true).is_none());
    assert!(poll(None, "commit_exact", &args, &page, true).is_none());
}
