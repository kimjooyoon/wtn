use super::*;

#[test]
fn group_ticket_binds_each_preparation_and_preserves_review_order() {
    let dir = std::env::temp_dir().join(format!("wtn-one-ticket-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let h = format!("sha256-{}", deals::hash(b"x"));
    let text = format!(
        "deposit p 500\noffer src p 10 {h}\nprove src m 78\noffer a p 20 {h}\noffer b p 25 {h}\noffer c p 30 {h}\noffer d p 40 {h}\n"
    );
    std::fs::write(&path, &text).unwrap();
    let mut m = Market::connect(dir.to_str().unwrap());
    let mut sessions: [Session; 4] =
        std::array::from_fn(|i| Session { ready: true, slot: Some(i as u8), ..Session::default() });
    let mut ask = |name: &str, args: Value| {
        let request = json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":name,"arguments":args,"_meta":{"io.github.kimjooyoon/session":3}}});
        reply(&mut m, Some("m"), false, &mut sessions, &mut RouterCache::default(), request).unwrap()
    };
    let plan = |slot: usize, id: &str| json!({"slot":slot,"candidates":[id],"unit_cost":slot+1,"min_margin":1});
    let group = |a: Value, b: Value| json!({"plans":[a,b],"group_ticket":true});
    let first = group(plan(2, "a"), plan(0, "b"));
    let second = group(plan(1, "c"), plan(3, "d"));
    let key = |v: Value| {
        let k = v["result"]["structuredContent"]["group_ticket"].clone();
        assert_eq!(k.as_str().unwrap().len(), 64);
        k
    };
    let commit = |k: &Value| json!({"tickets":k,"compact":true});
    let old = key(ask("prepare_group", first.clone()));
    let unrelated = key(ask("prepare_group", second));
    let partial = key(ask("prepare_group", group(plan(0, "b"), plan(1, "c"))));
    for expired in [&old, &unrelated] {
        assert_eq!(ask("commit_group", commit(expired))["result"]["isError"], true);
    }
    let current = key(ask("prepare_group", first));
    assert_ne!(current, old);
    for expired in [&old, &partial] {
        assert_eq!(ask("commit_group", commit(expired))["result"]["isError"], true);
    }
    assert_eq!(ask("commit_group", commit(&json!("short")))["error"]["code"], -32602);
    let other = key(ask("prepare_group", group(plan(1, "c"), plan(3, "d"))));
    assert_eq!(ask("prepare_group", group(plan(2, "a"), plan(1, "a")))["result"]["isError"], true);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    let r = ask("commit_group", commit(&current));
    let rows = &r["result"]["structuredContent"]["rows"];
    assert_eq!(rows[0][8], 2);
    assert_eq!(rows[1][8], 0);
    for expired in [&current, &other] {
        assert_eq!(ask("commit_group", commit(expired))["result"]["isError"], true);
    }
    assert_eq!(std::fs::read_to_string(&path).unwrap(), format!("{text}reuse a m src\nreuse b m src\n"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn compact_group_rows_follow_ticket_order_and_match_full_receipts() {
    let run = |compact: bool| {
        let dir = std::env::temp_dir().join(format!("wtn-group-rows-{}-{compact}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("market.deals");
        let h = format!("sha256-{}", deals::hash(b"x"));
        let text = format!(
            "deposit p 500\noffer src p 10 {h}\nprove src m 78\nday\noffer a p 20 {h}\noffer b p 25 {h}\noffer c p 30 {h}\n"
        );
        std::fs::write(&path, &text).unwrap();
        let mut m = Market::connect(dir.to_str().unwrap());
        let mut sessions: [Session; 2] =
            std::array::from_fn(|i| Session { ready: true, slot: Some(i as u8), ..Session::default() });
        let mut ask = |name: &str, args: Value| {
            let request = json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":name,"arguments":args,"_meta":{"io.github.kimjooyoon/session":0}}});
            reply(&mut m, Some("m"), false, &mut sessions, &mut RouterCache::default(), request).unwrap()
        };
        let plans = json!({"plans":[{"slot":0,"candidates":["a","b"],"unit_cost":1,"min_margin":1},{"slot":1,"candidates":["c"],"unit_cost":3,"min_margin":1}]});
        let prepared = ask("prepare_group", plans);
        let items = &prepared["result"]["structuredContent"]["results"];
        let tickets = json!([items[1]["ticket"], items[0]["ticket"]]);
        assert_eq!(ask("commit_group", json!({"tickets":tickets,"compact":"yes"}))["error"]["code"], -32602);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        let args = json!({"tickets":tickets,"compact":compact});
        let mut paid = ask("commit_group", args.clone());
        let ledger = std::fs::read_to_string(&path).unwrap();
        assert_eq!(ledger.matches("reuse ").count(), 3);
        assert_eq!(ask("commit_group", args)["result"]["isError"], true);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), ledger);
        std::fs::remove_dir_all(dir).unwrap();
        (paid["result"]["structuredContent"].take(), ledger)
    };
    let (full, ledger) = run(false);
    let (small, other) = run(true);
    assert_eq!(ledger, other);
    assert_eq!(small["status"], "paid");
    assert_eq!(small["next_revision"], full["next_revision"]);
    assert!(small.get("results").is_none());
    assert_eq!(small["columns"], json!(["gross", "fee", "net", "free", "earned", "cost", "margin", "count", "slot"]));
    assert_eq!(small["rows"].as_array().unwrap().len(), 2);
    for i in 0..2 {
        let row = &small["rows"][i];
        let item = &full["results"][i];
        assert_eq!(row[8], 1 - i);
        assert_eq!(row[8], item["slot"]);
        let earnings = &item["earnings"];
        assert_eq!(earnings["counts"]["paid"], row[7]);
        for field in ["who", "day"] {
            assert_eq!(small[field], earnings[field]);
        }
        for (j, key) in small["columns"].as_array().unwrap()[..8].iter().enumerate() {
            assert_eq!(row[j], earnings[key.as_str().unwrap()]);
        }
    }
}

#[test]
fn commit_group_requires_delegation_one_revision_and_disjoint_reviewed_jobs() {
    let dir = std::env::temp_dir().join(format!("wtn-group-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let h = format!("sha256-{}", deals::hash(b"x"));
    let text = format!(
        "deposit p 500\noffer src p 10 {h}\nprove src m 78\noffer a p 20 {h}\noffer b p 25 {h}\noffer c p 30 {h}\noffer d p 40 {h}\n"
    );
    std::fs::write(&path, &text).unwrap();
    let mut m = Market::connect(dir.to_str().unwrap());
    let mut sessions: [Session; 3] =
        std::array::from_fn(|i| Session { ready: true, slot: Some(i as u8), ..Session::default() });
    let mut ask = |slot: usize, name: &str, args: Value| {
        let request = json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":name,"arguments":args,"_meta":{"io.github.kimjooyoon/session":slot}}});
        reply(&mut m, Some("m"), false, &mut sessions, &mut RouterCache::default(), request).unwrap()
    };
    let preview = |id: &str, cost: usize, groupable: bool| json!({"prepare":true,"candidates":[id],"unit_cost":cost,"min_margin":1,"groupable":groupable});
    let ticket = |r: Value| {
        assert!(r["result"]["structuredContent"]["ticket"].is_string(), "{r}");
        r["result"]["structuredContent"]["ticket"].clone()
    };
    let group = |a: &Value, b: &Value| json!({"tickets":[a,b]});
    let private = ticket(ask(0, "reuse_exact", preview("a", 1, false)));
    let b = ticket(ask(1, "reuse_exact", preview("b", 2, true)));
    assert_eq!(ask(2, "commit_group", group(&private, &b))["result"]["isError"], true);
    let a = ticket(ask(0, "reuse_exact", preview("a", 1, true)));
    assert_ne!(a, private);
    assert_eq!(ask(2, "commit_group", group(&a, &a))["error"]["code"], -32602);
    let overlap = ticket(ask(2, "reuse_exact", preview("a", 3, true)));
    assert_eq!(ask(2, "commit_group", group(&a, &overlap))["result"]["isError"], true);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    let paid = ask(2, "commit_group", group(&b, &a));
    let receipt = &paid["result"]["structuredContent"];
    assert_eq!(receipt["status"], "paid", "{paid}");
    for (i, (slot, t)) in [(1, &b), (0, &a)].into_iter().enumerate() {
        let item = &receipt["results"][i];
        assert_eq!(item["slot"], slot);
        assert_eq!(&item["ticket"], t);
        assert_eq!(item["earnings"]["cost"], slot + 1);
        assert_eq!(item["earnings"]["counts"]["paid"], 1);
        assert_eq!(item["earnings"]["revision"], receipt["next_revision"]);
    }
    assert_eq!(ask(2, "commit_group", group(&b, &a))["result"]["isError"], true);
    assert_eq!(ask(0, "commit_exact", json!({"ticket":a}))["result"]["isError"], true);
    let c = ticket(ask(0, "reuse_exact", preview("c", 3, true)));
    assert_eq!(ask(1, "commit_group", group(&c, &overlap))["result"]["isError"], true);
    let d = ticket(ask(1, "reuse_exact", preview("d", 4, true)));
    let expected = format!("{text}reuse b m src\nreuse a m src\ndeposit p 1\n");
    std::fs::write(&path, &expected).unwrap();
    assert_eq!(ask(1, "commit_group", group(&c, &d))["result"]["isError"], true);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn prepare_group_matches_individual_reviews_and_only_replaces_complete_groups() {
    let dir = std::env::temp_dir().join(format!("wtn-prepare-group-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let h = format!("sha256-{}", deals::hash(b"x"));
    let text = format!(
        "deposit p 500\noffer src p 10 {h}\nprove src m 78\noffer a p 20 {h}\noffer b1 p 25 {h}\noffer b2 p 30 {h}\noffer c p 40 {h}\n"
    );
    std::fs::write(&path, &text).unwrap();
    let mut m = Market::connect(dir.to_str().unwrap());
    let mut sessions: [Session; 3] =
        std::array::from_fn(|i| Session { ready: true, slot: Some(i as u8), ..Session::default() });
    let mut ask = |slot: usize, tool: &str, args: Value| {
        let request = json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":tool,"arguments":args,"_meta":{"io.github.kimjooyoon/session":slot}}});
        reply(&mut m, Some("m"), false, &mut sessions, &mut RouterCache::default(), request).unwrap()
    };
    let a = json!({"slot":1,"candidates":["a"],"unit_cost":1,"min_margin":1});
    let b = json!({"slot":0,"candidates":{"prefix":"b","first":"1","count":2},"unit_cost":3,"min_margin":2});
    let mut expected = vec![];
    for item in [&a, &b] {
        let mut args = item.clone();
        let slot = args.as_object_mut().unwrap().remove("slot").unwrap();
        for flag in ["groupable", "packed", "prepare"] {
            args[flag] = json!(true);
        }
        let mut result =
            ask(slot.as_u64().unwrap() as usize, "reuse_exact", args)["result"]["structuredContent"].take();
        result["slot"] = slot;
        expected.push(result);
    }
    let plans = json!({"plans":[a,b],"if_revision":expected[0]["revision"]});
    let r = ask(2, "prepare_group", plans.clone());
    assert_eq!(r["result"]["structuredContent"]["results"], json!(expected), "{r}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    let mut small = plans.clone();
    small["compact"] = json!("true");
    assert_eq!(ask(2, "prepare_group", small.clone())["error"]["code"], -32602);
    small["compact"] = true.into();
    let packed = ask(2, "prepare_group", small);
    let content = &packed["result"]["structuredContent"];
    assert!(content.get("results").is_none());
    let columns = content["columns"].as_array().unwrap();
    let rows = content["rows"].as_array().unwrap();
    assert_eq!(rows.len(), expected.len());
    for (row, full) in rows.iter().zip(&expected) {
        let mut item = json!({});
        for key in ["status", "eligible", "who", "day", "revision"] {
            item[key] = content[key].clone();
        }
        assert_eq!(row.as_array().unwrap().len(), columns.len());
        for (key, value) in columns.iter().zip(row.as_array().unwrap()) {
            if !value.is_null() {
                item[key.as_str().unwrap()] = value.clone();
            }
        }
        assert_eq!(&item, full);
    }
    let mut other = a.clone();
    other["candidates"] = json!(["c"]);
    for last in [
        a.clone(),
        json!({"slot":0,"candidates":["c"],"unit_cost":1,"min_margin":1}),
        json!({"slot":0,"candidates":["missing"],"unit_cost":1,"min_margin":1}),
    ] {
        assert_eq!(ask(2, "prepare_group", json!({"plans":[other,last]}))["result"]["isError"], true);
    }
    for invalid in
        [json!([]), json!({"plans":[a]}), json!({"plans":[a,{}]}), json!({"plans":[a,b],"commit_revision":"bad"})]
    {
        assert_eq!(ask(2, "prepare_group", invalid)["error"]["code"], -32602);
    }
    let tickets: Vec<_> = expected.iter().map(|r| r["ticket"].clone()).collect();
    let paid = ask(2, "commit_group", json!({"tickets":tickets}));
    assert_eq!(paid["result"]["structuredContent"]["status"], "paid", "{paid}");
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        format!("{text}reuse a m src\nreuse b2 m src\nreuse b1 m src\n")
    );
    assert_eq!(ask(2, "prepare_group", plans)["result"]["isError"], true);
    std::fs::remove_dir_all(dir).unwrap();
}
