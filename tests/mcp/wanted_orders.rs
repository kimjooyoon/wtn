use super::*;

#[test]
fn directed_work_rejects_an_earlier_rival_and_exposes_the_fee() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-maker-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    fs::write(dir.0.join("market.deals"), "deposit mina 30\n").unwrap();
    let want = |maker| ("want", json!({"id":"order","rules":"starts OCR","reward":30,"maker":maker}));
    let r = session(
        &dir.0,
        &["--as", "mina"],
        vec![want("seller rival"), want("mina"), want("seller"), ("claim", json!({"id":"order"}))],
    );
    assert_eq!(r[0]["error"]["code"], -32602);
    assert_eq!(r[1]["result"]["isError"], true);
    let offer = &r[3]["result"]["structuredContent"];
    assert_eq!(offer["by"], "seller", "{r:?}");
    assert_eq!(offer["if_paid"], json!({"gross":30,"fee":2,"net":28}));
    let give = ("give", json!({"id":"order","text":"OCR summary"}));
    let r = session(&dir.0, &["--as", "rival"], vec![give.clone()]);
    assert_eq!(r[0]["result"]["isError"], true);
    let r = session(
        &dir.0,
        &["--as", "seller"],
        vec![("rules", json!({"proof":offer["proof"]})), give, ("balance", json!({"who":"seller"}))],
    );
    assert_eq!(r[0]["result"]["structuredContent"]["value"], "starts OCR");
    assert_eq!(r[2]["result"]["structuredContent"]["has"], 28);
}

#[test]
fn want_many_previews_and_reserves_one_check_for_all_orders() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-batch-order-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let file = dir.0.join("market.deals");
    let initial = "deposit p 512\ndeposit maker 10\n";
    fs::write(&file, initial).unwrap();
    let ids: Vec<_> = (0..256).map(|i| format!("건-{i}")).collect();
    let args = json!({"ids":ids,"reward":2,"maker":"maker","rules":"starts 보고서"});
    let run = |calls| session(&dir.0, &["--as", "p"], calls);
    let preview = ("want_many", args.clone());
    for options in [&[][..], &["--sponsor", "p"][..]] {
        assert_eq!(session(&dir.0, options, vec![preview.clone()])[0]["error"]["code"], -32602);
    }
    let result = run(vec![preview, ("want_many", json!({"ids":["any"],"reward":5,"rules":"words <= 3"}))]);
    let info = &result[0]["result"]["structuredContent"];
    assert_eq!(info["status"], "preview", "{result:?}");
    assert_eq!(info["accepts_dot"], false);
    assert_eq!(info["total"], 512);
    assert_eq!(info["count"], 256);
    assert_eq!(result[1]["result"]["structuredContent"]["accepts_dot"], true);
    assert_eq!(fs::read_to_string(&file).unwrap(), initial);
    let mut commit = args;
    commit["commit_revision"] = info["revision"].clone();
    let mut bad = Vec::new();
    for (field, v) in [
        ("ids", json!(["a", "a"])),
        ("ids", json!(["a", "bad!"])),
        ("ids", json!(["a", "b".repeat(501)])),
        ("maker", json!("p")),
        ("maker", json!("makre")),
        ("reward", json!(3)),
        ("rules", json!("bad")),
        ("rules", json!("has q\nday")),
        ("commit_revision", json!("0".repeat(64))),
    ] {
        let mut a = commit.clone();
        a[field] = v;
        bad.push(("want_many", a));
    }
    for r in run(bad) {
        assert_eq!(r["result"]["isError"], true, "{r:?}");
    }
    for invalid in [json!([]), json!(vec!["a"; 257])] {
        let mut a = commit.clone();
        a["ids"] = invalid;
        assert_eq!(run(vec![("want_many", a)])[0]["error"]["code"], -32602);
    }
    assert_eq!(fs::read_to_string(&file).unwrap(), initial);
    let r = run(vec![
        ("want_many", commit.clone()),
        ("want_many", commit),
        ("ledger_head", json!({})),
        ("phases", json!({"ids":ids})),
        ("balances", json!({"people":["p"]})),
    ]);
    let page = |i: usize| &r[i]["result"]["structuredContent"];
    assert_eq!(page(0)["status"], "offered", "{r:?}");
    assert_eq!(r[1]["result"]["isError"], true);
    assert_eq!(page(0)["next_revision"], page(2)["revision"]);
    assert_eq!(page(3)["phases"], json!(vec!["offered"; 256]));
    assert_eq!(page(4)["accounts"]["p"]["earned"], 0);
    let body = fs::read_to_string(&file).unwrap();
    assert_eq!(body.lines().filter(|l| l.starts_with("check ")).count(), 1);
    assert_eq!(body.lines().filter(|l| l.starts_with("offer ")).count(), 256);
}

#[test]
fn signed_want_many_consumes_a_revision_once() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-buy-race-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    for args in [["key", "buyer"], ["add", "deposit buyer 100"]] {
        let out = Command::new(crate::archive::artifact("archive_market"))
            .arg(&dir.0)
            .args(args)
            .env("LINES_KEYS", dir.0.join("keys"))
            .env("LINES_CACHE", dir.0.join("setup"))
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    }
    let rev =
        crate::historical_session(&dir.0, &[], vec![("ledger_head", json!({}))])[0]["result"]["structuredContent"]["revision"].clone();
    let submit = |ids: [&str; 2]| {
        crate::historical_session(
            &dir.0,
            &["--as", "buyer"],
            vec![("want_many", json!({"ids":ids,"reward":10,"rules":"starts yes","commit_revision":rev}))],
        )
        .remove(0)
    };
    let pair = std::thread::scope(|s| {
        let worker = s.spawn(|| submit(["a", "b"]));
        [submit(["c", "d"]), worker.join().unwrap()]
    });
    assert_eq!(pair.iter().filter(|v| v["result"]["structuredContent"]["status"] == "offered").count(), 1, "{pair:?}");
    assert_eq!(pair.iter().filter(|v| v["result"]["isError"] == true).count(), 1);
    let body = fs::read_to_string(dir.0.join("market.deals")).unwrap();
    assert_eq!(body.lines().filter(|l| l.starts_with("offer ") && l.contains(" ~")).count(), 2);
    let now = crate::historical_session(&dir.0, &[], vec![("balances", json!({"people":["buyer"]}))]);
    assert_eq!(now[0]["result"]["structuredContent"]["accounts"]["buyer"]["earned"], 80);
}

#[test]
fn want_groups_preserves_terms_and_reuses_checks_across_makers() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-groups-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let file = dir.0.join("market.deals");
    let initial = "deposit p 100\ndeposit maker 10\ndeposit other 10\n";
    fs::write(&file, initial).unwrap();
    let mut args = json!({"groups":[
        {"ids":["a","b"],"reward":10,"rules":"starts 보고서","maker":"maker"},
        {"ids":["c"],"reward":50,"rules":"words <= 2"},
        {"ids":["d"],"reward":30,"rules":"starts 보고서  ","maker":"other"}
    ]});
    let call = |opts: &[&str], args: &Value| session(&dir.0, opts, vec![("want_groups", args.clone())]).remove(0);
    for opts in [&[][..], &["--sponsor", "p"][..]] {
        assert_eq!(call(opts, &args)["error"]["code"], -32602);
    }
    let actor = &["--as", "p"];
    let preview = &call(actor, &args)["result"]["structuredContent"];
    assert_eq!(preview["status"], "preview", "{preview}");
    assert_eq!(preview["total"], 100);
    assert_eq!(preview["count"], 4);
    assert_eq!(preview["distinct_checks"], 2);
    assert_eq!(preview["accepts_dot"], true);
    let mut compact = args.clone();
    compact["summary"] = json!(true);
    let mut totals = preview.clone();
    totals.as_object_mut().unwrap().remove("groups");
    assert_eq!(call(actor, &compact)["result"]["structuredContent"], totals);
    compact["summary"] = json!("true");
    assert_eq!(call(actor, &compact)["error"]["code"], -32602);
    let rows = &preview["groups"];
    assert_eq!(rows[0]["total"], 20);
    assert_eq!(rows[0]["accepts_dot"], false);
    assert_eq!(rows[1]["accepts_dot"], true);
    assert_eq!(rows[0]["proof"], rows[2]["proof"]);
    assert_ne!(rows[0]["proof"], rows[1]["proof"]);
    assert_eq!(fs::read_to_string(&file).unwrap(), initial);
    args["commit_revision"] = preview["revision"].clone();
    for (field, value) in [
        ("ids", json!(["d", "a"])),
        ("rules", json!("bad")),
        ("reward", json!(31)),
        ("maker", json!("makre")),
        ("maker", json!("p")),
        ("ids", json!(["d", "bad!"])),
    ] {
        let mut wrong = args.clone();
        wrong["groups"][2][field] = value;
        for summary in [false, true] {
            wrong["summary"] = json!(summary);
            let failed = call(actor, &wrong);
            assert_eq!(failed["result"]["isError"], true, "{failed}");
            if field == "rules" {
                assert!(failed["result"]["content"][0]["text"].as_str().unwrap().contains("groups[2]"));
            }
            assert_eq!(fs::read_to_string(&file).unwrap(), initial);
        }
    }
    let receipt = &call(actor, &args)["result"]["structuredContent"];
    assert_eq!(receipt["status"], "offered");
    assert_eq!(receipt["groups"], *rows);
    assert_eq!(call(actor, &args)["result"]["isError"], true);
    let body = fs::read_to_string(&file).unwrap();
    assert_eq!(body.lines().filter(|l| l.starts_with("check ")).count(), 2);
    let offers = body.lines().filter(|l| l.starts_with("offer ")).collect::<Vec<_>>();
    let proof = |i: usize| rows[i]["proof"].as_str().unwrap();
    assert_eq!(
        offers,
        [
            format!("offer a p 10 maker {}", proof(0)),
            format!("offer b p 10 maker {}", proof(0)),
            format!("offer c p 50 {}", proof(1)),
            format!("offer d p 30 other {}", proof(2))
        ]
    );
    let pages = session(&dir.0, &[], vec![("ledger_head", json!({})), ("balances", json!({"people":["p"]}))]);
    assert_eq!(pages[0]["result"]["structuredContent"]["revision"], receipt["next_revision"]);
    assert_eq!(pages[1]["result"]["structuredContent"]["accounts"]["p"]["earned"], 0);
}

#[test]
fn want_groups_caps_the_combined_order_count_and_rejects_nested_commits() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-group-bound-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let file = dir.0.join("market.deals");
    fs::write(&file, "deposit p 512\n").unwrap();
    let groups = (0..256)
        .map(|i| json!({"ids":[format!("o{i}")],"reward":2,"rules":format!("starts item{i}")}))
        .collect::<Vec<_>>();
    let mut too_many = groups.clone();
    too_many[255]["ids"] = json!(["o255", "extra"]);
    let calls = vec![
        ("want_groups", json!({"groups":[]})),
        ("want_groups", json!({"groups":too_many})),
        ("want_groups", json!({"groups":[{"ids":["x"],"reward":2,"rules":"has x","commit_revision":"a".repeat(64)}]})),
        ("want_groups", json!({"groups":[{"ids":["x"],"reward":2}]})),
        ("want_groups", json!({"groups":[null]})),
        ("want_groups", json!({"groups":groups})),
    ];
    let replies = session(&dir.0, &["--as", "p"], calls);
    for reply in &replies[..5] {
        assert_eq!(reply["error"]["code"], -32602);
    }
    let preview = &replies[5]["result"]["structuredContent"];
    assert_eq!(preview["count"], 256);
    assert_eq!(preview["distinct_checks"], 256);
    assert_eq!(preview["total"], 512);
    let result = session(
        &dir.0,
        &["--as", "p"],
        vec![("want_groups", json!({"groups":groups,"commit_revision":preview["revision"],"summary":true}))],
    );
    assert_eq!(result[0]["result"]["structuredContent"]["status"], "offered");
    let receipt = &result[0]["result"]["structuredContent"];
    assert!(receipt.get("groups").is_none());
    for key in ["count", "payer", "revision", "accepts_dot", "total", "distinct_checks"] {
        assert_eq!(receipt[key], preview[key]);
    }
    assert_ne!(receipt["next_revision"].as_str().unwrap(), preview["revision"]);
    assert_eq!(fs::read_to_string(file).unwrap().lines().count(), 513);
}

#[test]
fn want_groups_columns_match_rows_and_reject_misaligned_terms() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-columns-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let file = dir.0.join("market.deals");
    let initial = "deposit p 100\ndeposit seller 1\n";
    fs::write(&file, initial).unwrap();
    let call = |args| session(&dir.0, &["--as", "p"], vec![("want_groups", args)]).remove(0);
    let rows = json!([
        {"ids":["a"],"rules":"has OCR","reward":20,"maker":"seller"},
        {"ids":["b"],"rules":"has OCR","reward":30}
    ]);
    let columns = json!({"ids":["a","b"],"rules":"has OCR","reward":[20,30],"maker":["seller",null]});
    let preview = call(json!({"groups":rows}));
    let rev = preview["result"]["structuredContent"]["revision"].as_str().unwrap();
    assert_eq!(call(json!({"groups":columns})), preview);
    for (field, value) in [
        ("ids", json!([])),
        ("ids", json!(vec!["a"; 257])),
        ("reward", json!([20])),
        ("reward", json!([20, 1000000001])),
        ("reward", json!([20, 1])),
        ("rules", json!(["has OCR", "has x", "has y"])),
        ("maker", json!([null])),
        ("maker", json!(null)),
        ("maker", json!(["seller", "bad name"])),
        ("commit_revision", json!(rev)),
        ("summary", json!(true)),
    ] {
        let mut wrong = columns.clone();
        wrong[field] = value;
        assert_eq!(call(json!({"groups":wrong,"commit_revision":rev}))["error"]["code"], -32602);
    }
    for (field, value) in [
        ("ids", json!(["a", "a"])),
        ("rules", json!(["has OCR", "bad"])),
        ("maker", json!([null, "p"])),
        ("reward", json!([20, 81])),
    ] {
        let mut wrong = columns.clone();
        wrong[field] = value;
        assert_eq!(call(json!({"groups":wrong,"commit_revision":rev,"summary":true}))["result"]["isError"], true);
    }
    assert_eq!(fs::read_to_string(&file).unwrap(), initial);
    let receipt = call(json!({"groups":columns,"commit_revision":rev}));
    assert_eq!(receipt["result"]["structuredContent"]["status"], "offered");
    let body = fs::read_to_string(&file).unwrap();
    assert_eq!(body.matches("check ").count(), 1);
    assert!(body.contains("offer a p 20 seller check-"));
    assert!(body.contains("offer b p 30 check-"));
    assert_eq!(call(json!({"groups":columns,"commit_revision":rev}))["result"]["isError"], true);
    assert_eq!(fs::read_to_string(file).unwrap(), body);
}
