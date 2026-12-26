use super::*;

#[test]
fn demand_delta_advances_live_links_only_for_unchanged_rows() {
    let dir = std::env::temp_dir().join(format!("wtn-demand-delta-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let proof = deals::hash(b"has x");
    std::fs::write(&path, format!("check 6861732078\ndeposit a 500\noffer first a 40 m check-{proof}\n")).unwrap();
    let append =
        |event: &str| writeln!(std::fs::OpenOptions::new().append(true).open(&path).unwrap(), "{event}").unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut sessions = [Session { ready: true, ..Session::default() }];
    let mut cache = RouterCache::default();
    let mut run = |args: &Value| {
        let params = navigation::read_link(None, "demand", args.clone(), true)["params"].take();
        let request = json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":params});
        let mut reply = reply(&mut market, None, false, &mut sessions, &mut cache, request).unwrap();
        let result = &mut reply["result"];
        let next = result["_meta"][navigation::KEY]["_links"]["poll"]["params"]["arguments"].take();
        (result["structuredContent"].take(), next, reply["error"]["code"].take())
    };
    let mut args = json!({"who":"m","cost":1,"include_ids":true,"delta":true});
    assert_eq!(run(&args).2, -32602);
    args["since"] = "start".into();
    let (first, poll, _) = run(&args);
    assert_eq!(first["items"][0]["assigned_ids"], json!(["first"]));
    append(&format!("offer other a 10 n check-{proof}"));
    let (idle, next, _) = run(&poll);
    assert_eq!(idle["unchanged"], true);
    assert!(idle.get("items").is_none());
    assert_ne!(idle["revision"], first["revision"]);
    assert_ne!(idle["poll"], first["poll"]);
    assert_eq!(next["since"], idle["poll"]);
    assert_eq!(next["delta"], true);
    assert_eq!(run(&next).0, json!({"unchanged":true}));
    let replay = run(&poll).0;
    assert_eq!(replay["items"], first["items"]);
    assert_eq!(replay["revision"], idle["revision"]);
    let mut changed = next.clone();
    changed["cost"] = 2.into();
    assert_eq!(run(&changed).0["cost"], 2);
    append(&format!("cancel first a\noffer replacement a 40 m check-{proof}"));
    let (full, after, _) = run(&next);
    assert_eq!(full["items"][0]["assigned_ids"], json!(["replacement"]));
    append("day");
    let (tomorrow, later, _) = run(&after);
    assert_ne!(tomorrow["day"], full["day"]);
    assert!(tomorrow["items"].is_array());
    append("deposit unrelated 10");
    let mut legacy = later.clone();
    legacy["delta"] = false.into();
    assert!(run(&legacy).0["items"].is_array());
    assert_eq!(run(&later).0["unchanged"], true);
    append(&format!("deposit b 500\noffer second b 20 m check-{proof}"));
    let mut prices = json!({"who":"m","cost":0,"costs":[0,19,18],"screened":true,"since":"start","delta":true});
    let (_, mut options, _) = run(&prices);
    options["curve_only"] = true.into();
    let (curve, link, _) = run(&options);
    assert_eq!(curve["margin_by_cost"], json!([19, 0, 1]));
    assert_eq!(link["curve_only"], true);
    assert_eq!(run(&link).0, json!({"unchanged":true}));
    prices["since"] = link["since"].clone();
    assert!(run(&prices).0["items"].is_array());
    append("deposit unrelated 1");
    let (idle, next, _) = run(&link);
    assert_eq!(idle["unchanged"], true);
    append("cancel second b");
    assert_eq!(run(&next).0["margin_by_cost"], json!([0, 0, 0]));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn demand_poll_links_bind_live_options_and_refresh_replaced_orders() {
    let dir = std::env::temp_dir().join(format!("wtn-demand-poll-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let proof = deals::hash(b"has x");
    let data = format!(
        "check 6861732078\ndeposit a 200\ndeposit b 200\noffer old a 40 m check-{proof}\noffer public b 30 check-{proof}\n"
    );
    std::fs::write(&path, &data).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut sessions: [Session; 2] =
        std::array::from_fn(|i| Session { ready: true, slot: Some(i as u8), ..Session::default() });
    let mut cache = RouterCache::default();
    let mut run = |params: &Value| {
        let request = json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":params});
        let mut response = reply(&mut market, None, false, &mut sessions, &mut cache, request).unwrap();
        response.get_mut("result").map(Value::take).unwrap_or(response)
    };
    let args = json!({"who":"m","cost":1,"screened":true,"costs":[1,40],"include_ids":true,"since":"start"});
    let params = navigation::read_link(Some(1), "demand", args, true)["params"].take();
    let first = run(&params);
    let page = &first["structuredContent"];
    assert_eq!(page["items"][0]["assigned_ids"], json!(["old"]));
    assert_ne!(page["poll"], page["revision"]);
    let poll = &first["_meta"][navigation::KEY]["_links"]["poll"]["params"];
    assert_eq!(poll["arguments"]["since"], page["poll"]);
    assert_eq!(poll["_meta"], params["_meta"]);
    let idle = run(poll);
    assert_eq!(idle["structuredContent"], json!({"unchanged":true}));
    assert_eq!(idle["_meta"][navigation::KEY]["_links"]["poll"]["params"], *poll);
    for change in [
        json!({"who":"other"}),
        json!({"cost":2}),
        json!({"costs":[40,1]}),
        json!({"assigned_only":true}),
        json!({"limit":1}),
        json!({"packed":true}),
        json!({"include_ids":false}),
    ] {
        let mut other = poll.clone();
        other["arguments"].as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
        let result = run(&other);
        let fresh = &result["structuredContent"];
        assert!(fresh["items"].is_array());
        assert_ne!(fresh["poll"], page["poll"]);
        assert_eq!(fresh["revision"], page["revision"]);
    }
    let mut unscreened = poll.clone();
    unscreened["arguments"].as_object_mut().unwrap().remove("costs");
    let token = run(&unscreened)["structuredContent"]["poll"].take();
    unscreened["arguments"]["since"] = token;
    unscreened["arguments"]["screened"] = false.into();
    assert!(run(&unscreened)["structuredContent"]["items"].is_array());
    for pin in [json!("snapshot"), page["revision"].clone()] {
        let mut fixed = poll.clone();
        fixed["arguments"]["revision"] = pin;
        assert_eq!(run(&fixed)["error"]["code"], -32602);
    }
    let mut invalid = poll.clone();
    invalid["arguments"]["since"] = "bad".into();
    assert_eq!(run(&invalid)["error"]["code"], -32602);
    std::fs::write(&path, format!("{data}cancel old a\noffer new a 40 m check-{proof}\n")).unwrap();
    let changed = run(poll);
    let update = &changed["structuredContent"];
    assert_eq!(update["items"][0]["assigned_ids"], json!(["new"]));
    assert_ne!(update["revision"], page["revision"]);
    assert_ne!(update["poll"], page["poll"]);
    let next = &changed["_meta"][navigation::KEY]["_links"]["poll"]["params"];
    assert_eq!(run(next)["structuredContent"], json!({"unchanged":true}));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn saved_demand_polls_are_bounded_isolated_and_replaced_only_on_success() {
    let dir = std::env::temp_dir().join(format!("wtn-demand-watch-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let proof = deals::hash(b"has x");
    std::fs::write(&path,format!("deposit a 1000\ndeposit b 1000\ncheck 6861732078\noffer a1 a 20 m check-{proof}\noffer b1 b 20 m check-{proof}\n")).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut sessions: [Session; 2] =
        std::array::from_fn(|i| Session { ready: true, slot: Some(i as u8), ..Session::default() });
    let mut cache = RouterCache::default();
    let mut run = |slot, args: Value| {
        let params = navigation::read_link(Some(slot), "demand", args, true)["params"].take();
        reply(
            &mut market,
            None,
            false,
            &mut sessions,
            &mut cache,
            json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":params}),
        )
        .unwrap()
    };
    let mut args = json!({"who":"m","cost":0,"costs":[5,2,2,2],"limit":[1,2,1,2],"winner_only":true,"curve_only":true,"screened":true,"assigned_only":true,"since":"start","save_policy":true});
    args["include_ids"] = true.into();
    args["packed"] = true.into();
    let first = run(0, args.clone());
    let result = &first["result"];
    let page = &result["structuredContent"];
    assert_eq!(page["winner"]["index"], 1, "{first}");
    assert_eq!(page["winner"]["items"].as_array().unwrap().len(), 1);
    let poll = &result["_meta"][navigation::KEY]["_links"]["poll"]["params"]["arguments"];
    assert_eq!(*poll, json!({"who":"m","cost":0,"policy":page["policy"],"since":page["poll"]}));
    assert_eq!(run(0, poll.clone())["result"]["structuredContent"]["unchanged"], true);
    writeln!(std::fs::OpenOptions::new().append(true).open(&path).unwrap(), "deposit other 1").unwrap();
    assert_eq!(run(0, poll.clone())["result"]["structuredContent"]["winner"], page["winner"]);
    let mut tracked = args.clone();
    tracked["delta"] = true.into();
    let saved = run(1, tracked);
    let mut latest = saved["result"]["_meta"][navigation::KEY]["_links"]["poll"]["params"]["arguments"].clone();
    let append =
        |line: &str| writeln!(std::fs::OpenOptions::new().append(true).open(&path).unwrap(), "{line}").unwrap();
    for change in ["deposit other 1".to_string(), format!("offer public a 20 check-{proof}")] {
        append(&change);
        let advanced = run(1, latest.clone());
        let body = &advanced["result"]["structuredContent"];
        assert_eq!(body["unchanged"], true, "{advanced}");
        assert!(body["revision"].is_string() && body.get("winner").is_none());
        assert_ne!(body["poll"], latest["since"]);
        latest = advanced["result"]["_meta"][navigation::KEY]["_links"]["poll"]["params"]["arguments"].clone();
        assert_eq!(latest["since"], body["poll"]);
        assert_eq!(latest.as_object().unwrap().len(), 4);
    }
    append(&format!("cancel a1 a\noffer replacement a 20 m check-{proof}"));
    let changed = run(1, latest);
    let replacement = &changed["result"]["structuredContent"]["winner"];
    assert_eq!(replacement["margin"], page["winner"]["margin"]);
    assert!(replacement["items"][0]["assigned_ids"].to_string().contains("replacement"));
    let other = run(1, args.clone());
    assert_ne!(other["result"]["structuredContent"]["policy"], page["policy"]);
    assert_eq!(run(1, poll.clone())["result"]["isError"], true);
    for (key, v) in [("who", json!("other")), ("cost", json!(1))] {
        let mut bad = poll.clone();
        bad[key] = v;
        assert_eq!(run(0, bad)["result"]["isError"], true);
    }
    let mut bad = poll.clone();
    bad["limit"] = 1.into();
    assert_eq!(run(0, bad)["error"]["code"], -32602);
    for (k, v) in [("since", page["poll"].clone()), ("who", json!("x".repeat(501))), ("winner_only", json!(false))] {
        let mut bad = args.clone();
        bad[k] = v;
        assert_eq!(run(0, bad)["error"]["code"], -32602);
    }
    writeln!(std::fs::OpenOptions::new().append(true).open(&path).unwrap(), "cancel b1 b").unwrap();
    let changed = run(0, poll.clone());
    let page = &changed["result"]["structuredContent"];
    assert_eq!(page.get("winner"), Some(&Value::Null));
    let next = &changed["result"]["_meta"][navigation::KEY]["_links"]["poll"]["params"]["arguments"];
    assert_eq!(next["policy"], poll["policy"]);
    assert_eq!(run(0, next.clone())["result"]["structuredContent"]["unchanged"], true);
    args["costs"] = json!(vec![1; 256]);
    args["limit"] = json!((0..256).map(|i| i % 50 + 1).collect::<Vec<_>>());
    assert!(run(0, args)["result"]["structuredContent"]["policy"].is_string());
    assert_eq!(run(0, poll.clone())["result"]["isError"], true);
    assert_eq!(sessions[0].demand_policy.as_ref().unwrap().choices.len(), 50);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn shared_demand_isolates_poll_history_and_rechecks_scope_actor_and_replacements() {
    let dir = std::env::temp_dir().join(format!("wtn-shared-demand-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let proof = deals::hash(b"has x");
    let initial = format!(
        "check 6861732078\ndeposit a 1000\ndeposit b 1000\noffer left a 20 m check-{proof}\noffer right a 40 n check-{proof}\noffer public b 30 check-{proof}\n"
    );
    std::fs::write(&path, &initial).unwrap();
    let append =
        |line: &str| writeln!(std::fs::OpenOptions::new().append(true).open(&path).unwrap(), "{line}").unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut slots: [Session; 3] =
        std::array::from_fn(|i| Session { slot: Some(i as u8), ready: true, ..Session::default() });
    let mut cache = RouterCache::default();
    let mut query = |slot: usize, who: &str, assigned: bool, since: &Value| {
        let args = json!({"who":who,"cost":0,"include_ids":true,"assigned_only":assigned,"since":since,"delta":true});
        let params = navigation::read_link(Some(slot), "demand", args, true)["params"].take();
        let req = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":params});
        let mut result = reply(&mut market, None, false, &mut slots, &mut cache, req).unwrap();
        let page = result["result"]["structuredContent"].take();
        assert!(page.is_object(), "{result}");
        (page, cache.demand[usize::from(assigned)].as_ref().unwrap().rank.rows.as_ptr())
    };
    let start = json!("start");
    let (a, ptr) = query(0, "m", false, &start);
    assert_eq!(a["items"][0]["open_ids"], json!(["public"]));
    let (b, other) = query(1, "m", false, &start);
    assert_eq!(ptr, other);
    assert_eq!(a, b);
    append("deposit peer 1");
    let (fresh, _) = query(2, "m", false, &a["poll"]);
    assert_eq!(fresh["items"], a["items"]);
    let (idle, _) = query(0, "m", false, &a["poll"]);
    assert_eq!(idle["unchanged"], true);
    assert_eq!(query(1, "m", false, &b["poll"]).0["unchanged"], true);
    let (assigned, _) = query(2, "m", true, &start);
    assert_eq!(assigned["items"][0]["open_ids"], json!([]));
    append(&format!("cancel left a\noffer replacement a 20 m check-{proof}"));
    let replacement = json!(["replacement"]);
    assert_eq!(query(2, "m", true, &assigned["poll"]).0["items"][0]["assigned_ids"], replacement);
    assert_eq!(query(1, "m", false, &idle["poll"]).0["items"][0]["assigned_ids"], replacement);
    let (updated, _) = query(0, "m", false, &idle["poll"]);
    assert_eq!(updated["items"][0]["assigned_ids"], replacement);
    assert_eq!(query(1, "n", false, &start).0["items"][0]["assigned_ids"], json!(["right"]));
    std::fs::write(&path, initial.replace("left", "rewritten")).unwrap();
    let (changed, _) = query(0, "m", false, &updated["poll"]);
    assert_eq!(changed["items"][0]["assigned_ids"], json!(["rewritten"]));
    std::fs::remove_dir_all(dir).unwrap();
}
