use super::*;

#[test]
fn one_draft_checks_many_orders_and_only_publishes_the_selected_group() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-draft-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let text = "보고서\ndeposit maker 5000";
    let digest = deals::hash(text.as_bytes());
    fs::write(&path,format!("deposit p 500\ndeposit maker 100\noffer a p 21 maker sha256-{digest}\noffer b p 11 sha256-{digest}\noffer private p 3 other sha256-{digest}\noffer own maker 5 sha256-{digest}\noffer judged p 5\n")).unwrap();
    let order = |id, rules| ("want", json!({"id":id,"reward":7,"rules":rules}));
    let run = |opts: &[&str], calls| session(&dir.0, opts, calls);
    let created = run(&["--as", "p"], vec![order("yes", "starts 보고서"), order("no", "starts different")]);
    assert!(created.iter().all(|r| r["result"]["structuredContent"].is_object()));
    let initial = fs::read(&path).unwrap();
    let preview = |ids: Vec<&str>| ("previews", json!({"who":"maker","ids":ids,"text":text}));
    let give = |ids: Vec<&str>| ("give_many", json!({"ids":ids,"text":text}));
    let orders = vec!["a", "private", "own", "judged", "missing", "no", "yes", "b", "a"];
    let mut queries = vec![preview(orders.clone())];
    queries.extend(orders.iter().map(|id| ("preview", json!({"id":id,"who":"maker","text":text}))));
    let replies = run(&[], queries);
    let rows = replies[0]["result"]["structuredContent"]["items"].as_array().unwrap();
    assert_eq!(rows.len(), orders.len());
    for ((row, reply), id) in rows.iter().zip(&replies[1..]).zip(orders) {
        assert_eq!(row["id"], id);
        if reply["result"]["isError"] == true {
            assert_eq!(row["error"], reply["result"]["content"][0]["text"]);
        } else {
            assert_eq!(*row, reply["result"]["structuredContent"]);
        }
    }
    assert_eq!(rows[0]["matches"], true);
    assert!(rows[1..5].iter().all(|row| row["error"].is_string()));
    assert_eq!(rows[5]["matches"], false);
    assert_eq!(rows[6]["matches"], true);
    let selected = give(vec!["a", "yes"]);
    let maker = &["--as", "maker"][..];
    for opts in [&[][..], &["--sponsor", "p"][..]] {
        assert_eq!(run(opts, vec![selected.clone()])[0]["error"]["code"], -32602);
    }
    let bad = run(
        maker,
        vec![
            give(vec!["a", "no"]),
            give(vec!["a", "judged"]),
            give(vec!["a", "a"]),
            give(vec!["a", "private"]),
            give(vec!["a", "own"]),
            give(vec!["a", "missing"]),
            give(vec!["a"; 65]),
            preview(vec!["a"; 257]),
            preview(vec![]),
            give(vec!["a\nday"]),
            ("give_many", json!({"ids":["a"],"who":"other","text":text})),
        ],
    );
    assert!(bad[..6].iter().all(|r| r["result"]["isError"] == true), "{bad:?}");
    assert!(bad[6..].iter().all(|r| r["error"]["code"] == -32602));
    assert_eq!(fs::read(&path).unwrap(), initial);
    let r = run(
        maker,
        vec![
            selected.clone(),
            selected,
            give(vec!["b", "a"]),
            preview(vec!["a", "b"]),
            ("read", json!({"id":"a"})),
            ("balances", json!({"people":["maker"]})),
        ],
    );
    assert_eq!(
        r[0]["result"]["structuredContent"],
        json!({"status":"paid","ids":["a","yes"],"who":"maker","gross":28,"fee":3,"net":25})
    );
    assert!(r[1..3].iter().all(|r| r["result"]["isError"] == true));
    let after = &r[3]["result"]["structuredContent"]["items"];
    assert!(after[0]["error"].is_string());
    assert_eq!(after[1]["matches"], true);
    assert_eq!(r[4]["result"]["structuredContent"]["value"], text);
    assert_eq!(r[5]["result"]["structuredContent"]["accounts"]["maker"]["earned"], 120);
    assert_eq!(fs::read_to_string(path).unwrap().lines().filter(|s| s.starts_with("prove ")).count(), 2);
}

#[test]
fn overlapping_signed_deliveries_pay_only_one_group() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-draft-race-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let market = |args: &[&str]| {
        let output = Command::new(crate::archive::artifact("archive_market"))
            .arg(&dir.0)
            .args(args)
            .env("LINES_CACHE", dir.0.join("setup"))
            .env("LINES_KEYS", dir.0.join("keys"))
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    };
    market(&["key", "buyer"]);
    market(&["key", "maker"]);
    market(&["add", "deposit buyer 100"]);
    for id in ["a", "b", "c"] {
        market(&["want", id, "buyer", "11", "starts ok"]);
    }
    let submit = |ids| {
        crate::historical_session(
            &dir.0,
            &["--as", "maker"],
            vec![("give_many", json!({"ids":ids,"text":"ok","min_total_earned":20,"reuse":true}))],
        )
        .remove(0)
    };
    let replies = std::thread::scope(|scope| {
        let r = scope.spawn(|| submit(["a", "b"]));
        let s = submit(["c", "b"]);
        [r.join().unwrap(), s]
    });
    assert_eq!(
        replies.iter().filter(|r| r["result"]["structuredContent"]["status"] == "paid").count(),
        1,
        "{replies:?}"
    );
    assert_eq!(replies.iter().filter(|r| r["result"]["isError"] == true).count(), 1);
    let file = fs::read_to_string(dir.0.join("market.deals")).unwrap();
    for event in ["prove ", "reuse "] {
        assert_eq!(file.lines().filter(|s| s.starts_with(event) && s.contains(" ~")).count(), 1);
    }
    let r = crate::historical_session(
        &dir.0,
        &[],
        vec![("claims", json!({"ids":["a","b","c"]})), ("balances", json!({"people":["maker"]}))],
    );
    let rows = r[0]["result"]["structuredContent"]["items"].as_array().unwrap();
    assert_eq!(rows[1]["phase"], "paid");
    assert_eq!(rows.iter().filter(|row| row["phase"] == "offered").count(), 1);
    assert_eq!(r[1]["result"]["structuredContent"]["accounts"]["maker"]["earned"], 20);
    market(&["want", "later", "buyer", "11", "starts ok"]);
    let later = crate::historical_session(
        &dir.0,
        &["--as", "maker"],
        vec![("reuse_many", json!({"source":"b","ids":["later"],"min_total_earned":10}))],
    );
    assert_eq!(later[0]["result"]["structuredContent"]["earned"], 10);
    let log = fs::read_to_string(dir.0.join("market.deals")).unwrap();
    assert!(log.lines().last().unwrap().starts_with("reuse later maker b ~"));
    let read = crate::historical_session(&dir.0, &["--as", "buyer"], vec![("read", json!({"id":"later"}))]);
    assert_eq!(read[0]["result"]["structuredContent"]["value"], "ok");
}

#[test]
fn delivery_floor_survives_cancellation_and_excludes_free_rewards() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-floor-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("sha256-{}", deals::hash(b"report"));
    let before = format!(
        "deposit p 30\noffer a p 10 maker {proof}\noffer b p 10 {proof}\noffer c p 10 {proof}\ngrant q 100\noffer gift q 100 {proof}\ncancel a p\n"
    );
    fs::write(&path, &before).unwrap();
    let run = |calls| session(&dir.0, &["--as", "maker"], calls);
    let give = |ids: Value, floor: Value| ("give_many", json!({"ids":ids,"text":"report","min_total_earned":floor}));
    let ids = json!(["b", "c", "gift"]);
    let denied = run(vec![
        give(json!(["a", "b", "c"]), json!(20)),
        give(json!(["b", "c"]), json!(20)),
        give(ids.clone(), json!(19)),
        give(json!(["gift"]), json!(1)),
        give(json!(["b", "b"]), json!(18)),
        ("give_many", json!({"ids":["b"],"text":"wrong","min_total_earned":9})),
        give(ids.clone(), json!(-1)),
        give(ids.clone(), json!(0.5)),
        give(ids.clone(), Value::Null),
        give(ids.clone(), json!(64_000_000_001u64)),
        ("match_work", json!({"who":"maker","text":"report","min_earned":1_000_000_001})),
    ]);
    assert!(denied[..6].iter().all(|r| r["result"]["isError"] == true));
    assert!(denied[6..].iter().all(|r| r["error"]["code"] == -32602));
    for r in &denied[1..3] {
        assert!(r["result"]["content"][0]["text"].as_str().unwrap().contains("earns 18 after fees"));
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), before);
    let paid = run(vec![
        give(ids.clone(), json!(18)),
        give(ids.clone(), json!(18)),
        ("earnings", json!({"who":"maker","cost":18,"ids":ids})),
    ]);
    let receipt = &paid[0]["result"]["structuredContent"];
    assert_eq!(
        *receipt,
        json!({"who":"maker","ids":ids,"status":"paid","gross":120,"fee":7,"net":113,"earned":18,"free":95})
    );
    assert_eq!(paid[1]["result"]["isError"], true);
    for key in ["gross", "fee", "net", "earned", "free"] {
        assert_eq!(receipt[key], paid[2]["result"]["structuredContent"][key]);
    }
    assert_eq!(fs::read_to_string(path).unwrap().lines().filter(|s| s.starts_with("prove ")).count(), 3);
}

#[test]
fn delivery_floor_checks_all_64_rewards_without_truncation() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-floor-max-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let ids: Vec<_> = (0..64).map(|i| format!("j{i}")).collect();
    let proof = deals::hash(b"x");
    let data: String =
        ids.iter().map(|id| format!("deposit p 1000000000\noffer {id} p 1000000000 sha256-{proof}\n")).collect();
    fs::write(&path, data).unwrap();
    let give = |floor: u64| ("give_many", json!({"ids":ids,"text":"x","min_total_earned":floor}));
    let replies =
        session(&dir.0, &["--as", "maker"], vec![give(64_000_000_000), give(60_800_000_001), give(60_800_000_000)]);
    assert!(replies[..2].iter().all(|r| r["result"]["isError"] == true));
    assert_eq!(replies[2]["result"]["structuredContent"]["earned"], 60_800_000_000u64);
}

#[test]
fn compact_delivery_groups_by_proof_and_replays_after_restart() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-reuse-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let text = "x한글".repeat(500);
    let digest = deals::hash(text.as_bytes());
    let check = deals::hash(b"has x");
    let data = format!(
        "check 6861732078\ndeposit p 100\ngrant q 10\noffer a p 10 maker check-{check}\noffer b p 10 sha256-{digest}\noffer c q 10 check-{check}\noffer d p 10 sha256-{digest}\n"
    );
    fs::write(&path, &data).unwrap();
    let ids = json!(["a", "b", "c", "d"]);
    let give = |body: &str, minimum: u64, reuse: Value| {
        ("give_many", json!({"ids":ids,"text":body,"reuse":reuse,"min_total_earned":minimum}))
    };
    let maker = &["--as", "maker"][..];
    let bad = session(
        &dir.0,
        maker,
        vec![give(&text, 28, json!(true)), give("x", 27, json!(true)), give(&text, 0, json!("true"))],
    );
    assert_eq!(bad[0]["result"]["isError"], true);
    assert_eq!(bad[1]["result"]["isError"], true);
    assert_eq!(bad[2]["error"]["code"], -32602);
    assert_eq!(fs::read_to_string(&path).unwrap(), data);
    let paid = session(&dir.0, maker, vec![give(&text, 27, json!(true)), give(&text, 27, json!(true))]);
    assert_eq!(paid[0]["result"]["structuredContent"]["earned"], 27);
    assert_eq!(paid[0]["result"]["structuredContent"]["free"], 9);
    assert_eq!(paid[1]["result"]["isError"], true);
    let file = fs::read_to_string(&path).unwrap();
    assert_eq!(file.lines().filter(|l| l.starts_with("prove ")).count(), 2);
    assert!(file.ends_with("reuse c maker a\nreuse d maker b\n"));
    let replay = Sandbox(dir.0.join("copy"));
    fs::create_dir(&replay.0).unwrap();
    fs::write(replay.0.join("market.deals"), file).unwrap();
    let results = session(
        &replay.0,
        maker,
        vec![
            ("read", json!({"id":"c"})),
            ("read", json!({"id":"d"})),
            ("earnings", json!({"ids":ids,"who":"maker","cost":27})),
        ],
    );
    for result in &results[..2] {
        assert_eq!(result["result"]["structuredContent"]["value"], text);
    }
    assert_eq!(results[2]["result"]["structuredContent"]["margin"], 0);
}

#[test]
fn zlib_delivery_requires_judged_work_and_explicit_read() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-zlib-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let initial = format!(
        "deposit p 500\ndeposit maker 100\noffer z p 10 maker\noffer exact p 10 maker sha256-{}\noffer plain p 10 maker\n",
        deals::hash(b"hello")
    );
    fs::write(&path, &initial).unwrap();
    let text = "보고서\nadd deposit eve 100\0".repeat(512);
    let rejected = session(
        &dir.0,
        &["--as", "maker"],
        vec![
            ("give", json!({"id":"exact","text":"hello","zlib":true})),
            ("give", json!({"id":"z","text":text})),
            ("give", json!({"id":"z","text":"x".repeat(65537),"zlib":true})),
        ],
    );
    for reply in rejected {
        assert_eq!(reply["result"]["isError"], true, "{reply}");
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), initial);
    let sent = session(
        &dir.0,
        &["--as", "maker"],
        vec![
            ("give", json!({"id":"z","text":text,"zlib":true})),
            ("give", json!({"id":"exact","text":"hello"})),
            ("give", json!({"id":"plain","text":"wtn-z1:1:invalid"})),
        ],
    );
    let receipt = &sent[0]["result"]["structuredContent"];
    assert_eq!(receipt["text_bytes"], text.len());
    assert!(receipt["wire_bytes"].as_u64().unwrap() <= 4096);
    let received = session(
        &dir.0,
        &["--as", "p"],
        vec![
            ("read", json!({"id":"z"})),
            ("read", json!({"id":"z","zlib":true})),
            ("read", json!({"id":"exact","zlib":true})),
            ("read", json!({"id":"exact"})),
            ("read", json!({"id":"plain","zlib":true})),
            ("read", json!({"id":"plain"})),
        ],
    );
    assert!(received[0]["result"]["structuredContent"]["value"].as_str().unwrap().starts_with("wtn-z1:"));
    assert_eq!(received[1]["result"]["structuredContent"]["value"], text);
    assert_eq!(received[2]["result"]["isError"], true);
    assert_eq!(received[3]["result"]["structuredContent"]["value"], "hello");
    assert_eq!(received[4]["result"]["isError"], true);
    assert_eq!(received[5]["result"]["structuredContent"]["value"], "wtn-z1:1:invalid");
    for role in ["--buyer", "--ledger-buyer"] {
        let batch = session(
            &dir.0,
            &[role, "p", "0"],
            vec![("reads", json!({"ids":["z","z","plain"]})), ("read", json!({"id":"z","zlib":true}))],
        );
        assert_eq!(
            batch[0]["result"]["structuredContent"]["items"],
            json!([received[0]["result"]["structuredContent"]["value"], 0, "wtn-z1:1:invalid"])
        );
        assert_eq!(batch[1]["result"]["structuredContent"]["value"], text);
    }
}
