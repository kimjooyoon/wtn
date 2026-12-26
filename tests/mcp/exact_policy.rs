use super::*;

#[test]
fn retained_commit_prepares_only_the_next_reviewed_scope_at_the_same_terms() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-next-ticket-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let hash = format!("sha256-{}", deals::hash(b"x"));
    let initial = format!(
        "deposit p 1000\noffer src p 10 {hash}\nprove src m 78\noffer a p 80 {hash}\noffer b p 60 {hash}\noffer c p 20 {hash}\noffer other p 200 {hash}\n"
    );
    let run = |calls| {
        fs::write(&path, &initial).unwrap();
        session(&dir.0, &["--as", "m"], calls)
    };
    let plan = (
        "reuse_exact",
        json!({"prepare":true,"retain":true,"candidates":["c","a","b"],
        "unit_cost":2,"min_margin":30,"limit":3,"max_event_bytes":14,"costs":[1,3]}),
    );
    let first = run(vec![plan.clone()]);
    let first = &first[0]["result"]["structuredContent"];
    assert_eq!(first["ids"], json!(["a"]));
    let pay = ("commit_exact", json!({"ticket":first["ticket"],"prepare_next":true,"summary":true}));
    let explicit = (
        "reuse_exact",
        json!({"prepare":true,"resume":first["resume"],"unit_cost":2,"min_margin":30,
        "limit":3,"max_event_bytes":14,"packed":true}),
    );
    let result = run(vec![plan.clone(), pay.clone(), explicit]);
    let paid = &result[1]["result"]["structuredContent"];
    let next = &paid["next"];
    assert_eq!(next, &result[2]["result"]["structuredContent"]);
    assert_eq!(next["revision"], paid["next_revision"]);
    assert_eq!(paid["earnings"]["counts"]["paid"], 1);
    assert_eq!(next["suffixes"], "b");
    assert!(next.get("comparison").is_none());
    assert_eq!(fs::read_to_string(&path).unwrap(), format!("{initial}reuse a m src\n"));
    let second = ("commit_exact", json!({"ticket":next["ticket"],"prepare_next":true}));
    let result = run(vec![plan, pay.clone(), pay, second]);
    assert_eq!(result[2]["result"]["isError"], true);
    let last = &result[3]["result"]["structuredContent"]["next"];
    assert_eq!(last["eligible"], false);
    assert_eq!(last["suffixes"], "c");
    assert!(last.get("ticket").is_none());
    assert_eq!(fs::read_to_string(&path).unwrap(), format!("{initial}reuse a m src\nreuse b m src\n"));
}

#[test]
fn prepare_next_rejects_non_retained_tickets_before_payment() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-no-next-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let hash = format!("sha256-{}", deals::hash(b"x"));
    fs::write(&path, format!("deposit p 100\noffer src p 10 {hash}\nprove src m 78\noffer a p 20 {hash}\n")).unwrap();
    let plan = ("reuse_exact", json!({"prepare":true,"unit_cost":1,"min_margin":0}));
    let run = |calls| session(&dir.0, &["--as", "m"], calls);
    let ticket = run(vec![plan.clone()])[0]["result"]["structuredContent"]["ticket"].clone();
    let responses = run(vec![
        plan,
        ("commit_exact", json!({"ticket":ticket,"prepare_next":true})),
        ("commit_exact", json!({"ticket":ticket})),
    ]);
    assert_eq!(responses[1]["result"]["isError"], true);
    assert_eq!(responses[2]["result"]["structuredContent"]["status"], "paid");
    assert_eq!(fs::read_to_string(path).unwrap().matches("reuse a m src").count(), 1);
}

#[test]
fn retained_watch_above_512_requires_a_budget_and_preserves_the_unpaid_tail() {
    use std::fmt::Write as _;
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-wide-watch-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let hash = format!("sha256-{}", deals::hash(b"x"));
    let initial = format!("deposit p 50000\noffer src p 10 {hash}\nprove src m 78\n");
    let mut delta = format!("offer outside p 500 {hash}\n");
    for i in 0..514 {
        writeln!(delta, "offer j{i:03} p 20 {hash}").unwrap();
    }
    let start = ("watch_phases", json!({"ids":{"prefix":"j","first":"000","count":514},"counts_only":true}));
    let run = |calls| {
        fs::write(&path, &initial).unwrap();
        session_after(&dir.0, &["--as", "m"], calls, |i| {
            if i == 0 {
                write!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "{delta}").unwrap();
            }
        })
    };
    let token = run(vec![start.clone()])[0]["result"]["structuredContent"]["watch"].clone();
    let size = "reuse j000 m src\n".len();
    let mut args = json!({"watch":token,"unit_cost":1,"min_margin":1,"limit":32768,"prepare":true,"packed":true});
    let mut calls = vec![start, ("reuse_exact", args.clone())];
    args["max_event_bytes"] = json!(size * 513);
    for (field, value) in
        [("limit", json!(32769)), ("max_event_bytes", json!(0)), ("costs", json!([0])), ("packed", json!(false))]
    {
        let mut bad = args.clone();
        bad[field] = value;
        calls.push(("reuse_exact", bad));
    }
    calls.push(("reuse_exact", args));
    let r = run(calls.clone());
    for invalid in &r[1..6] {
        assert_eq!(invalid["error"]["code"], -32602);
    }
    let plan = &r[6]["result"]["structuredContent"];
    assert_eq!(plan["scanned"], 514);
    assert_eq!(plan["event_bytes"], size * 513);
    assert_eq!(plan["next_event_bytes"], size);
    assert_eq!(plan["suffixes"].as_str().unwrap().split(' ').count(), 513);
    calls.push(("commit_exact", json!({"ticket":plan["ticket"],"summary":true,"prepare_next":true})));
    let paid = run(calls);
    let receipt = &paid[7]["result"]["structuredContent"];
    assert_eq!(receipt["earnings"]["counts"]["paid"], 513);
    assert_eq!(receipt["next"]["suffixes"], "513");
    assert_eq!(receipt["next"]["revision"], receipt["next_revision"]);
    assert!(receipt["next"]["ticket"].is_string());
    let text = fs::read_to_string(path).unwrap();
    assert_eq!(text.matches("reuse ").count(), 513);
    assert!(text.ends_with("reuse j512 m src\n"));
}

#[test]
fn exact_policy_prepares_only_the_first_best_eligible_terms() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-policy-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let h = format!("sha256-{}", deals::hash(b"x"));
    let data = format!(
        "deposit p 5000\noffer src p 10 {h}\nprove src m 78\noffer a p 30 {h}\noffer b p 20 {h}\noffer c p 10 {h}\n"
    );
    fs::write(&path, &data).unwrap();
    let run = |calls| session(&dir.0, &["--as", "m"], calls);
    let args = json!({"prepare":true,"unit_cost":[0,19,9,9,28],"min_margin":[57,9,29,0,0]});
    let first = run(vec![
        ("reuse_exact", json!({"prepare":true,"unit_cost":9,"min_margin":29})),
        ("reuse_exact", args.clone()),
        ("reuse_exact", json!({"prepare":true,"unit_cost":[0,28],"min_margin":[57,0]})),
    ]);
    let winner = &first[1]["result"]["structuredContent"];
    assert_eq!(winner["policy_index"], 2, "{first:?}");
    assert_eq!(winner["comparison"]["margins"], json!([56, 9, 29, 29, 0]));
    assert_eq!(winner["comparison"]["eligible"], json!([false, true, true, true, false]));
    assert_eq!(winner["ids"], json!(["a", "b"]));
    assert_eq!(winner["ticket"], first[0]["result"]["structuredContent"]["ticket"]);
    let rejected = &first[2]["result"]["structuredContent"];
    assert_eq!(rejected["eligible"], false);
    assert!(rejected.get("ticket").is_none());
    assert_eq!(fs::read_to_string(&path).unwrap(), data);
    let mut calls = vec![("reuse_exact", args.clone())];
    for (field, value) in [
        ("prepare", json!(false)),
        ("min_margin", json!(0)),
        ("unit_cost", json!([0])),
        ("min_margin", json!([0, 0, -1, 0, 0])),
        ("costs", json!([1])),
        ("limit", json!(513)),
        ("commit_revision", winner["revision"].clone()),
    ] {
        let mut invalid = args.clone();
        invalid[field] = value;
        calls.push(("reuse_exact", invalid));
    }
    for n in [0, 257] {
        calls.push(("reuse_exact", json!({"prepare":true,"unit_cost":vec![0;n],"min_margin":vec![0;n]})));
    }
    let pay = ("commit_exact", json!({"ticket":winner["ticket"],"with_earnings":true}));
    calls.extend([pay.clone(), pay]);
    let result = run(calls);
    let end = result.len() - 2;
    for r in &result[1..end] {
        assert_eq!(r["error"]["code"], -32602, "{r}");
    }
    assert_eq!(result[end]["result"]["structuredContent"]["earnings"]["margin"], 29, "{:?}", result[end]);
    assert_eq!(result[end + 1]["result"]["isError"], true);
    assert_eq!(fs::read_to_string(path).unwrap(), format!("{data}reuse a m src\nreuse b m src\n"));
}

#[test]
fn winner_only_policy_preserves_preview_and_ticket_at_prefix_boundaries() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-winner-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let h = format!("sha256-{}", deals::hash(b"x"));
    let data = format!(
        "deposit p 5000\noffer src p 10 {h}\nprove src m 78\noffer a p 30 {h}\noffer b p 20 {h}\noffer c p 10 {h}\n"
    );
    fs::write(&path, &data).unwrap();
    let mut calls = vec![];
    for (units, minima) in [
        (vec![9, 19, 9], vec![0, 1, 1]),
        (vec![19, 0, 9], vec![1, 57, 29]),
        (vec![28, 29], vec![0, 0]),
        (vec![0, 9], vec![57, 30]),
        (vec![28, 0], vec![0, 57]),
        (vec![9; 256], vec![1; 256]),
    ] {
        for budget in [13, 14, 27, 28, 42] {
            let mut args = json!({"prepare":true,"unit_cost":units,"min_margin":minima,"max_event_bytes":budget});
            calls.push(("reuse_exact", args.clone()));
            args["winner_only"] = json!(true);
            calls.push(("reuse_exact", args));
        }
    }
    calls.push(("reuse_exact", json!({"prepare":true,"unit_cost":0,"min_margin":0,"winner_only":true})));
    let mut replies = session(&dir.0, &["--as", "m"], calls);
    assert_eq!(replies.pop().unwrap()["error"]["code"], -32602);
    assert_eq!(replies.len(), 60);
    for pair in replies.as_chunks::<2>().0 {
        let mut expected = pair[0]["result"]["structuredContent"].clone();
        assert!(expected.as_object_mut().unwrap().remove("comparison").is_some());
        assert_eq!(expected, pair[1]["result"]["structuredContent"]);
    }
    assert_eq!(fs::read_to_string(path).unwrap(), data);
}

#[test]
fn saved_policy_tracks_original_indices_and_only_replaces_on_success() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-policy-store-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let h = format!("sha256-{}", deals::hash(b"x"));
    let data = format!(
        "deposit p 5000\noffer src p 10 {h}\nprove src m 78\noffer a p 30 {h}\noffer b p 20 {h}\noffer c p 10 {h}\n"
    );
    fs::write(&path, &data).unwrap();
    let run = |calls| session(&dir.0, &["--as", "m"], calls);
    let save = json!({"unit_cost":[19,0,9,9,19],"min_margin":[0,57,29,0,0],"prepare":true,"save_policy":true});
    let tool = "reuse_exact";
    let init = run(vec![(tool, save.clone())]);
    let token = &init[0]["result"]["structuredContent"]["policy"];
    assert_eq!(token.as_str().unwrap().len(), 64);
    let use_it = json!({"prepare":true,"policy":token});
    let other = json!({"prepare":true,"save_policy":true,"unit_cost":[28],"min_margin":[0]});
    let mut stale = other.clone();
    stale["if_revision"] = json!("0".repeat(64));
    let mut calls = vec![
        (tool, use_it.clone()),
        (tool, save.clone()),
        (tool, stale),
        (tool, use_it.clone()),
        (tool, json!({"prepare":true,"policy":token,"limit":1})),
        (tool, json!({"prepare":true,"policy":token,"max_event_bytes":1})),
    ];
    for (field, value) in [
        ("min_margin", json!(0)),
        ("unit_cost", json!(1)),
        ("save_policy", json!(true)),
        ("winner_only", json!(false)),
        ("limit", json!(513)),
        ("costs", json!([0])),
        ("prepare", json!(false)),
        ("policy", json!("bad")),
    ] {
        let mut bad = use_it.clone();
        bad[field] = value;
        calls.push((tool, bad));
    }
    calls.extend([(tool, other), (tool, use_it)]);
    let replies = run(calls);
    let result = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(replies[0]["result"]["isError"], true);
    assert_eq!(replies[2]["result"]["isError"], true);
    assert_eq!(result(3)["policy_index"], 2);
    assert_eq!(result(3)["ticket"], result(1)["ticket"]);
    assert!(result(3).get("comparison").is_none());
    assert_eq!(result(4)["policy_index"], 3);
    assert_eq!(result(5)["policy_index"], 0);
    assert_eq!(result(5)["eligible"], false);
    for r in &replies[6..14] {
        assert_eq!(r["error"]["code"], -32602, "{r}");
    }
    assert_eq!(result(14)["eligible"], false);
    assert_ne!(result(14)["policy"], *token);
    assert_eq!(replies[15]["result"]["isError"], true);
    assert_eq!(fs::read_to_string(path).unwrap(), data);
}

#[test]
fn shared_summary_prefix_commit_pays_only_the_shorter_ticket_once() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-short-payment-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let h = format!("sha256-{}", deals::hash(b"x"));
    let mut data = format!("deposit p 500000\noffer src p 10 {h}\nprove src m 78\n");
    for i in 0..1024 {
        data.push_str(&format!("offer j{i:04} p 30 {h}\n"));
    }
    fs::write(&path, &data).unwrap();
    let prepare = |n| ("reuse_exact", json!({"prepare":true,"unit_cost":1,"min_margin":1,"summary":true,"limit":n}));
    let fresh = session(&dir.0, &["--as", "m"], vec![prepare(863)]);
    let ticket = &fresh[0]["result"]["structuredContent"]["ticket"];
    let commit = ("commit_exact", json!({"ticket":ticket,"summary":true}));
    let replies = session(&dir.0, &["--as", "m"], vec![prepare(1024), prepare(863), commit.clone(), commit]);
    assert_eq!(fresh[0]["result"], replies[1]["result"]);
    assert_eq!(replies[2]["result"]["structuredContent"]["earnings"]["counts"]["paid"], 863);
    assert_eq!(replies[3]["result"]["isError"], true);
    for i in 0..863 {
        data.push_str(&format!("reuse j{i:04} m src\n"));
    }
    assert_eq!(fs::read_to_string(path).unwrap(), data);
}
