use super::*;

#[test]
fn paid_source_discovery_and_delivery_preserve_proof_identity_and_the_floor() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-paid-source-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let rule = format!("check-{}", deals::hash(b"has x"));
    let hash = format!("sha256-{}", deals::hash(b"x"));
    let mut data = format!(
        "check 6861732078\ndeposit p 50000\ngrant free 15\ndeposit maker 100\noffer src p 10 {rule}\nprove src maker 78\noffer old p 10 {rule}\nprove old rival 78\noffer mine maker 10 {rule}\noffer private p 10 rival {rule}\noffer a p 11 maker {rule}\noffer b free 15 {rule}\noffer c p 5 {rule}\noffer gone p 6 {rule}\ncancel gone p\n"
    );
    for i in 0..256 {
        data += &format!("offer miss{i} p 50 {hash}\n");
    }
    fs::write(&path, &data).unwrap();
    let find = |source| ("match_paid", json!({"who":"maker","source":source}));
    let send = |src, ids: Value, n| ("reuse_many", json!({"source":src,"ids":ids,"min_total_earned":n}));
    let ids = json!(["a", "b"]);
    let give = send("src", ids.clone(), 10);
    let run = |opts: &[&str], calls| session(&dir.0, opts, calls);
    let read = run(&[], vec![find("src"), find("old"), find("a"), find("missing"), give.clone()]);
    let first = &read[0]["result"]["structuredContent"];
    assert_eq!(first["scanned"], 256);
    assert_eq!(first["items"], json!([]));
    assert!(first["next_cursor"].is_string());
    assert!(read[1..4].iter().all(|r| r["result"]["isError"] == true));
    assert_eq!(read[4]["error"]["code"], -32602);
    let rest =
        |min| ("match_paid", json!({"who":"maker","source":"src","cursor":first["next_cursor"],"min_earned":min}));
    let page = run(&["--sponsor", "p"], vec![rest(0), rest(5), give.clone()]);
    let all = &page[0]["result"]["structuredContent"];
    assert_eq!(all["source"], "src");
    assert_eq!(all["items"].as_array().unwrap().len(), 3);
    assert_eq!(all["earned"], 14);
    assert!(all["next_cursor"].is_null());
    let filtered = &page[1]["result"]["structuredContent"]["items"];
    assert_eq!(filtered.as_array().unwrap().len(), 1);
    assert_eq!(filtered[0]["id"], "a");
    assert_eq!(page[2]["error"]["code"], -32602);
    let maker = &["--as", "maker"][..];
    let bad = run(
        maker,
        vec![
            send("src", ids.clone(), 11),
            send("old", ids.clone(), 0),
            send("a", ids.clone(), 0),
            send("src", json!(["a", "miss0"]), 0),
            send("src", json!(["a", "gone"]), 0),
            send("src", json!(["a", "a"]), 0),
            send("src", json!(["a", "mine"]), 0),
            send("src", json!(["a", "private"]), 0),
            send("src", json!(vec!["a"; 65]), 0),
            send("src\nday", ids.clone(), 0),
            ("reuse_many", json!({"source":"src","ids":ids,"text":"x"})),
            ("reuse_many", json!({"source":"src","ids":ids,"who":"rival"})),
        ],
    );
    assert!(bad[..8].iter().all(|r| r["result"]["isError"] == true));
    assert!(bad[8..].iter().all(|r| r["error"]["code"] == -32602));
    assert_eq!(fs::read_to_string(&path).unwrap(), data);
    let paid = run(maker, vec![give.clone(), give, ("reuse_many", json!({"source":"a","ids":["c"]}))]);
    assert_eq!(
        paid[0]["result"]["structuredContent"],
        json!({"ids":ids,"source":"src","who":"maker","status":"paid","gross":26,"fee":2,"net":24,"free":14,"earned":10})
    );
    assert_eq!(paid[1]["result"]["isError"], true);
    assert_eq!(paid[2]["result"]["structuredContent"]["earned"], 4);
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        format!("{data}reuse a maker src\nreuse b maker src\nreuse c maker a\n")
    );
    let replay = run(maker, vec![("read", json!({"id":"c"})), find("b")]);
    assert_eq!(replay[0]["result"]["structuredContent"]["value"], "x");
    assert_eq!(replay[1]["result"]["structuredContent"]["items"], json!([]));
}

#[test]
fn paid_ids_fit_one_delivery_and_resume_at_order_65() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-paid-ids-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let proof = format!("sha256-{}", deals::hash(b"x"));
    let mut data = format!("deposit p 1000\noffer src p 10 {proof}\nprove src maker 78\n");
    for i in 0..65 {
        data += &format!("offer j{i:02} p 10 {proof}\n");
    }
    fs::write(dir.0.join("market.deals"), data).unwrap();
    let query = |limit, ids| ("match_paid", json!({"source":"src","who":"maker","limit":limit,"ids_only":ids}));
    let r = session(
        &dir.0,
        &[],
        vec![
            query(64, json!(true)),
            query(64, json!(false)),
            query(65, json!(true)),
            query(64, json!(1)),
            ("match_work", json!({"who":"maker","text":"x","limit":51})),
        ],
    );
    let compact = &r[0]["result"]["structuredContent"];
    let full = &r[1]["result"]["structuredContent"];
    assert_eq!(compact["ids"], json!(full["items"].as_array().unwrap().iter().map(|x| &x["id"]).collect::<Vec<_>>()));
    assert!(compact.get("items").is_none());
    assert_eq!(compact["ids"].as_array().unwrap().len(), 64);
    for field in ["scanned", "gross", "fee", "earned", "net", "next_cursor"] {
        assert_eq!(compact[field], full[field]);
    }
    assert!(r[2..].iter().all(|row| row["error"]["code"] == -32602));
    let mut rest = query(64, json!(true));
    rest.1["cursor"] = compact["next_cursor"].clone();
    let replies = session(
        &dir.0,
        &["--as", "maker"],
        vec![
            (
                "reuse_many",
                json!({"source":compact["source"],"ids":compact["ids"],"min_total_earned":compact["earned"]}),
            ),
            rest,
        ],
    );
    assert_eq!(replies[0]["result"]["structuredContent"]["earned"], 576);
    assert_eq!(replies[1]["result"]["structuredContent"]["ids"], json!(["j64"]));
}

#[test]
fn reuse_plan_finds_originals_and_returns_only_eligible_targets_without_a_source_id() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-plan-paid-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let rule = format!("check-{}", deals::hash(b"has x"));
    let hash = format!("sha256-{}", deals::hash(b"x"));
    let missing = format!("sha256-{}", deals::hash(b"y"));
    let mut data = format!(
        "check 6861732078\ndeposit p 50000\ndeposit maker 20\ngrant pool 50\noffer a p 10 {rule}\nprove a maker 78\noffer b p 10 {rule}\nprove b maker 7878\noffer copy p 10 {rule}\nreuse copy maker a\noffer other p 10 {rule}\nprove other rival 78\noffer file p 10 {hash}\nprove file maker 78\noffer private p 11 rival {rule}\noffer self maker 10 {rule}\noffer free pool 50 {rule}\noffer public p 20 {rule}\noffer assigned p 11 maker {rule}\noffer next p 30 {hash}\n"
    );
    for i in 0..256 {
        data += &format!("offer miss{i} p 100 {missing}\n");
    }
    fs::write(&path, &data).unwrap();
    let query = ("reuse_plan", json!({"who":"maker"}));
    let first = session(&dir.0, &[], vec![query.clone(), ("reuse_plan", json!({"who":"maker","source":"a"}))]);
    let page = &first[0]["result"]["structuredContent"];
    assert_eq!(page["scanned"], 256);
    assert_eq!(page["matched"], 0);
    assert!(page["next_cursor"].is_string());
    assert_eq!(first[1]["error"]["code"], -32602);
    let rest = |min| ("reuse_plan", json!({"who":"maker","cursor":page["next_cursor"],"min_earned":min}));
    let result = session(&dir.0, &[], vec![rest(0), rest(1), rest(20)]);
    let get = |i: usize| &result[i]["result"]["structuredContent"];
    assert_eq!(get(0)["matched"], 4);
    assert!(get(0)["next_cursor"].is_null());
    assert_eq!(
        get(0)["items"],
        json!([
            {"source":"b","ids":["free","public","assigned"],"assigned":1,"earned":29},
            {"source":"file","ids":["next"],"assigned":0,"earned":28}
        ])
    );
    assert_eq!(get(1)["items"][0]["ids"], json!(["public", "assigned"]));
    assert_eq!(get(2)["items"], json!([get(0)["items"][1]]));
    assert_eq!(fs::read_to_string(&path).unwrap(), data);
    let ranked = session(&dir.0, &[], vec![("reuse_top", json!({"who":"maker","unit_cost":9,"revision":"latest"}))]);
    let top = &ranked[0]["result"]["structuredContent"];
    assert_eq!(top["matched"], 3);
    assert_eq!(top["margin"], 30);
    assert_eq!(
        top["items"],
        json!([
            {"source":"file","ids":["next"],"assigned":0,"earned":28,"margin":19},
            {"source":"b","ids":["public","assigned"],"assigned":1,"earned":29,"margin":11}
        ])
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), data);
    let group = &top["items"][1];
    let paid = session(
        &dir.0,
        &["--as", "maker"],
        vec![
            ("reuse_many", json!({"source":group["source"],"ids":group["ids"],"min_total_earned":group["earned"]})),
            ("read", json!({"id":"public"})),
            rest(1),
        ],
    );
    assert_eq!(paid[0]["result"]["structuredContent"]["earned"], 29);
    assert_eq!(paid[1]["result"]["structuredContent"]["value"], "xx");
    assert_eq!(paid[2]["result"]["structuredContent"]["matched"], 1);
}

#[test]
fn reuse_plan_resumes_at_the_first_unreturned_order_across_groups() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-plan-65-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let x = deals::hash(b"x");
    let y = deals::hash(b"y");
    let mut data =
        format!("deposit p 1000\noffer a p 10 sha256-{x}\nprove a m 78\noffer b p 10 sha256-{y}\nprove b m 79\n");
    for i in 0..65 {
        let proof = if i % 2 == 0 { &x } else { &y };
        data += &format!("offer j{i:02} p 10 sha256-{proof}\n");
    }
    fs::write(dir.0.join("market.deals"), data).unwrap();
    let run = |args| session(&dir.0, &[], vec![("reuse_plan", args)])[0]["result"]["structuredContent"].clone();
    let a = run(json!({"who":"m"}));
    assert_eq!(a["matched"], 64);
    assert_eq!(a["items"].as_array().unwrap().len(), 2);
    let b = run(json!({"who":"m","cursor":a["next_cursor"]}));
    assert_eq!(b["items"], json!([{"source":"a","ids":["j64"],"earned":9,"assigned":0}]));
    assert!(b["next_cursor"].is_null());
}

#[test]
fn reuse_top_ranks_earned_units_and_keeps_earliest_ties() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-top-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let hash = format!("sha256-{}", deals::hash(b"x"));
    let data = format!(
        "deposit p 1000\ndeposit maker 20\ngrant pool 90\ndeposit pool 10\noffer src p 10 {hash}\nprove src maker 78\noffer mixed pool 100 {hash}\noffer better p 30 maker {hash}\noffer a p 20 {hash}\noffer b p 20 {hash}\noffer low p 10 {hash}\n"
    );
    fs::write(dir.0.join("market.deals"), data).unwrap();
    let replies = session(
        &dir.0,
        &[],
        vec![
            ("reuse_top", json!({"who":"maker","unit_cost":9,"limit":2})),
            ("reuse_top", json!({"who":"maker","unit_cost":28})),
            ("reuse_top", json!({"who":"maker","unit_cost":0,"limit":65})),
            ("reuse_top", json!({"who":"maker"})),
            ("reuse_top", json!({"who":"maker","unit_cost":-1})),
            ("reuse_top", json!({"who":"maker","unit_cost":9})),
        ],
    );
    assert_eq!(
        replies[0]["result"]["structuredContent"]["items"],
        json!([{"source":"src","ids":["better","a"],"earned":47,"margin":29,"assigned":1}])
    );
    assert_eq!(replies[1]["result"]["structuredContent"]["matched"], 0);
    for r in &replies[2..5] {
        assert_eq!(r["error"]["code"], -32602);
    }
    assert_eq!(replies[5]["result"]["structuredContent"]["matched"], 4);
}

#[test]
fn reuse_top_reprices_groups_and_refreshes_on_changes() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-reprice-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let x = format!("sha256-{}", deals::hash(b"x"));
    let y = format!("sha256-{}", deals::hash(b"y"));
    let data = format!(
        "deposit p 1000\ndeposit m 30\noffer sx p 10 {x}\nprove sx m 78\noffer sy p 10 {y}\nprove sy m 79\noffer a p 20 {x}\noffer b p 20 {x}\noffer c p 30 {y}\n"
    );
    fs::write(&path, &data).unwrap();
    let query = |cost| ("reuse_top", json!({"who":"m","unit_cost":cost}));
    let latest = ("reuse_top", json!({"who":"m","unit_cost":0,"revision":"latest"}));
    let rev = session(&dir.0, &[], vec![latest.clone()])[0]["result"]["structuredContent"]["revision"].clone();
    let responses = session_after(
        &dir.0,
        &[],
        vec![
            query(0),
            query(11),
            query(19),
            query(18),
            query(0),
            ("reuse_top", json!({"who":"m","unit_cost":0,"limit":1})),
            ("reuse_top", json!({"who":"other","unit_cost":0})),
            latest.clone(),
            ("reuse_top", json!({"who":"m","unit_cost":0,"revision":rev})),
            latest,
            query(0),
        ],
        |i| {
            if i == 7 {
                fs::write(&path, format!("{data}reuse c m sy\n")).unwrap()
            }
        },
    );
    let get = |i: usize| &responses[i]["result"]["structuredContent"];
    assert_eq!(get(0)["items"][0]["source"], "sx");
    assert_eq!(get(1)["items"][0]["source"], "sy");
    assert_eq!(get(1)["margin"], 33);
    assert_eq!(get(2)["matched"], 1);
    assert_eq!(get(3)["matched"], 3);
    assert_eq!(get(4), get(0));
    assert_eq!(get(5)["matched"], 1);
    assert_eq!(get(6)["matched"], 0);
    assert_eq!(get(7)["matched"], 3);
    assert_eq!(responses[8]["result"]["isError"], true);
    assert_eq!(get(9)["matched"], 2);
    assert_eq!(get(10)["matched"], 2);
    assert!(get(10).get("revision").is_none());
}

#[test]
fn reuse_top_resumes_at_first_match_and_rechecks_skipped_earnings() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-skip-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let hash = format!("sha256-{}", deals::hash(b"x"));
    let miss = format!("sha256-{}", deals::hash(b"y"));
    fs::write(dir.0.join("market.deals"),format!("deposit p 1000\ndeposit m 50\ngrant pool 90\ndeposit pool 10\noffer src p 10 {hash}\nprove src m 78\noffer mixed pool 100 {hash}\noffer miss p 90 m {miss}\noffer mine m 40 {hash}\noffer a p 20 m {hash}\noffer b p 20 {hash}\n")).unwrap();
    let query = |cost, limit| ("reuse_top", json!({"who":"m","unit_cost":cost,"limit":limit,"revision":"latest"}));
    let calls = vec![query(10, 2), query(11, 1), query(9, 3), query(38, 2), query(19, 1), query(18, 2)];
    let answers = session(&dir.0, &[], calls.clone());
    for (r, q) in answers.iter().zip(calls) {
        assert_eq!(r["result"], session(&dir.0, &[], vec![q])[0]["result"]);
    }
    let get = |i: usize| &answers[i]["result"]["structuredContent"];
    assert_eq!(get(0)["matched"], 2);
    assert_eq!(get(1)["items"][0]["ids"], json!(["a"]));
    assert_eq!(get(2)["matched"], 3);
    assert_eq!(get(3)["scanned"], 3);
    assert_eq!(get(4)["matched"], 0);
    assert_eq!(get(5)["matched"], 2);
}

#[test]
fn reuse_top_checks_live_changes_even_after_exhausting_the_market() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-live-reuse-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let x = format!("sha256-{}", deals::hash(b"x"));
    let y = format!("sha256-{}", deals::hash(b"y"));
    fs::write(&path, format!("deposit p 5000\ndeposit m 50\noffer src p 10 {x}\nprove src m 78\noffer z p 100 {y}\n"))
        .unwrap();
    let changes = [
        format!("offer tail p 20 {x}"),
        format!("offer high p 110 {x}"),
        "reuse high m src".into(),
        format!("offer new p 10 {y}\nprove new m 79"),
        "cancel z p".into(),
    ];
    let query = ("reuse_top", json!({"who":"m","unit_cost":2,"revision":"latest"}));
    let replies = session_after(&dir.0, &[], vec![query; changes.len() + 1], |i| {
        if let Some(line) = changes.get(i) {
            writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "{line}").unwrap();
        }
    });
    let get = |i: usize| &replies[i]["result"]["structuredContent"];
    for (i, (scanned, matched)) in [(1, 0), (2, 1), (3, 2), (2, 1), (2, 2), (1, 1)].into_iter().enumerate() {
        assert_eq!(get(i)["scanned"], scanned);
        assert_eq!(get(i)["matched"], matched);
        if i > 0 {
            assert_ne!(get(i)["revision"], get(i - 1)["revision"]);
        }
    }
    assert_eq!(get(2)["items"][0]["ids"], json!(["high", "tail"]));
    assert_eq!(get(4)["items"][0]["source"], "new");
}
