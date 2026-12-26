use super::*;

#[test]
fn demand_charges_once_across_pages_and_refreshes_after_cancellation() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-demand-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = deals::hash(b"has x");
    let mut data = "check 6861732078\n".to_string();
    for n in 0..257 {
        data += &format!("deposit p{n} 10\noffer j{n} p{n} 10 check-{proof}\n");
    }
    for (orders, margin) in [(257, 313), (256, 304)] {
        fs::write(&path, &data).unwrap();
        let reply = session(&dir.0, &[], vec![("demand", json!({"who":"maker","cost":2000}))]);
        let g = &reply[0]["result"]["structuredContent"]["items"][0];
        assert_eq!(g["open"], orders);
        assert_eq!(g["paying_accounts"], orders);
        assert_eq!(g["margin"], margin);
        assert_eq!(g["margin_without_largest_payer"], margin - 9);
        assert_eq!(fs::read_to_string(&path).unwrap(), data);
        data += "cancel j0 p0\n";
    }
}

#[test]
fn demand_rejects_excess_keys_instead_of_ranking_a_partial_scan() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-diverse-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let mut data = "deposit p 200000\n".to_string();
    for n in 0..16000 {
        let rule = format!("has x{n}");
        let hex = rule.as_bytes().iter().map(|b| format!("{b:02x}")).collect::<String>();
        data += &format!("check {hex}\noffer j{n} p 10 check-{}\n", deals::hash(rule.as_bytes()));
    }
    fs::write(dir.0.join("market.deals"), data).unwrap();
    let result = session(
        &dir.0,
        &[],
        vec![
            ("demand", json!({"who":"maker","cost":1,"limit":1})),
            ("plan_work", json!({"who":"maker","cost":1,"scan":2})),
        ],
    );
    assert_eq!(result[0]["result"]["isError"], true);
    assert!(result[0]["result"]["content"][0]["text"].as_str().unwrap().contains("plan_work"));
    assert_eq!(result[1]["result"]["structuredContent"]["scanned"], 2);
}

#[test]
fn demand_payer_order_matches_sparse_planning_for_mixed_funding() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-payer-order-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("check-{}", deals::hash(b"has x"));
    let other = format!("check-{}", deals::hash(b"has y"));
    let mut data = "check 6861732078\ncheck 6861732079\n".to_string();
    for i in 0..64 {
        data += &format!(
            "grant p{i} 10\noffer a{i} p{i} 10 maker {proof}\ndeposit p{i} 90\noffer b{i} p{i} 10 {other}\noffer c{i} p{i} 10 {proof}\noffer d{i} p{i} 20 {proof}\n"
        );
    }
    let query = |market: &str| {
        fs::write(&path, market).unwrap();
        session(&dir.0, &[], vec![("demand", json!({"who":"maker","cost":100}))])[0]["result"]["structuredContent"]
            .clone()
    };
    let dense = query(&data);
    let g = &dense["items"][0];
    assert_eq!(g["payers"], 64);
    assert_eq!(g["paying_accounts"], 64);
    assert_eq!(g["assigned_margin"], -100);
    assert_eq!(g["margin"], 64 * 28 - 100);
    assert_eq!(g["margin_without_largest_payer"], 63 * 28 - 100);
    for i in 0..64 {
        data += &format!("offer z{i} p{i} 10 other {proof}\noffer j{i} p{i} 10\n");
    }
    assert_eq!(query(&data), dense);
}

#[test]
fn demand_screens_before_limiting_and_ranks_by_the_weaker_margin() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-screen-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let mut data = String::from("deposit a 100000\ndeposit b 100000\ngrant pool 1000\n");
    for i in 0..56 {
        let rule = format!("starts report{i}");
        let hex = rule.as_bytes().iter().map(|b| format!("{b:02x}")).collect::<String>();
        let proof = format!("check-{}", deals::hash(rule.as_bytes()));
        data += &format!("check {hex}\n");
        let orders: &[&str] = match i {
            50 => &["a 100 maker", "b 40 maker"],
            51 => &["a 50 maker", "b 50 maker"],
            52 => &["a 300 maker", "pool 200 maker"],
            53 => &["a 90", "b 90"],
            54 => &["a 200 maker", "b 20 maker"],
            55 => &["a 20 maker", "a 80", "b 90"],
            _ => &["a 500 maker"],
        };
        for (j, order) in orders.iter().enumerate() {
            data += &format!("offer j{i}-{j} {order} {proof}\n");
        }
    }
    fs::write(&path, &data).unwrap();
    let args = json!({"who":"maker","cost":19,"limit":50});
    let mut off = args.clone();
    off["screened"] = json!(false);
    let query = |cost, limit| ("demand", json!({"who":"maker","cost":cost,"limit":limit,"screened":true}));
    let replies = session(
        &dir.0,
        &[],
        vec![
            ("demand", args),
            ("demand", off),
            query(19, 1),
            query(19, 50),
            query(47, 1),
            ("demand", json!({"who":"maker","cost":19,"screened":1})),
        ],
    );
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(0), page(1));
    assert!(page(0)["items"].as_array().unwrap().iter().all(|v| v["paying_accounts"] == 1));
    assert_eq!(page(2)["groups"], 56);
    assert_eq!(page(2)["matched"], 2);
    assert_eq!(page(2)["items"].as_array().unwrap().len(), 1);
    assert_eq!(page(2)["items"][0]["rules"], "starts report51");
    assert_eq!(page(3)["items"][1]["rules"], "starts report50");
    assert_eq!(page(4)["matched"], 0);
    assert_eq!(page(4)["items"], json!([]));
    assert_eq!(replies[5]["error"]["code"], -32602);
    assert_eq!(fs::read_to_string(path).unwrap(), data);
}

#[test]
fn screened_costs_count_beyond_the_page_at_one_ledger_state() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-price-screen-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let mut data = String::from("deposit a 100000\ndeposit b 100000\n");
    for i in 0..650 {
        let rule = format!("starts draft{i}");
        let hex = rule.as_bytes().iter().map(|b| format!("{b:02x}")).collect::<String>();
        let proof = format!("check-{}", deals::hash(rule.as_bytes()));
        data += &format!("check {hex}\noffer x{i} a 20 m {proof}\noffer y{i} b 20 m {proof}\n");
    }
    fs::write(&path, &data).unwrap();
    let args = json!({"who":"m","cost":19,"screened":true,"costs":[19,18,0,18,256000000000u64],"limit":1});
    let mut calls = vec![("demand", args.clone()), ("demand", args.clone())];
    let mut full = args.clone();
    full["cost"] = json!(0);
    full["costs"] = json!(vec![18; 256]);
    calls.push(("demand", full));
    calls.push(("demand", json!({"who":"m","cost":0,"costs":[1]})));
    for bad in [json!([]), json!([true]), Value::Null, json!([-1]), json!([256000000001u64]), json!(vec![0; 257])] {
        let mut invalid = args.clone();
        invalid["costs"] = bad;
        calls.push(("demand", invalid));
    }
    let replies = session_after(&dir.0, &[], calls, |id| {
        if id == 0 {
            data.push_str("cancel y0 b\n");
            writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "cancel y0 b").unwrap();
        }
    });
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(0)["items"], json!([]));
    assert_eq!(page(0)["matched"], 0);
    assert_eq!(page(0)["matched_by_cost"], json!([0, 650, 650, 650, 0]));
    assert_eq!(page(1)["matched_by_cost"], json!([0, 649, 649, 649, 0]));
    assert_eq!(page(2)["matched_by_cost"], json!(vec![649; 256]));
    assert_eq!(page(2)["items"].as_array().unwrap().len(), 1);
    for r in &replies[3..] {
        assert_eq!(r["error"]["code"], -32602);
    }
    assert_eq!(fs::read_to_string(path).unwrap(), data);
}

#[test]
fn wide_demand_merges_ties_counts_and_order_ids_across_partitions() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-wide-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let mut data = String::from("deposit a 1000000\ndeposit b 1000000\ndeposit maker 1000\n");
    let mut proofs = Vec::new();
    for i in 0..4096 {
        let rule = format!("starts report{i}");
        let hex = rule.as_bytes().iter().map(|b| format!("{b:02x}")).collect::<String>();
        let proof = format!("check-{}", deals::hash(rule.as_bytes()));
        data += &format!("check {hex}\noffer a{i} a 20 maker {proof}\noffer b{i} b 20 maker {proof}\n");
        proofs.push((proof, i));
    }
    proofs.sort();
    data += &format!("offer own maker 100 {}\n", proofs[0].0);
    fs::write(dir.0.join("market.deals"), data).unwrap();
    let args = json!({"who":"maker","cost":0,"screened":true,"limit":50,"include_ids":true,"costs":[0,100,0]});
    let replies = session(
        &dir.0,
        &[],
        vec![
            ("demand", args),
            ("demand", json!({"who":"maker","cost":100,"screened":true})),
            ("demand", json!({"who":"maker","cost":100,"limit":1})),
            ("demand", json!({"who":"maker","cost":0,"screened":true,"limit":50,"curve_only":true,"costs":[0,100,0]})),
        ],
    );
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert!(!page(0).is_null(), "{}", replies[0]);
    assert_eq!(page(0)["scanned"], 8193);
    assert_eq!(page(0)["skipped"], 1);
    assert_eq!(page(0)["groups"], 4096);
    assert_eq!(page(0)["matched_by_cost"], json!([4096, 0, 4096]));
    assert_eq!(page(3)["matched_by_cost"], page(0)["matched_by_cost"]);
    assert_eq!(page(3)["margin_by_cost"], json!([950, 0, 950]));
    let items = page(0)["items"].as_array().unwrap();
    assert_eq!(items.len(), 50);
    for (item, (proof, i)) in items.iter().zip(&proofs) {
        assert_eq!(item["proof"], *proof);
        assert_eq!(item["assigned_ids"], json!([format!("a{i}"), format!("b{i}")]));
        assert_eq!(item["paying_accounts"], 2);
    }
    assert_eq!(page(1)["items"], json!([]));
    assert_eq!(page(2)["items"][0]["proof"], proofs[0].0);
}

#[test]
fn assigned_screen_excludes_public_rewards_before_dropping_the_largest_payer() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-assigned-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let p = |rule: &str| format!("check-{}", deals::hash(rule.as_bytes()));
    let (x, y, z) = (p("has x"), p("has y"), p("has z"));
    fs::write(dir.0.join("market.deals"), format!(
        "deposit a 10000\ndeposit b 10000\ncheck 6861732078\ncheck 6861732079\ncheck 686173207a\noffer one a 200 maker {x}\noffer public b 200 {x}\noffer left a 40 maker {y}\noffer right b 20 maker {y}\noffer other b 900 {y}\noffer empty a 40 {z}\n"
    )).unwrap();
    let both = json!({"who":"maker","cost":18,"limit":1,"screened":true});
    let strict = json!({"who":"maker","cost":18,"costs":[18,19,0,18],"limit":1,"screened":true,"assigned_only":true,"include_ids":true});
    let replies = session(
        &dir.0,
        &[],
        vec![
            ("demand", both.clone()),
            ("demand", strict.clone()),
            ("demand", both),
            ("demand", strict),
            ("demand", json!({"who":"maker","cost":18,"assigned_only":true})),
            ("demand", json!({"who":"maker","cost":18,"assigned_only":1})),
        ],
    );
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(0)["items"][0]["proof"], x);
    assert_eq!(page(0), page(2));
    assert_eq!(page(1), page(3));
    assert_eq!(page(1)["assigned_only"], true);
    assert_eq!(page(1)["groups"], 2);
    assert_eq!(page(1)["matched_by_cost"], json!([1, 0, 1, 1]));
    assert_eq!(page(1)["skipped"], 3);
    let item = &page(1)["items"][0];
    assert_eq!(item["proof"], y);
    assert_eq!(item["margin_without_largest_payer"], 1);
    assert_eq!(item["open_ids"], json!([]));
    assert_eq!(item["assigned_ids"], json!(["left", "right"]));
    assert_eq!(page(4)["items"][0]["proof"], x);
    assert_eq!(replies[5]["error"]["code"], -32602);
}

#[test]
fn demand_curve_matches_limited_screened_pages_at_every_price() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-curve-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let mut data = String::from("deposit a 1000000\ndeposit b 1000000\n");
    for i in 0..650 {
        let rule = format!("has item{i}");
        let hex = rule.bytes().map(|b| format!("{b:02x}")).collect::<String>();
        let proof = format!("check-{}", deals::hash(rule.as_bytes()));
        let maker = if i % 3 == 0 { "" } else { " m" };
        data += &format!(
            "check {hex}\noffer a{i} a {} m {proof}\noffer b{i} b {}{maker} {proof}\n",
            20 + i % 17,
            10 + i % 29
        );
    }
    fs::write(dir.0.join("market.deals"), data).unwrap();
    let costs = [12u64, 0, 35, 12, 256000000000, 9, 20];
    for (assigned, limit) in [(true, 1), (false, 50), (true, 17)] {
        let base = json!({"who":"m","cost":35,"screened":true,"assigned_only":assigned,"limit":limit});
        let mut curve = base.clone();
        curve["curve_only"] = true.into();
        curve["costs"] = json!(costs);
        let mut calls = vec![("demand", curve.clone())];
        for price in costs {
            let mut page = base.clone();
            page["cost"] = price.into();
            calls.push(("demand", page));
        }
        curve["costs"] = json!(vec![0; 256]);
        calls.push(("demand", curve.clone()));
        for (k, v) in [
            ("screened", json!(false)),
            ("include_ids", json!(true)),
            ("curve_only", json!(1)),
            ("costs", json!(vec![0; 257])),
        ] {
            let mut bad = curve.clone();
            bad[k] = v;
            calls.push(("demand", bad));
        }
        curve.as_object_mut().unwrap().remove("costs");
        calls.push(("demand", curve));
        let replies = session(&dir.0, &[], calls);
        let page = |i: usize| &replies[i]["result"]["structuredContent"];
        let result = page(0);
        assert!(result.get("items").is_none());
        assert_eq!(result["limit"], limit);
        assert_eq!(result["matched"], page(3)["matched"]);
        for i in 0..costs.len() {
            let rows = page(i + 1);
            let sum: i64 = rows["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| {
                    r["assigned_margin"].as_i64().unwrap().min(r["margin_without_largest_payer"].as_i64().unwrap())
                })
                .sum();
            assert_eq!(result["matched_by_cost"][i], rows["matched"]);
            assert_eq!(result["margin_by_cost"][i], sum);
        }
        assert_eq!(page(8)["margin_by_cost"], json!(vec![result["margin_by_cost"][1].clone(); 256]));
        for r in &replies[9..] {
            assert_eq!(r["error"]["code"], -32602);
        }
    }
}

#[test]
fn demand_limits_reject_unpaired_and_out_of_range_options() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-limits-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    fs::write(dir.0.join("market.deals"), "").unwrap();
    let mut args =
        json!({"who":"m","screened":true,"curve_only":true,"cost":0,"costs":vec![0;256],"limit":vec![50;256]});
    let mut calls = vec![("demand", args.clone())];
    for bad in
        [json!([]), json!([1]), json!(vec![51; 256]), json!(vec![0; 256]), json!(vec![true; 256]), json!(vec![1; 257])]
    {
        let mut invalid = args.clone();
        invalid["limit"] = bad;
        calls.push(("demand", invalid));
    }
    for size in [json!(0), json!(3), json!(257), json!(true), json!([2])] {
        let mut invalid = args.clone();
        invalid["winner_only"] = true.into();
        invalid["policy_size"] = size;
        calls.push(("demand", invalid));
    }
    let mut invalid = args.clone();
    invalid["policy_size"] = 2.into();
    calls.push(("demand", invalid.clone()));
    invalid["winner_only"] = true.into();
    invalid["include_ids"] = true.into();
    calls.push(("demand", invalid));
    args["curve_only"] = false.into();
    calls.push(("demand", args.clone()));
    args["limit"] = 1.into();
    args["winner_only"] = true.into();
    calls.push(("demand", args));
    let replies = session(&dir.0, &[], calls);
    assert_eq!(replies[0]["result"]["structuredContent"]["margin_by_cost"], json!(vec![0; 256]));
    for r in &replies[1..] {
        assert_eq!(r["error"]["code"], -32602);
    }
}
