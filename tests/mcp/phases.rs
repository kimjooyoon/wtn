use super::*;

#[test]
fn phases_match_claims_including_doubt_duplicates_and_missing_ids() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-phases-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let text = "deposit ann 500\ndeposit eve 500\njudge jo\njudge carl\noffer c eve 100 ann\nclaim c ann\ndispute c eve\nrefute c carl\noffer b eve 10\npay eve ann 10 gift\n";
    fs::write(&path, text).unwrap();
    let ids = json!(["c", "missing", "b", "gift", "c"]);
    let poll = |ids: Value| ("phases", json!({"ids":ids}));
    let replies = session(
        &dir.0,
        &[],
        vec![
            poll(ids.clone()),
            ("claims", json!({"ids":ids})),
            poll(json!(vec!["c"; 32768])),
            poll(json!(vec!["c"; 32769])),
            poll(json!([])),
            poll(json!(["c", "bad id"])),
            ("phases", json!({"ids":["c"],"include_text":true})),
        ],
    );
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(0), &json!({"day":0,"phases":["doubted",null,"offered","given","doubted"]}));
    for (i, item) in page(1)["items"].as_array().unwrap().iter().enumerate() {
        assert_eq!(page(0)["phases"][i], item["phase"]);
    }
    assert_eq!(page(2)["phases"], json!(vec!["doubted"; 32768]));
    for invalid in &replies[3..] {
        assert_eq!(invalid["error"]["code"], -32602);
    }
    let latest = ("phases", json!({"ids":["b"],"revision":"latest"}));
    let pin = ("phases", json!({"ids":["b"],"revision":"snapshot"}));
    let r = session(&dir.0, &[], vec![latest.clone(), pin.clone()]);
    let token = &r[1]["result"]["structuredContent"]["revision"];
    let revision = &r[0]["result"]["structuredContent"]["revision"];
    let r = session_after(
        &dir.0,
        &[],
        vec![
            pin,
            ("phases", json!({"ids":["b"],"revision":token})),
            ("phases", json!({"ids":["b"],"revision":revision})),
            latest,
        ],
        |i| {
            if i == 0 {
                writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "cancel b eve").unwrap();
            }
        },
    );
    assert_eq!(r[0]["result"]["structuredContent"], r[1]["result"]["structuredContent"]);
    assert_eq!(r[1]["result"]["structuredContent"]["phases"], json!(["offered"]));
    assert!(r[2]["result"]["content"][0]["text"].as_str().unwrap().starts_with("ledger_changed"));
    assert_eq!(r[3]["result"]["structuredContent"]["phases"], json!(["cancelled"]));
}

#[test]
fn ledger_head_detects_same_day_changes_and_matches_fresh_phases() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-head-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    fs::write(&path, "deposit payer 100\noffer a payer 10\n").unwrap();
    let head = ("ledger_head", json!({}));
    let poll = ("phases", json!({"ids":["a","missing","a"],"revision":"latest"}));
    let replies = session_after(
        &dir.0,
        &[],
        vec![poll.clone(), head.clone(), head.clone(), poll, head, ("ledger_head", json!({"ids":["a"]}))],
        |i| match i {
            1 => writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "cancel a payer").unwrap(),
            3 => writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "day").unwrap(),
            _ => {}
        },
    );
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(0)["phases"], json!(["offered", null, "offered"]));
    assert_eq!(page(3)["phases"], json!(["cancelled", null, "cancelled"]));
    for (i, j) in [(1, 0), (2, 3)] {
        assert_eq!(page(i), &json!({"day":0,"revision":page(j)["revision"]}));
    }
    assert_ne!(page(1)["revision"], page(2)["revision"]);
    assert_ne!(page(2)["revision"], page(4)["revision"]);
    assert_eq!(page(4)["day"], 1);
    assert_eq!(replies[5]["error"]["code"], -32602);
    let check = ("ledger_head", json!({"since":page(4)["revision"]}));
    let checks = session_after(
        &dir.0,
        &[],
        vec![
            check.clone(),
            check.clone(),
            ("ledger_head", json!({"since":"latest"})),
            ("ledger_head", json!({"since":"F".repeat(64)})),
            check,
        ],
        |i| match i {
            0 => writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "deposit payer 1").unwrap(),
            3 => writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "invalid").unwrap(),
            _ => {}
        },
    );
    assert_eq!(checks[0]["result"]["structuredContent"], json!({"unchanged":true}));
    let changed = &checks[1]["result"]["structuredContent"];
    assert_eq!(changed["unchanged"], false);
    assert_eq!(changed["day"], 1);
    assert_ne!(changed["revision"], page(4)["revision"]);
    for reply in &checks[2..4] {
        assert_eq!(reply["error"]["code"], -32602);
    }
    assert_eq!(checks[4]["result"]["isError"], true);
}

#[test]
fn phase_totals_count_positions_and_consume_only_valid_polls() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-phase-counts-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    fs::write(&path, "deposit p 100\noffer j-a p 10\n").unwrap();
    let ids = json!({"prefix":"j-","suffixes":"a b a c"});
    let start = ("watch_phases", json!({"ids":ids,"counts_only":true}));
    let baseline = session(&dir.0, &[], vec![start.clone()]);
    let watch = &baseline[0]["result"]["structuredContent"]["watch"];
    let poll = ("phase_changes", json!({"watch":watch,"counts_only":true}));
    let replies = session_after(
        &dir.0,
        &[],
        vec![
            start,
            ("phases", json!({"ids":["j-a","j-b","j-a","j-c"],"counts_only":true,"revision":"latest"})),
            poll.clone(),
            ("phase_changes", json!({"watch":watch,"counts_only":true,"ranges":true})),
            poll.clone(),
            poll,
            ("phases", json!({"ids":"j-a j-b j-a j-c","counts_only":true})),
            ("phases", json!({"ids":ids,"counts_only":true})),
            ("phases", json!({"ids":ids,"counts_only":1})),
            ("watch_phases", json!({"ids":vec!["j-a";32768],"counts_only":true})),
        ],
        |i| {
            if i == 2 {
                writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "cancel j-a p\noffer j-b p 20")
                    .unwrap();
            }
        },
    );
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    for i in [0, 1, 2] {
        assert_eq!(page(i)["counts"], json!({"missing":2,"offered":2}));
        assert_eq!(page(i)["revision"], page(0)["revision"]);
    }
    assert_eq!(page(2)["watch"], *watch);
    assert_ne!(page(4)["watch"], *watch);
    for i in [4, 6, 7] {
        assert_eq!(page(i)["counts"], json!({"missing":1,"cancelled":2,"offered":1}));
    }
    for i in [0, 1, 2, 4, 6, 7, 9] {
        for field in ["codes", "phases", "legend", "changes"] {
            assert!(page(i).get(field).is_none());
        }
    }
    assert_eq!(page(9)["counts"], json!({"cancelled":32768}));
    assert_eq!(replies[3]["error"]["code"], -32602);
    assert_eq!(replies[8]["error"]["code"], -32602);
    assert!(replies[5]["result"]["content"][0]["text"].as_str().unwrap().starts_with("watch_expired"));
}

#[test]
fn phase_repeat_matches_expanded_order_and_invalid_blocks_keep_the_watch() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-phase-repeat-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    fs::write(&path, "deposit p 100\noffer j-a p 10\n").unwrap();
    let full = ("watch_phases", json!({"ids":"j-a j-b j-a j-b j-a j-b"}));
    let baseline = session(&dir.0, &[], vec![full]);
    let first = &baseline[0]["result"]["structuredContent"];
    let watch = &first["watch"];
    let replies = session_after(
        &dir.0,
        &[],
        vec![
            ("phases", json!({"ids":"j-a j-b","repeat":3})),
            ("phases", json!({"ids":["j-a","j-b"],"repeat":3})),
            ("phases", json!({"ids":"j-a j-b","repeat":16384,"counts_only":true})),
            ("watch_phases", json!({"ids":["j-a","j-b"],"repeat":3})),
            ("watch_phases", json!({"ids":{"prefix":"j-","suffixes":"a b"},"repeat":3})),
            ("watch_phases", json!({"ids":"a b","repeat":16385})),
            ("watch_phases", json!({"ids":"a","repeat":0})),
            ("watch_phases", json!({"ids":"a","repeat":1.5})),
            ("watch_phases", json!({"ids":["a","b"],"repeat":32768})),
            ("watch_phases", json!({"ids":"x".repeat(501),"repeat":2})),
            ("phases", json!({"ids":"x","repeat":null})),
            ("phase_changes", json!({"watch":watch})),
        ],
        |i| {
            if i == 10 {
                writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "offer j-b p 10").unwrap();
            }
        },
    );
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(0)["codes"], first["codes"]);
    assert_eq!(page(1)["phases"], json!(["offered", null, "offered", null, "offered", null]));
    assert_eq!(page(2)["counts"], json!({"missing":16384,"offered":16384}));
    assert_eq!(page(3)["phases"], page(1)["phases"]);
    assert_eq!(page(3)["watch"], *watch);
    assert_eq!(page(4), first);
    for r in &replies[5..11] {
        assert_eq!(r["error"]["code"], -32602);
    }
    assert_eq!(page(11)["changes"], json!({"offered":[1,3,5]}));
}

#[test]
fn repeated_phase_arrays_preserve_order_counts_and_text() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-phase-rows-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    fs::write(dir.0.join("market.deals"), "deposit p 100\noffer a p 10\n").unwrap();
    let ids = json!(["a", "미등록", "a", "b"]);
    let replies = session(
        &dir.0,
        &[],
        vec![
            ("phases", json!({"ids":ids,"repeat":8192,"revision":"latest"})),
            ("watch_phases", json!({"ids":ids,"repeat":8192,"with_counts":true})),
            ("phases", json!({"ids":ids,"repeat":8193})),
            ("watch_phases", json!({"ids":"a 미등록 a b","repeat":8192,"with_counts":true})),
        ],
    );
    for reply in &replies[..2] {
        let result = &reply["result"];
        let page = &result["structuredContent"];
        assert_eq!(serde_json::from_str::<Value>(result["content"][0]["text"].as_str().unwrap()).unwrap(), *page);
        assert_eq!(page["phases"], json!((0..32768).map(|i| (i % 2 == 0).then_some("offered")).collect::<Vec<_>>()));
        assert!(page["revision"].is_string());
    }
    assert_eq!(replies[1]["result"]["structuredContent"]["counts"], json!({"offered":16384,"missing":16384}));
    assert_eq!(replies[2]["error"]["code"], -32602);
    let compact = &replies[3]["result"]["structuredContent"];
    let array = &replies[1]["result"]["structuredContent"];
    assert_eq!(compact["watch"], array["watch"]);
    assert_eq!(compact["counts"], array["counts"]);
    assert_eq!(compact["codes"], "AB".repeat(16384));
}

#[test]
fn phase_windows_share_one_revision_and_preserve_overlapping_rows() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-phase-windows-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    fs::write(&path, "deposit p 100\noffer j08 p 10\noffer j14 p 10\n").unwrap();
    let ids = json!({"prefix":"j","first":"08","step":2,"count":6});
    let call = |rev: &str| {
        ("phases", json!({"ids":ids,"windows":[[0,6],[1,3],[0,3,2],[5,1],[1,3]],"repeat":2,"revision":rev}))
    };
    let first = session(&dir.0, &[], vec![call("snapshot"), call("latest")]);
    let token = first[0]["result"]["structuredContent"]["revision"].as_str().unwrap();
    let rev = first[1]["result"]["structuredContent"]["revision"].as_str().unwrap();
    let result = session_after(&dir.0, &[], vec![call("snapshot"), call(token), call(rev), call("latest")], |i| {
        if i == 0 {
            writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "cancel j08 p").unwrap();
        }
    });
    let page = |i: usize| &result[i]["result"]["structuredContent"];
    assert_eq!(page(0), page(1));
    assert_eq!(page(0)["columns"], json!(["offered", "missing"]));
    assert_eq!(page(0)["rows"], json!([[4, 8], [2, 4], [2, 4], [0, 2], [2, 4]]));
    assert!(result[2]["result"]["content"][0]["text"].as_str().unwrap().starts_with("ledger_changed"));
    assert_eq!(page(3)["columns"], json!(["cancelled", "missing", "offered"]));
    assert_eq!(page(3)["rows"][0], json!([2, 8, 2]));
    let mut cases = vec![("phases", json!({"ids":ids,"windows":vec![[0,1];256]}))];
    for windows in [
        json!([]),
        json!(vec![[0, 1]; 257]),
        json!([[0, 1], [0, 4, 2]]),
        json!([[6, 1]]),
        json!([[0, 0]]),
        json!([[0, 1, 0]]),
        json!([[-1, 2]]),
        json!([[0, 1, 1, 1]]),
        json!([[u64::MAX, 1]]),
        json!([[0, u64::MAX]]),
        json!([[0, 1, u64::MAX]]),
        json!([null]),
    ] {
        cases.push(("phases", json!({"ids":ids,"windows":windows})));
    }
    cases.push(("phases", json!({"ids":["j08"],"windows":[[0,1]]})));
    cases.push(("phases", json!({"ids":ids,"windows":[[0,1]],"counts_only":false})));
    let replies = session(&dir.0, &[], cases);
    assert_eq!(replies[0]["result"]["structuredContent"]["rows"].as_array().unwrap().len(), 256);
    for r in &replies[1..] {
        assert_eq!(r["error"]["code"], -32602, "{r}");
    }
}

#[test]
fn phase_totals_observe_revisions_and_retained_ledgers() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-totals-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    fs::write(&path, "deposit p 100\noffer a p 10\n").unwrap();
    let all = |args| ("phase_totals", args);
    let first = session(&dir.0, &[], vec![all(json!({"revision":"latest"}))]);
    let rev = &first[0]["result"]["structuredContent"]["revision"];
    assert_eq!(rev.as_str().unwrap().len(), 64);
    let replies = session_after(
        &dir.0,
        &[],
        vec![
            all(json!({"revision":"snapshot"})),
            all(json!({"revision":format!("snapshot-{}",rev.as_str().unwrap())})),
            all(json!({"revision":rev})),
            all(json!({})),
            all(json!({"ids":["a"]})),
        ],
        |i| {
            if i == 0 {
                writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "cancel a p").unwrap()
            }
        },
    );
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(0)["counts"], json!({"offered":1}));
    assert_eq!(page(0), page(1));
    assert!(replies[2]["result"]["content"][0]["text"].as_str().unwrap().starts_with("ledger_changed"));
    assert_eq!(page(3), &json!({"day":0,"counts":{"cancelled":1}}));
    assert_eq!(replies[4]["error"]["code"], -32602);
}

#[test]
fn phase_runs_round_trip_arrays_ranges_repeats_and_missing_jobs() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-phase-runs-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let mut text = String::from("deposit p 10000\n");
    for i in 64..192 {
        text += &format!("offer j{i:05} p 5\n");
    }
    fs::write(dir.0.join("market.deals"), text).unwrap();
    let range = json!({"prefix":"j","first":"00000","count":32768});
    let array: Vec<_> = (0..256).map(|i| format!("j{i:05}")).collect();
    let replies = session(
        &dir.0,
        &[],
        vec![
            ("phases", json!({"ids":range,"runs":true,"revision":"latest"})),
            ("phases", json!({"ids":{"prefix":"j","first":"00000","count":256},"runs":true,"revision":"latest"})),
            ("phases", json!({"ids":array,"runs":true,"repeat":2})),
            ("phases", json!({"ids":array.join(" "),"runs":true,"repeat":2})),
            ("phases", json!({"ids":["j00064","none"],"repeat":64,"runs":true})),
            ("phases", json!({"ids":"j00064 none","repeat":64})),
            ("phases", json!({"ids":range,"runs":true,"counts_only":true})),
            ("phases", json!({"ids":range,"runs":true,"windows":[[1,10]]})),
            ("phases", json!({"ids":{"poll":"0".repeat(64)},"runs":true})),
        ],
    );
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(0)["ends"], json!([64, 192, 32768]));
    assert_eq!(page(0)["legend"], json!({"A":null,"B":"offered"}));
    assert_eq!(page(0)["codes"], "ABA");
    assert_eq!(page(1)["ends"], json!([64, 192, 256]));
    assert_eq!(page(0)["revision"], page(1)["revision"]);
    assert_eq!(page(2), page(3));
    assert_eq!(page(2)["ends"], json!([64, 192, 320, 448, 512]));
    assert_eq!(page(2)["codes"], "ABABA");
    assert_eq!(page(4), page(5));
    for r in &replies[6..] {
        assert_eq!(r["error"]["code"], -32602);
    }
}
