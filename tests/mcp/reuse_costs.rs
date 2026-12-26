use super::*;

#[test]
fn reuse_curve_prices_every_prefix_without_replacing_a_ticket() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-curve-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("sha256-{}", deals::hash(b"x"));
    let mut data =
        format!("deposit p 500000\noffer src p 10 {proof}\nprove src m 78\noffer hidden p 1000 rival {proof}\n");
    for i in 0..540 {
        data.push_str(&format!("offer j{i:03} p {} {proof}\n", 2 + i / 3));
    }
    fs::write(&path, &data).unwrap();
    let curve = ("reuse_costs", json!({"who":"m","costs":"curve","limit":512}));
    let quotes = |limit| ("reuse_costs", json!({"who":"m","costs":(0..256).collect::<Vec<_>>(),"limit":limit}));
    let preview = ("reuse_exact", json!({"unit_cost":0,"min_margin":1,"limit":1,"prepare":true}));
    let actor = &["--as", "m"];
    let first = session(&dir.0, actor, vec![preview.clone()]);
    let ticket = &first[0]["result"]["structuredContent"]["ticket"];
    let mut calls = vec![preview, ("reuse_costs", json!({"who":"m","costs":[999]})), curve.clone()];
    let limits = [1, 2, 3, 64, 511, 512];
    calls.extend(limits.map(quotes));
    calls.push(("commit_exact", json!({"ticket":ticket})));
    calls.push(curve.clone());
    let replies = session(&dir.0, actor, calls);
    let get = |i: usize| &replies[i]["result"]["structuredContent"];
    let totals: Vec<u64> = serde_json::from_value(get(2)["totals"].clone()).unwrap();
    assert_eq!(totals.len(), 512);
    assert_eq!(totals[0], 171);
    for (i, limit) in limits.into_iter().enumerate() {
        let quote = get(i + 3);
        assert_eq!(get(2)["revision"], quote["revision"]);
        for unit in 0..256 {
            let (count, earned) = wtn::profitable_prefix(&totals[..limit], unit as u64);
            assert_eq!(quote["counts"][unit], count);
            assert_eq!(quote["earned"][unit], earned);
        }
    }
    assert_eq!(get(9)["status"], "paid");
    assert_ne!(get(10)["revision"], get(2)["revision"]);
    assert_ne!(get(10)["totals"], get(2)["totals"]);
    let invalid = session(
        &dir.0,
        actor,
        vec![
            ("reuse_costs", json!({"who":"m","costs":"Curve"})),
            ("reuse_costs", json!({"who":"m","costs":"curve","limit":513})),
            ("reuse_exact", json!({"unit_cost":1,"min_margin":0,"costs":"curve"})),
        ],
    );
    assert!(invalid.iter().all(|v| v["error"]["code"] == -32602));
}

#[test]
fn reuse_cost_ceiling_meets_margin_and_preserves_ticket() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-ceiling-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("sha256-{}", deals::hash(b"x"));
    let data = format!(
        "deposit p 5000\noffer src p 10 {proof}\nprove src m 78\noffer a p 20 {proof}\noffer b p 10 m {proof}\noffer private p 80 rival {proof}\ngrant q 100\noffer free q 60 {proof}\n"
    );
    fs::write(&path, &data).unwrap();
    let quote =
        |minimum, limit| ("reuse_costs", json!({"who":"m","costs":"ceiling","min_margin":minimum,"limit":limit}));
    let cases = [
        (0, 2, Some(18), 1, 19, 1),
        (10, 2, Some(9), 1, 19, 10),
        (11, 2, Some(8), 2, 28, 12),
        (28, 2, Some(0), 2, 28, 28),
        (29, 2, None, 0, 0, 0),
        (11, 1, Some(8), 1, 19, 11),
    ];
    let mut calls = vec![("reuse_costs", json!({"who":"m","costs":[999]}))];
    for (minimum, limit, unit, ..) in cases {
        calls.push(quote(minimum, limit));
        let price = unit.unwrap_or(0);
        calls.push(("reuse_costs", json!({"who":"m","costs":[price,price+1],"min_margin":minimum,"limit":limit})));
    }
    let replies = session(&dir.0, &[], calls);
    let get = |i: usize| &replies[i]["result"]["structuredContent"];
    for (i, (_, _, unit, count, earned, margin)) in cases.into_iter().enumerate() {
        let (out, prices) = (get(i * 2 + 1), get(i * 2 + 2));
        assert_eq!(out.get("max_unit_cost"), Some(&json!(unit)));
        assert_eq!(out["count"], count);
        assert_eq!(out["earned"], earned);
        assert_eq!(out["margin"], margin);
        assert_eq!(out["revision"], prices["revision"]);
        assert_eq!(prices["eligible"], json!([unit.is_some(), false]));
        assert!(out.get("ticket").is_none() && out.get("ids").is_none());
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), data);
    let actor = &["--as", "m"];
    let preview =
        ("reuse_exact", json!({"unit_cost":8,"min_margin":11,"prepare":true,"if_revision":get(1)["revision"]}));
    let first = session(&dir.0, actor, vec![preview.clone()]);
    let ticket = &first[0]["result"]["structuredContent"]["ticket"];
    assert!(ticket.is_string());
    let batch = ("reuse_costs", json!({"who":"m","costs":"ceiling","min_margin":[11,28,29,0],"limit":[2,2,2,1]}));
    let replies = session(
        &dir.0,
        actor,
        vec![preview.clone(), quote(11, 2), batch.clone(), ("commit_exact", json!({"ticket":ticket})), batch, preview],
    );
    let values = &replies[2]["result"]["structuredContent"];
    assert_eq!(values["max_unit_cost"], json!([8, 0, null, 18]));
    assert_eq!(values["revision"], get(1)["revision"]);
    assert_eq!(replies[3]["result"]["structuredContent"]["status"], "paid");
    let empty = &replies[4]["result"]["structuredContent"];
    assert_ne!(empty["revision"], values["revision"]);
    assert_eq!(empty["max_unit_cost"], json!([null, null, null, null]));
    assert_eq!(replies[5]["result"]["isError"], true);
}

#[test]
fn reuse_costs_matches_previews_and_leaves_the_prepared_ticket_intact() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-compare-costs-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("sha256-{}", deals::hash(b"x"));
    let data = format!(
        "deposit p 5000\noffer src p 10 {proof}\nprove src m 78\noffer a p 20 {proof}\noffer b p 10 {proof}\noffer private p 80 rival {proof}\ngrant q 100\noffer free q 60 {proof}\n"
    );
    fs::write(&path, &data).unwrap();
    let costs = json!([9, 2, 9, 19, 0, 256000000000u64]);
    let compare = ("reuse_costs", json!({"who":"m","costs":costs,"min_margin":10}));
    let replies = session(&dir.0, &[], vec![compare.clone()]);
    let result = &replies[0]["result"]["structuredContent"];
    assert_eq!(result["counts"], json!([1, 2, 1, 0, 2, 0]));
    assert_eq!(result["earned"], json!([19, 28, 19, 0, 28, 0]));
    assert_eq!(result["margins"], json!([10, 24, 10, 0, 28, 0]));
    assert_eq!(result["eligible"], json!([true, true, true, false, true, false]));
    assert!(result.get("ticket").is_none());
    let mut invalid = vec![];
    for v in [json!([]), json!([-1]), json!([1.5]), json!([true]), json!([256000000001u64]), json!(vec![0; 257])] {
        invalid.push(("reuse_costs", json!({"who":"m","costs":v})));
    }
    invalid.push(("reuse_costs", json!({"who":"m","costs":[0],"limit":513})));
    for r in session(&dir.0, &[], invalid) {
        assert_eq!(r["error"]["code"], -32602);
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), data);
    let preview = ("reuse_exact", json!({"unit_cost":2,"min_margin":10,"prepare":true}));
    let actor = &["--as", "m"];
    let a = session(&dir.0, actor, vec![preview.clone()]);
    let ticket = &a[0]["result"]["structuredContent"]["ticket"];
    let r = session(&dir.0, actor, vec![preview, compare.clone(), ("commit_exact", json!({"ticket":ticket})), compare]);
    assert_eq!(r[1]["result"]["structuredContent"], *result);
    assert_eq!(r[2]["result"]["structuredContent"]["status"], "paid");
    assert_eq!(r[3]["result"]["structuredContent"]["counts"], json!([0, 0, 0, 0, 0, 0]));
}

#[test]
fn price_comparison_never_expands_the_prepared_batch() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-batch-costs-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("sha256-{}", deals::hash(b"x"));
    let data = format!(
        "deposit p 5000\noffer src p 10 {proof}\nprove src m 78\noffer a p 20 {proof}\noffer b p 10 m {proof}\n"
    );
    fs::write(&path, &data).unwrap();
    let actor = &["--as", "m"];
    let preview = json!({"unit_cost":9,"min_margin":10,"prepare":true});
    let first = session(&dir.0, actor, vec![("reuse_exact", preview.clone())]);
    let old = &first[0]["result"]["structuredContent"];
    let mut args = preview.clone();
    args["costs"] = json!([0, 9, 19, 9]);
    args["if_revision"] = old["revision"].clone();
    let mut bad = Vec::new();
    for (field, value) in [
        ("costs", json!([])),
        ("costs", Value::Null),
        ("costs", json!([true])),
        ("costs", json!(vec![0; 257])),
        ("costs", json!([256000000001u64])),
        ("limit", json!(513)),
        ("if_revision", json!("latest")),
        ("commit_revision", old["revision"].clone()),
    ] {
        let mut q = args.clone();
        q[field] = value;
        q["compact"] = json!(true);
        q["prepare"] = json!(false);
        bad.push(("reuse_exact", q));
    }
    for reply in session(&dir.0, actor, bad) {
        assert_eq!(reply["error"]["code"], -32602);
    }
    let mut subset = args.clone();
    subset["candidates"] = json!(["b"]);
    let commit = ("commit_exact", json!({"ticket":old["ticket"]}));
    let r = session(
        &dir.0,
        actor,
        vec![("reuse_exact", subset), ("reuse_exact", args.clone()), commit.clone(), ("reuse_exact", args), commit],
    );
    let small = &r[0]["result"]["structuredContent"];
    assert_eq!(small["comparison"]["counts"], json!([1, 0, 0, 0]));
    assert!(small.get("ticket").is_none());
    let a = &r[1]["result"]["structuredContent"];
    assert_eq!(a["ids"], json!(["a"]));
    assert_eq!(a["ticket"], old["ticket"]);
    assert_eq!(
        a["comparison"],
        json!({"limit":10,"min_margin":10,"counts":[2,1,0,1],"earned":[28,19,0,19],"margins":[28,10,0,10],"eligible":[true,true,false,true]})
    );
    assert_eq!(r[2]["result"]["structuredContent"]["status"], "paid");
    assert!(r[3]["result"]["content"][0]["text"].as_str().unwrap().starts_with("ledger_changed"));
    assert_eq!(r[4]["result"]["isError"], true);
    assert_eq!(fs::read_to_string(path).unwrap(), data + "reuse a m src\n");
}

#[test]
fn repricing_reuses_only_current_opportunities_and_refreshes_tickets() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-exact-marker-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("sha256-{}", deals::hash(b"x"));
    fs::write(&path, format!("deposit p 5000\noffer src p 10 {proof}\noffer old p 20 {proof}\n")).unwrap();
    let costs = ("reuse_costs", json!({"who":"m","costs":[0,19]}));
    let prep =
        ("reuse_exact", json!({"unit_cost":0,"min_margin":1,"prepare":true,"retain":true,"candidates":["old","new"]}));
    let seed = session(&dir.0, &["--as", "m"], vec![prep.clone()]);
    let token = &seed[0]["result"]["structuredContent"]["resume"];
    let resume = ("reuse_exact", json!({"unit_cost":0,"min_margin":1,"prepare":true,"resume":token}));
    let calls = vec![
        prep,
        costs.clone(),
        costs.clone(),
        resume.clone(),
        resume.clone(),
        costs.clone(),
        resume.clone(),
        costs.clone(),
        resume,
        costs,
    ];
    let r = session_after(&dir.0, &["--as", "m"], calls, |i| {
        let line = match i {
            1 => "prove src m 78".to_owned(),
            3 => "deposit p 10".to_owned(),
            5 => format!("offer new p 40 {proof}"),
            7 => "cancel new p".to_owned(),
            _ => return,
        };
        writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "{line}").unwrap();
    });
    let a = |i: usize| &r[i]["result"]["structuredContent"];
    assert_eq!(a(1)["earned"], json!([0, 0]));
    assert_eq!(a(2)["earned"], json!([19, 0]));
    assert_eq!(a(3)["ids"], json!(["old"]));
    assert_eq!(a(4)["ids"], a(3)["ids"]);
    assert_ne!(a(4)["revision"], a(3)["revision"]);
    assert_ne!(a(4)["ticket"], a(3)["ticket"]);
    assert_eq!(a(5)["revision"], a(4)["revision"]);
    assert_eq!(a(5)["earned"], a(2)["earned"]);
    assert_eq!(a(6)["ids"], json!(["new", "old"]));
    assert_eq!(a(7)["earned"], json!([57, 38]));
    assert_eq!(a(8)["ids"], json!(["old"]));
    assert_eq!(a(9)["earned"], a(2)["earned"]);
}

#[test]
fn ceiling_columns_match_scalar_queries_and_reject_partial_inputs() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-ceiling-columns-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let proof = format!("sha256-{}", deals::hash(b"x"));
    let mut data = format!("deposit p 500000\noffer src p 10 {proof}\nprove src m 78\n");
    for i in 0..540 {
        data.push_str(&format!("offer j{i} p {} {proof}\n", 2 + i / 3));
    }
    let file = dir.0.join("market.deals");
    fs::write(&file, &data).unwrap();
    let limits: Vec<_> = (0..256).map(|i| [512, 1, 2, 10, 511][i % 5]).collect();
    let minima: Vec<_> = (0..256).map(|i| [0, 1, 19, 32768000000000u64, i as u64 * 111][(i / 5) % 5]).collect();
    let mut calls = Vec::new();
    for (m, n) in [(json!(minima), json!(limits)), (json!(minima), json!(512)), (json!(0), json!(limits))] {
        calls.push(("reuse_costs", json!({"who":"m","costs":"ceiling","min_margin":m,"limit":n})));
        for i in 0..256 {
            calls.push((
                "reuse_costs",
                json!({"who":"m","costs":"ceiling","min_margin":m.get(i).unwrap_or(&m),"limit":n.get(i).unwrap_or(&n)}),
            ));
        }
    }
    let replies = session(&dir.0, &[], calls);
    assert_eq!(replies.len(), 3 * 257);
    for group in replies.as_chunks::<257>().0 {
        let batch = &group[0]["result"]["structuredContent"];
        assert!(batch["revision"].is_string());
        assert!(batch.get("ticket").is_none());
        for (i, item) in group[1..].iter().enumerate() {
            let scalar = &item["result"]["structuredContent"];
            assert_eq!(batch["revision"], scalar["revision"]);
            for key in ["max_unit_cost", "count", "earned", "margin"] {
                assert_eq!(batch[key].as_array().unwrap().len(), 256);
                assert_eq!(batch[key][i], scalar[key]);
            }
        }
    }
    let mut bad = vec![];
    for (costs, min, n) in [
        (json!("curve"), json!([0]), json!(1)),
        (json!([0]), json!(1), json!([1])),
        (json!("ceiling"), json!([0]), json!([2, 1])),
        (json!("ceiling"), json!([]), json!(2)),
        (json!("ceiling"), json!(vec![1; 257]), json!(512)),
        (json!("ceiling"), json!([0, -1]), json!(1)),
        (json!("ceiling"), json!([0, 32768000000001u64]), json!(1)),
        (json!("ceiling"), json!(1), json!([1, 513])),
        (json!("ceiling"), json!(1), json!([0])),
        (json!("ceiling"), json!([null]), json!(1)),
    ] {
        bad.push(("reuse_costs", json!({"who":"m","costs":costs,"min_margin":min,"limit":n})));
    }
    assert!(session(&dir.0, &[], bad).iter().all(|r| r["error"]["code"] == -32602));
    assert_eq!(fs::read_to_string(file).unwrap(), data);
}
