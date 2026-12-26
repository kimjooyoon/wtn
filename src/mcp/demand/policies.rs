use super::*;

#[test]
fn demand_winner_binds_capacity_and_links_only_profitable_revisions() {
    let dir = std::env::temp_dir().join(format!("wtn-winner-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let mut data = String::from("deposit a 1000\ndeposit b 1000\n");
    for (i, x) in ["x", "y", "z"].iter().enumerate() {
        let proof = deals::hash(format!("has {x}").as_bytes());
        data += &format!(
            "check 68617320{:02x}\noffer a{i} a 20 m check-{proof}\noffer b{i} b 20 m check-{proof}\n",
            x.as_bytes()[0]
        );
    }
    std::fs::write(&path, data).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut sessions = [Session::default(), Session { ready: true, ..Session::default() }];
    let mut cache = RouterCache::default();
    let mut run = |link: &Value| {
        let request = json!({"jsonrpc":"2.0","method":link["method"],"id":1,"params":link["params"]});
        let reply = reply(&mut market, None, false, &mut sessions, &mut cache, request).unwrap();
        assert!(reply.get("error").is_none(), "{reply}");
        reply["result"].clone()
    };
    let args = json!({"who":"m","screened":true,"assigned_only":true,"cost":0,"curve_only":true,"costs":[0,5,5],"limit":[1,2,2],"winner_only":true});
    let link = |a| navigation::read_link(Some(1), "demand", a, true);
    let first = run(&link(args.clone()));
    let page = &first["structuredContent"];
    assert_eq!(page["winner"], json!({"index":1,"cost":5,"limit":2,"margin":28,"count":2}));
    assert!(page.get("margin_by_cost").is_none());
    let details = &first["_meta"][navigation::KEY]["_links"]["details"];
    assert_eq!(details["params"]["arguments"]["revision"], page["revision"]);
    assert_eq!(details["params"]["arguments"]["assigned_only"], true);
    assert_eq!(details["params"]["_meta"][navigation::STRUCTURED], true);
    let expected = run(details)["structuredContent"]["items"].take();
    assert_eq!(expected.as_array().unwrap().len(), 2);
    let mut groups = args.clone();
    groups["include_groups"] = true.into();
    groups["since"] = "start".into();
    let result = run(&link(groups.clone()));
    assert_eq!(result["structuredContent"]["winner"]["items"], expected);
    assert_eq!(result["_meta"][navigation::KEY]["_links"]["draft"].as_array().unwrap().len(), 2);
    let mut no_groups = result["_meta"][navigation::KEY]["_links"]["poll"].clone();
    assert_eq!(run(&no_groups)["structuredContent"]["unchanged"], true);
    no_groups["params"]["arguments"]["include_groups"] = false.into();
    assert_eq!(run(&no_groups)["structuredContent"]["winner"], page["winner"]);
    let tool = TOOLS.iter().find(|t| t.0 == "demand").unwrap();
    for (name, value) in [
        ("packed", json!(true)),
        ("include_ids", json!(true)),
        ("policy_size", json!(1)),
        ("winner_only", json!(false)),
    ] {
        let mut bad = groups.clone();
        bad[name] = value;
        assert!(!tool.accepts(&mut bad), "{bad}");
    }
    for packed in [false, true] {
        let mut inline = args.clone();
        inline["include_ids"] = true.into();
        inline["packed"] = packed.into();
        let result = run(&link(inline));
        let mut expected = details.clone();
        expected["params"]["arguments"]["include_ids"] = true.into();
        expected["params"]["arguments"]["packed"] = packed.into();
        assert_eq!(result["structuredContent"]["winner"]["items"], run(&expected)["structuredContent"]["items"]);
        assert_eq!(result["structuredContent"]["revision"], page["revision"]);
        assert!(result["_meta"][navigation::KEY]["_links"].get("details").is_none());
    }
    let mut batch = args.clone();
    batch["costs"] = json!([0, 5, 19, 20, 5, 5]);
    batch["limit"] = json!([1, 2, 2, 3, 2, 2]);
    batch["policy_size"] = 2.into();
    batch["since"] = "start".into();
    batch["delta"] = true.into();
    let result = run(&link(batch.clone()));
    let expected = json!([[1, 2, 28], null, [4, 2, 28]]);
    assert_eq!(result["structuredContent"]["winners"], expected);
    assert!(result["structuredContent"].get("winner").is_none());
    let mut changed = result["_meta"][navigation::KEY]["_links"]["poll"].clone();
    changed["params"]["arguments"]["policy_size"] = 3.into();
    assert_eq!(run(&changed)["structuredContent"]["winners"], json!([[1, 2, 28], [4, 2, 28]]));
    batch["save_policy"] = true.into();
    let saved = run(&link(batch));
    assert_eq!(saved["structuredContent"]["winners"], expected);
    let poll = &saved["_meta"][navigation::KEY]["_links"]["poll"];
    writeln!(std::fs::OpenOptions::new().append(true).open(&path).unwrap(), "deposit extra 1").unwrap();
    let advanced = run(poll);
    assert_eq!(advanced["structuredContent"]["unchanged"], true);
    assert!(advanced["structuredContent"]["revision"].is_string());
    let mut live = args;
    live["since"] = "start".into();
    live["delta"] = true.into();
    let result = run(&link(live));
    let mut poll = result["_meta"][navigation::KEY]["_links"]["poll"].clone();
    assert_eq!(run(&poll)["structuredContent"]["unchanged"], true);
    poll["params"]["arguments"]["limit"][2] = 3.into();
    let result = run(&poll);
    assert_eq!(result["structuredContent"]["winner"]["index"], 2);
    let mut next = result["_meta"][navigation::KEY]["_links"]["poll"].clone();
    next["params"]["arguments"]["winner_only"] = false.into();
    assert_eq!(run(&next)["structuredContent"]["margin_by_cost"], json!([19, 28, 42]));
    next["params"]["arguments"]["winner_only"] = true.into();
    writeln!(std::fs::OpenOptions::new().append(true).open(&path).unwrap(), "deposit other 1").unwrap();
    assert_eq!(run(details)["isError"], true);
    let fresh = run(&next);
    assert_ne!(fresh["structuredContent"]["revision"], page["revision"]);
    assert_eq!(
        run(&fresh["_meta"][navigation::KEY]["_links"]["details"])["structuredContent"]["items"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    next["params"]["arguments"]["include_ids"] = true.into();
    next["params"]["arguments"]["since"] = fresh["structuredContent"]["poll"].clone();
    let embedded = run(&next);
    assert_eq!(embedded["structuredContent"]["winner"]["items"].as_array().unwrap().len(), 3);
    next = embedded["_meta"][navigation::KEY]["_links"]["poll"].clone();
    writeln!(std::fs::OpenOptions::new().append(true).open(&path).unwrap(), "deposit other 1").unwrap();
    let advanced = run(&next);
    assert_eq!(advanced["structuredContent"]["unchanged"], true);
    assert_ne!(advanced["structuredContent"]["revision"], embedded["structuredContent"]["revision"]);
    assert!(advanced["structuredContent"].get("winner").is_none());
    next = advanced["_meta"][navigation::KEY]["_links"]["poll"].clone();
    next["params"]["arguments"]["costs"] = json!([19, 20, 21]);
    let none = run(&next);
    assert_eq!(none["structuredContent"].get("winner"), Some(&Value::Null));
    assert!(none["_meta"][navigation::KEY]["_links"].get("details").is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn recent_demand_bounds_history_and_matches_fresh_pages_across_actor_changes() {
    let dir = std::env::temp_dir().join(format!("wtn-recent-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let mut data = String::from("deposit a 1000000\ndeposit b 1000000\n");
    for i in 0..160 {
        let text = format!("has item{i}");
        let proof = deals::hash(text.as_bytes());
        data += &format!("check {}\noffer public{i} b 15 check-{proof}\n", market::hex(&text));
        for actor in ["m", "n"] {
            data += &format!("offer {actor}{i} a {} {actor} check-{proof}\n", 20 + i % 11);
        }
    }
    std::fs::write(&path, &data).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut cache = RouterCache::default();
    let mut slots: [Session; 2] =
        std::array::from_fn(|i| Session { slot: Some(i as u8), ready: true, ..Session::default() });
    let mut fetch = |cache: &mut RouterCache,
                     slot: usize,
                     who: &str,
                     screened: bool,
                     assigned: bool,
                     version: bool,
                     limit: usize| {
        let mut args =
            json!({"who":who,"cost":0,"limit":limit,"screened":screened,"assigned_only":assigned,"include_ids":true});
        if limit == 0 {
            args["limit"] = json!([1, 20, 50]);
            args["curve_only"] = true.into();
            args.as_object_mut().unwrap().remove("include_ids");
        }
        if version {
            args["revision"] = "latest".into();
        }
        if screened {
            args["costs"] = json!([0, 14, 20]);
        }
        let params = navigation::read_link(Some(slot), "demand", args, true)["params"].take();
        let mut query = |c: &mut RouterCache| {
            let req = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":params});
            let mut result = reply(&mut market, None, false, &mut slots, c, req).unwrap();
            let page = result["result"]["structuredContent"].take();
            assert_eq!(page["revision"].is_string(), version);
            if limit == 0 {
                assert!(page["margin_by_cost"].is_array(), "{result}");
            } else {
                assert!(page["items"].is_array(), "{result}");
            }
            page
        };
        let page = query(cache);
        assert_eq!(page, query(&mut RouterCache::default()));
        page
    };
    for limit in [0, 4, 50] {
        let page = fetch(&mut cache, 0, "m", true, false, true, limit);
        fetch(&mut cache, 1, "n", true, false, true, limit);
        let retained = &cache.recent_demand.front().unwrap().1;
        assert_eq!(retained.rank.rows.len(), limit);
        assert_eq!(retained.rank.thresholds.len(), 160);
        assert_eq!(page, fetch(&mut cache, 0, "m", true, false, true, limit));
    }
    cache = RouterCache::default();
    let mut run = |cache: &mut RouterCache, slot: usize, who: &str, screened: bool, assigned: bool, version: bool| {
        fetch(cache, slot, who, screened, assigned, version, 50)
    };
    let m = run(&mut cache, 0, "m", true, false, false);
    assert_eq!(m["matched_by_cost"][0], 160);
    run(&mut cache, 1, "n", true, false, true);
    let active = &cache.demand[0].as_ref().unwrap().rank;
    assert!(active.rows.iter().all(|(_, g)| matches!(g.payers, Payers::Small(_)) && g.payers.name_bytes() == 2));
    let compact = &cache.recent_demand.front().unwrap().1;
    assert_eq!(compact.rank.rows.len(), DEMAND_LIMIT);
    assert_eq!(compact.rank.thresholds.len(), 160);
    assert!(compact.rank.rows.iter().all(|(_, g)| matches!(&g.payers, Payers::Map(map) if map.is_empty())));
    let ptr = compact.rank.rows.as_ptr();
    assert_eq!(m, run(&mut cache, 0, "m", true, false, false));
    assert_eq!(ptr, cache.recent_demand.front().unwrap().1.rank.rows.as_ptr());
    run(&mut cache, 0, "m", false, false, false);
    run(&mut cache, 1, "n", true, true, true);
    run(&mut cache, 0, "m", true, true, true);
    for i in 0..45 {
        run(&mut cache, i % 2, &format!("actor{i}"), false, false, false);
        let recent = &cache.recent_demand;
        assert!(recent.iter().map(|(bytes, _)| bytes).sum::<usize>() <= RECENT_DEMAND_BYTES);
        assert!(recent.iter().all(|(_, d)| d.rank.id_bytes() <= d.id_limit));
    }
    assert!((9..RECENT_DEMAND).contains(&cache.recent_demand.len()));
    cache = RouterCache::default();
    for i in 0..RECENT_DEMAND + 3 {
        run(&mut cache, i % 2, &format!("empty{i}"), false, true, false);
    }
    assert_eq!(cache.recent_demand.len(), RECENT_DEMAND);
    cache = RouterCache::default();
    for i in 0..18 {
        let name = format!("actor{}", i % 9);
        if (9..17).contains(&i) {
            assert!(cache.recent_demand.iter().any(|(_, d)| d.key.as_ref().is_some_and(|(owner, _)| owner == &name)));
        }
        run(&mut cache, i % 2, &name, false, false, false);
    }
    run(&mut cache, 0, "m", true, false, false);
    run(&mut cache, 1, "n", true, false, false);
    writeln!(std::fs::OpenOptions::new().append(true).open(&path).unwrap(), "cancel m0 a").unwrap();
    assert_eq!(run(&mut cache, 0, "m", true, false, false)["matched"], 159);
    std::fs::write(&path, data.replace("m0 a ", "updated a ")).unwrap();
    run(&mut cache, 1, "n", true, false, true);
    run(&mut cache, 0, "m", true, false, true);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn shared_policy_choices_preserve_limits_and_isolate_slot_resets() {
    let mut slots: [Session; 3] =
        std::array::from_fn(|i| Session { slot: Some(i as u8), ready: true, ..Session::default() });
    let mut args = json!({"who":"m","cost":0,"costs":vec![MAX_COST;256],"limit":vec![50;256],"policy_size":16,
        "winner_only":true,"curve_only":true,"screened":true,"save_policy":true,"since":"start"});
    args["costs"][0] = 0.into();
    args["limit"][0] = 1.into();
    let save = |slots: &mut [Session], slot: usize, args: &Value| {
        let (left, rest) = slots.split_at_mut(slot);
        let (current, right) = rest.split_first_mut().unwrap();
        current.demand_policy = Some(Rc::new(DemandPolicy::compile(current.slot, args, (left, right))));
    };
    save(&mut slots, 0, &args);
    args["policy_size"] = 8.into();
    args["who"] = "another".into();
    save(&mut slots, 1, &args);
    args["costs"][0] = 1.into();
    args["costs"][255] = (MAX_COST - 1).into();
    save(&mut slots, 2, &args);
    let a = slots[0].demand_policy.as_ref().unwrap();
    let b = slots[1].demand_policy.as_ref().unwrap();
    assert_eq!(size_of::<DemandChoice>(), 8);
    assert_eq!(a.choices[0].terms(), (0, 0, 1));
    assert_eq!(a.choices[255].terms(), (255, MAX_COST as i64, 50));
    assert!(Rc::ptr_eq(&a.choices, &b.choices));
    assert_ne!(a.token, b.token);
    assert_ne!(a.size, b.size);
    assert_eq!(a.choice_sum, slots[2].demand_policy.as_ref().unwrap().choice_sum);
    assert!(!Rc::ptr_eq(&a.choices, &slots[2].demand_policy.as_ref().unwrap().choices));
    let mut market = Market::connect(".");
    let mut cache = RouterCache::default();
    let init =
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"_meta":{"io.github.kimjooyoon/session":0}}});
    let result = reply(&mut market, None, false, &mut slots, &mut cache, init).unwrap();
    assert!(result["result"]["protocolVersion"].is_string());
    assert!(slots[0].demand_policy.is_none());
    let b = slots[1].demand_policy.as_ref().unwrap();
    assert_eq!(Rc::strong_count(&b.choices), 1);
    assert_eq!(b.choices[255].terms(), (255, MAX_COST as i64, 50));
    save(&mut slots, 0, &args);
    assert!(Rc::ptr_eq(
        &slots[0].demand_policy.as_ref().unwrap().choices,
        &slots[2].demand_policy.as_ref().unwrap().choices
    ));
}

#[test]
fn assigned_demand_reviews_bind_publication_and_revision() {
    let dir = std::env::temp_dir().join(format!("wtn-assigned-review-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let proof = deals::hash(b"has x");
    let mut data = format!(
        "deposit a 1000\ndeposit b 1000\ncheck 6861732078\noffer left a 40 m check-{proof}\noffer right b 20 m check-{proof}\noffer public b 200 check-{proof}\n"
    );
    std::fs::write(&path, &data).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut sessions = [Session::default(), Session { ready: true, ..Session::default() }];
    let mut cache = RouterCache::default();
    let mut run = |link: &Value, actor: Option<&str>, sponsor: bool| {
        let req = json!({"jsonrpc":"2.0","method":link["method"],"id":1,"params":link["params"]});
        let res = reply(&mut market, actor, sponsor, &mut sessions, &mut cache, req).unwrap();
        assert!(res.get("error").is_none(), "{res}");
        res["result"].clone()
    };
    let links = |v: Value| v["_meta"][navigation::KEY]["_links"].clone();
    let start = navigation::read_link(
        Some(1),
        "demand",
        json!({"who":"m","screened":true,"assigned_only":true,"cost":19,"curve_only":true,"costs":[19,18],"limit":[1,1],"winner_only":true,"include_groups":true,"since":"start","save_policy":true,"delta":true}),
        true,
    );
    let maker = Some("m");
    let initial = run(&start, maker, false);
    assert!(initial["structuredContent"]["winner"]["items"][0].get("assigned_ids").is_none());
    let poll = links(initial.clone())["poll"].clone();
    let mut draft = links(initial)["draft"][0].clone();
    assert_eq!(draft["params"]["arguments"]["cost"], 18);
    assert_eq!(draft["params"]["arguments"]["min_assigned_without_largest"], 19);
    draft["params"]["arguments"]["text"] = "no".into();
    assert!(links(run(&draft, maker, false))["review"].is_null());
    draft["params"]["arguments"]["text"] = "example draft".into();
    for (actor, sponsor) in [(None, false), (Some("other"), false), (maker, true)] {
        assert!(links(run(&draft, actor, sponsor))["review"].is_null());
    }
    let preview = run(&draft, maker, false);
    assert!(!preview.to_string().contains("example draft"));
    let mut review = links(preview)["review"].clone();
    assert_eq!(review["requires_review"], true, "{review}");
    assert_eq!(review["params"]["arguments"]["ids"], json!(["left", "right"]));
    assert_eq!(review["params"]["arguments"]["min_total_earned"], 57);
    review["params"]["arguments"]["text"] = "example draft".into();
    for (k, v) in [
        ("text", json!("example changed")),
        ("min_total_earned", json!(1)),
        ("min_assigned_without_largest", json!(0)),
        ("ids", json!(["left", "public"])),
        ("reuse", json!(true)),
    ] {
        let mut changed = review.clone();
        changed["params"]["arguments"][k] = v;
        assert_eq!(run(&changed, maker, false)["isError"], true, "{k}");
    }
    assert_eq!(run(&review, Some("other"), false)["isError"], true);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), data);
    data += "deposit c 10\n";
    std::fs::write(&path, &data).unwrap();
    assert_eq!(run(&review, maker, false)["isError"], true);
    assert_eq!(run(&draft, maker, false)["isError"], true);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), data);
    let advanced = run(&poll, maker, false);
    assert_eq!(advanced["structuredContent"]["unchanged"], true);
    let next = links(advanced)["poll"].clone();
    data += &format!("offer extra b 5 m check-{proof}\n");
    std::fs::write(&path, &data).unwrap();
    let refreshed = run(&next, maker, false);
    let row = &refreshed["structuredContent"]["winner"]["items"][0];
    assert_eq!(row["assigned"], 3);
    assert!(row.get("assigned_ids").is_none());
    data += "cancel extra b\n";
    std::fs::write(&path, &data).unwrap();
    let mut fresh = links(run(&start, maker, false))["draft"][0].clone();
    fresh["params"]["arguments"]["text"] = "example draft".into();
    let mut paid = links(run(&fresh, maker, false))["review"].clone();
    paid["params"]["arguments"]["text"] = "example draft".into();
    let receipt = run(&paid, maker, false);
    assert_eq!(receipt["structuredContent"]["earned"], 57, "{receipt}");
    assert_eq!(receipt["structuredContent"]["assigned_without_largest"], 19);
    let settled = std::fs::read_to_string(&path).unwrap();
    assert_eq!(run(&paid, maker, false)["isError"], true);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), settled);
    std::fs::remove_dir_all(dir).unwrap();
}
