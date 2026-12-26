use super::*;

#[test]
fn alternative_drafts_share_one_read_and_preserve_order() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-plans-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let proof = format!("check-{}", deals::hash(b"starts he"));
    let data = format!("deposit p 1000\ncheck 737461727473206865\noffer a p 10 m {proof}\noffer b p 20 {proof}\n");
    let path = dir.0.join("market.deals");
    fs::write(&path, &data).unwrap();
    let a = json!({"ids":["a"],"text":"hello","cost":2,"payer_summary":true});
    let b = json!({"ids":{"scope":"both","proof":proof},"text":"hey","cost":3,"compare_payers":true,"limit":2});
    let single = |mut v: Value| {
        v["who"] = json!("m");
        ("draft_plan", v)
    };
    let batch = |plans: Value| ("draft_plans", json!({"plans":plans,"who":"m","revision":"latest"}));
    let replies = session(
        &dir.0,
        &[],
        vec![
            single(a.clone()),
            single(b.clone()),
            batch(json!([b, a, b])),
            batch(json!(vec![&a; 128])),
            batch(json!([a,{"ids":["a","a"],"text":"hi","cost":2}])),
            ("draft_plans", json!({"plans":[a],"who":"m","revision":"0".repeat(64)})),
            batch(json!([])),
            batch(json!(vec![&a; 129])),
            batch(json!([a,{"who":"x","ids":"a","text":"hello","cost":1}])),
            batch(json!([{"revision":"latest","ids":"a","text":"hello","cost":1}])),
            batch(json!([{"ids":"a","text":"hello","cost":1,"limit":0}])),
        ],
    );
    let read = |i: usize| &replies[i]["result"]["structuredContent"];
    assert!(read(2)["revision"].is_string(), "{replies:?}");
    assert_eq!(read(2)["items"], json!([read(1), read(0), read(1)]));
    assert_eq!(read(3)["items"], json!(vec![read(0); 128]));
    for (i, msg) in [(4, "plans[1]"), (5, "ledger_changed")] {
        assert_eq!(replies[i]["result"]["isError"], true);
        assert!(replies[i].to_string().contains(msg));
        assert!(read(i)["items"].is_null());
    }
    for r in &replies[6..] {
        assert_eq!(r["error"]["code"], -32602);
    }
    assert_eq!(fs::read_to_string(path).unwrap(), data);
}

#[test]
fn best_draft_keeps_the_first_positive_maximum_and_checks_every_plan() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-best-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let proof = format!("check-{}", deals::hash(b"starts he"));
    let data = format!("deposit p 1000\ncheck 737461727473206865\noffer a p 10 m {proof}\noffer b p 20 {proof}\n");
    let path = dir.0.join("market.deals");
    fs::write(&path, &data).unwrap();
    let a = json!({"ids":["a"],"text":"hello","cost":1,"payer_summary":true});
    let b = json!({"ids":{"scope":"both","proof":proof},"text":"hey","cost":3,"compare_payers":true,"limit":2});
    let mut tied = b.clone();
    tied["payer_summary"] = json!(true);
    let mut no = b.clone();
    no["min_total_earned"] = json!(100);
    let mut costly = b.clone();
    costly["cost"] = json!(27);
    let mut zero = a.clone();
    zero["cost"] = json!(9);
    let best = |plans: Value| ("draft_plans", json!({"plans":plans,"who":"m","revision":"latest","best_only":true}));
    let replies = session(
        &dir.0,
        &[],
        vec![
            ("draft_plans", json!({"plans":[a,b,tied],"who":"m","revision":"latest","best_only":false})),
            best(json!([a, b, tied])),
            best(json!([no, costly, a])),
            best(json!([zero,no,{"ids":"a","text":"wrong","cost":10}])),
            best(json!([b,{"ids":["a","a"],"text":"hey","cost":0}])),
            ("draft_plans", json!({"plans":[a],"who":"m","best_only":1})),
            best(json!(vec![&a; 128])),
        ],
    );
    let read = |i: usize| &replies[i]["result"]["structuredContent"];
    let r = read(0);
    assert_eq!(r["items"][1]["margin"], 25);
    for (i, index, source) in [(1, 1, 1), (2, 2, 0), (6, 0, 0)] {
        assert_eq!(*read(i), json!({"index":index,"item":r["items"][source],"revision":r["revision"]}));
    }
    assert_eq!(*read(3), json!({"index":null,"item":null,"revision":r["revision"]}));
    assert!(replies[4]["result"]["isError"] == true && replies[4].to_string().contains("plans[1]"));
    assert_eq!(replies[5]["error"]["code"], -32602);
    assert_eq!(fs::read_to_string(path).unwrap(), data);
}

#[test]
fn shared_draft_sets_match_independent_pages_and_fallback() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-sets-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let proofs = [deals::hash(b"has x"), deals::hash(b"has y")];
    let mut data = String::from("check 6861732078\ncheck 6861732079\n");
    for i in 0..5 {
        data.push_str(&format!("deposit p{i} 1000000\n"));
    }
    for i in 0..900 {
        let payer = i / 200;
        let assigned = if i % 3 == 0 { "m " } else { "" };
        data.push_str(&format!("offer j{i:03} p{payer} {} {assigned}check-{}\n", 100 + i % 7, proofs[i % 2]));
    }
    fs::write(dir.0.join("market.deals"), data).unwrap();
    let mut plans = vec![];
    for count in [800, 801, 901, 200] {
        let ids = json!({"prefix":"j","first":"000","count":count});
        for text in ["xy", "x", "y", "z"] {
            plans.push(json!({"ids":ids,"text":text,"cost":3,"limit":64,"payer_summary":true}));
            plans.push(json!({"ids":ids,"text":text,"cost":1,"limit":12,"max_per_payer":3,"compare_payers":true,"min_assigned_without_largest":1}));
            plans.push(json!({"ids":ids,"text":text,"cost":4,"limit":8,"max_per_payer":1}));
        }
    }
    let mut calls = vec![("draft_plans", json!({"who":"m","plans":plans}))];
    for (index, field, value) in [(0, "limit", json!(65)), (23, "max_per_payer", json!(0)), (47, "limit", json!("1"))] {
        let mut invalid = calls[0].1.clone();
        invalid["plans"][index][field] = value;
        calls.push(("draft_plans", invalid));
    }
    calls.extend(plans.into_iter().map(|mut plan| {
        plan["who"] = json!("m");
        ("draft_plan", plan)
    }));
    let replies = session(&dir.0, &[], calls);
    let items = replies[0]["result"]["structuredContent"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 48);
    assert_eq!(items[0]["eligible"], 800);
    for (reply, path) in replies[1..4].iter().zip(["/plans/0/limit", "/plans/23/max_per_payer", "/plans/47/limit"]) {
        assert_eq!(reply["error"]["code"], -32602);
        assert_eq!(reply["error"]["data"], json!({"path":path,"minimum":1,"maximum":64}));
        assert!(reply["error"]["message"].as_str().unwrap().len() < 100);
    }
    for (item, single) in items.iter().zip(&replies[4..]) {
        assert_eq!(*item, single["result"]["structuredContent"]);
    }
}

#[test]
fn shared_draft_sets_preserve_all_caps_when_new_payers_and_proofs_arrive() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-caps-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let mut data = String::new();
    for i in 0..100 {
        data.push_str(&format!("deposit p{i} 5000000\n"));
    }
    for group in 0..9 {
        let letter = b'a' + group;
        let proof = deals::hash(format!("has {}", char::from(letter)).as_bytes());
        data.push_str(&format!("check 68617320{letter:02x}\n"));
        for j in 0..640 {
            let payer = if j < 512 { j % [1, 3, 9, 64, 96, 17, 4, 2, 10][group as usize] } else { j % 100 };
            let reward = if group == 8 {
                250
            } else if j < 512 {
                200 - j % 5
            } else {
                100
            };
            let assigned = if j % 3 == 0 { "m " } else { "" };
            let id = group as usize * 640 + j;
            data.push_str(&format!("offer j{id:04} p{payer} {reward} {assigned}check-{proof}\n"));
        }
    }
    fs::write(dir.0.join("market.deals"), data).unwrap();
    for (count, text) in [(640, "a"), (5120, "abcdefgh"), (5760, "abcdefghi")] {
        let fixed: Vec<_> = [1, 64, 7, 63, 10]
            .into_iter()
            .flat_map(|limit| {
                [text, "a", "z", "ei"].map(move |draft| {
                    json!({
                        "ids":{"prefix":"j","first":"0000","count":count},"text":draft,"cost":1,
                        "limit":limit,"max_per_payer":3,"payer_summary":true
                    })
                })
            })
            .collect();
        let compare = |plans: Vec<Value>| {
            let mut calls = vec![("draft_plans", json!({"who":"m","plans":plans}))];
            calls.extend(plans.into_iter().map(|mut plan| {
                plan["who"] = json!("m");
                ("draft_plan", plan)
            }));
            let replies = session(&dir.0, &[], calls);
            let items = replies[0]["result"]["structuredContent"]["items"].as_array().unwrap();
            assert_eq!(items.len(), replies.len() - 1);
            assert_eq!(items[0]["eligible"], count);
            for (item, single) in items.iter().zip(&replies[1..]) {
                assert_eq!(*item, single["result"]["structuredContent"]);
            }
            items[0]["ids"].as_array().unwrap().len()
        };
        assert_eq!(compare(fixed), 1);
        let plans: Vec<_> = (1..=64)
            .map(|cap| {
                json!({
                    "ids":{"prefix":"j","first":"0000","count":count},"text":text,"cost":1,
                    "limit":64,"max_per_payer":cap,"compare_payers":true,"payer_summary":true
                })
            })
            .collect();
        assert_eq!(compare(plans), 64);
    }
}

#[test]
fn best_proof_runs_match_independent_drafts_and_reject_late_errors() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-proof-run-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let proof = format!("check-{}", deals::hash(b"has x"));
    let data = format!(
        "deposit a 500\ndeposit b 500\ncheck 6861732078\noffer one a 40 m {proof}\noffer two b 20 m {proof}\noffer open b 100 {proof}\n"
    );
    let path = dir.0.join("market.deals");
    fs::write(&path, &data).unwrap();
    let plan = json!({"ids":{"proof":proof,"scope":"assigned"},"cost":12,"text":"x","limit":64,"min_assigned_without_largest":19});
    let mut plans = vec![plan.clone(); 128];
    for (i, p) in plans.iter_mut().enumerate() {
        p["cost"] = json!(127 - i);
        p["text"] = json!(format!("x {i}"));
    }
    plans[127]["text"] = json!("no");
    plans[125]["cost"] = json!(1);
    plans[125]["payer_summary"] = true.into();
    let request = |p: &[Value], best| ("draft_plans", json!({"who":"m","plans":p,"best_only":best}));
    let mut calls = vec![request(&plans, false), request(&plans, true)];
    for (field, value) in [
        ("limit", json!(1)),
        ("min_total_earned", json!(58)),
        ("min_assigned_without_largest", json!(20)),
        ("max_per_payer", json!(1)),
        ("ids", json!({"proof":proof,"scope":"both"})),
        ("ids", json!(["one", "two"])),
    ] {
        let mut group = vec![plan.clone(); 5];
        group[1]["cost"] = json!(1);
        group[1][field] = value;
        group[2]["text"] = json!("no");
        group[3]["cost"] = json!(4);
        calls.extend([request(&group, false), request(&group, true)]);
    }
    for (i, alternative) in plans.iter_mut().enumerate() {
        alternative["limit"] = json!(if i % 2 == 0 { 1 } else { 64 });
        alternative["cost"] = json!(if i == 127 { 0 } else { 1 });
    }
    plans[127]["text"] = json!("x");
    calls.extend([request(&plans, false), request(&plans, true)]);
    plans[123]["cost"] = json!(0);
    plans[123]["payer_summary"] = json!(true);
    calls.extend([request(&plans, false), request(&plans, true)]);
    plans[127]["cost"] = json!(20);
    plans[0]["cost"] = json!(0);
    plans[127]["text"] = json!("x".repeat(4097));
    calls.push(request(&plans, true));
    let replies = session(&dir.0, &[], calls);
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(1)["index"], 125);
    for i in (0..replies.len() - 1).step_by(2) {
        let items = page(i)["items"].as_array().unwrap();
        let (index, item) = items
            .iter()
            .enumerate()
            .max_by_key(|(j, p)| (p["margin"].as_i64().unwrap(), std::cmp::Reverse(*j)))
            .unwrap();
        assert_eq!(page(i + 1)["index"], index);
        assert_eq!(&page(i + 1)["item"], item);
    }
    let failure = &replies.last().unwrap()["result"];
    assert_eq!(failure["isError"], true);
    assert!(failure["content"][0]["text"].as_str().unwrap().contains("plans[127]"));
    assert_eq!(fs::read_to_string(path).unwrap(), data);
}
