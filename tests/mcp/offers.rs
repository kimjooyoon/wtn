use super::*;

#[test]
fn cursor_reads_remaining_offers() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-pages-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let mut ledger = String::from("deposit ann 1000\n");
    for i in 0..51 {
        ledger.push_str(&format!("offer p{i} ann 5\n"));
    }
    fs::write(dir.0.join("market.deals"), ledger).unwrap();
    for (name, mut args, field) in [("offers", json!({}), "offers"), ("balance", json!({"who":"ann"}), "held")] {
        for n in [50, 1] {
            let r = session(&dir.0, &[], vec![(name, args.clone())]);
            let page = &r[0]["result"]["structuredContent"];
            assert_eq!(page[field].as_array().map(Vec::len), Some(n), "{r:?}");
            args["cursor"] = page["next_cursor"].clone();
            assert_eq!(args["cursor"].is_null(), n == 1);
        }
    }
}

#[test]
fn offer_ids_feed_a_watch_and_resume_at_full_page_cursors() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-id-pages-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let mut ledger = String::from("deposit ann 1000000\n");
    let prefix = "가".repeat(165);
    for i in 0..2100 {
        ledger.push_str(&format!("offer {}{i:04} ann 5\n", prefix));
    }
    fs::write(&path, &ledger).unwrap();
    let compact = ("offers", json!({"ids_only":true,"revision":"latest"}));
    let replies =
        session(&dir.0, &[], vec![compact, ("offers", json!({"ids_only":false})), ("offers", json!({"ids_only":1}))]);
    let first = &replies[0]["result"]["structuredContent"];
    let full = &replies[1]["result"]["structuredContent"];
    assert!(replies[2]["result"]["isError"] == true || replies[2].get("error").is_some());
    let page = first["ids"].as_str().unwrap();
    assert_eq!(page.len(), 2088 * 500 - 1);
    assert!(first.get("offers").is_none());
    assert_eq!(full["offers"].as_array().unwrap().len(), 50);
    let replies = session(
        &dir.0,
        &[],
        vec![
            ("watch_phases", json!({"ids":page})),
            ("offers", json!({"cursor": first["next_cursor"],"revision":first["revision"]})),
            ("offers", json!({"ids_only":true,"cursor":full["next_cursor"]})),
        ],
    );
    let answer = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(answer(0)["codes"].as_str().unwrap().len(), 2088);
    assert_eq!(answer(1)["offers"].as_array().unwrap().len(), 12);
    assert_eq!(answer(1)["offers"][0]["claim"], format!("{}2088", prefix));
    assert_eq!(
        answer(2)["ids"].as_str().unwrap(),
        (50..2100).map(|i| format!("{}{i:04}", prefix)).collect::<Vec<_>>().join(" ")
    );
    assert!(answer(2)["next_cursor"].is_null());
}

#[test]
fn offer_id_pages_bound_watch_count_and_detect_drift() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-id-count-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let start = ("offers", json!({"ids_only":true,"revision":"latest"}));
    let mut ledger = String::from("deposit ann 1000000\n");
    fs::write(&path, &ledger).unwrap();
    let empty = session(&dir.0, &[], vec![start.clone()]);
    assert_eq!(empty[0]["result"]["structuredContent"]["ids"], "");
    for i in 0..32769 {
        ledger.push_str(&format!("offer x{i:05} ann 5\n"));
    }
    fs::write(&path, &ledger).unwrap();
    let first = session(&dir.0, &[], vec![start]);
    let page = &first[0]["result"]["structuredContent"];
    assert_eq!(page["ids"].as_str().unwrap().split(' ').count(), 32768);
    let next = ("offers", json!({"cursor":page["next_cursor"],"revision":page["revision"],"ids_only":true}));
    let last = session(&dir.0, &[], vec![next.clone()]);
    assert_eq!(last[0]["result"]["structuredContent"]["ids"], "x32768");
    assert!(last[0]["result"]["structuredContent"]["next_cursor"].is_null());
    ledger.push_str("cancel x32768 ann\n");
    fs::write(&path, ledger).unwrap();
    let stale = session(&dir.0, &[], vec![next]);
    assert!(stale[0]["result"]["content"][0]["text"].as_str().unwrap().contains("ledger_changed"));
}

#[test]
fn offer_changes_reconcile_snapshot_appends_and_reject_lost_sessions() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-offer-changes-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    fs::write(&path, "deposit p 100000\noffer old p 10\n").unwrap();
    let start = ("offer_changes", json!({}));
    let initial = session(&dir.0, &[], vec![start.clone()]);
    let rev = &initial[0]["result"]["structuredContent"]["revision"];
    let poll = ("offer_changes", json!({"since":rev}));
    let out = session_after(
        &dir.0,
        &[],
        vec![
            poll.clone(),
            start.clone(),
            ("offers", json!({"ids_only":true,"revision":format!("snapshot-{}",rev.as_str().unwrap())})),
            ("watch_phases", json!({"ids":"old"})),
            ("offer_changes", json!({"since":"wrong"})),
            poll.clone(),
            poll,
            ("offer_changes", json!({"since":null})),
            start,
        ],
        |i| {
            if i == 1 {
                writeln!(
                    fs::OpenOptions::new().append(true).open(&path).unwrap(),
                    "offer 한글 p 20\ncancel old p\noffer gone p 10\ncancel gone p\noffer new p 5"
                )
                .unwrap();
            }
        },
    );
    let page = |i: usize| &out[i]["result"]["structuredContent"];
    assert_eq!(page(1), &json!({"revision":rev,"added":[],"removed":[]}));
    assert_eq!(page(2)["ids"], "old");
    assert_eq!(page(5)["added"], json!(["new", "한글"]));
    assert_eq!(page(5)["removed"], json!(["old"]));
    assert_eq!(page(5)["revision"], page(3)["revision"]);
    for i in [0, 4, 6] {
        assert!(out[i]["result"]["content"][0]["text"].as_str().unwrap().contains("offer_watch_expired"));
    }
    assert_eq!(out[7]["error"]["code"], -32602);
    assert_eq!(page(8)["added"], json!([]));
    assert_eq!(page(8)["revision"], page(5)["revision"]);
}

#[test]
fn offer_changes_rank_only_arrivals_and_invalid_options_do_not_drain_the_watch() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-arrivals-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let hash = format!("sha256-{}", deals::hash(b"x"));
    let other = format!("sha256-{}", deals::hash(b"y"));
    fs::write(&path,format!("deposit p 5000\ndeposit maker 100\ngrant pool 90\ndeposit pool 10\noffer src p 10 {hash}\nprove src maker 78\noffer old p 500 {hash}\n")).unwrap();
    let start = ("offer_changes", json!({}));
    let initial = session(&dir.0, &[], vec![start.clone()]);
    let rev = &initial[0]["result"]["structuredContent"]["revision"];
    let calls = vec![
        start,
        ("offer_changes", json!({"since":rev,"unit_cost":1})),
        ("offer_changes", json!({"who":"maker"})),
        ("offer_changes", json!({"since":rev,"who":"maker","limit":65})),
        ("offer_changes", json!({"since":rev,"who":"maker","unit_cost":9,"limit":2})),
        ("reuse_top", json!({"who":"maker","unit_cost":9,"limit":1})),
    ];
    let result = session_after(&dir.0, &[], calls, |i| {
        if i == 0 {
            writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(),
            "offer mixed pool 100 {hash}\noffer z p 30 maker {hash}\noffer b p 20 {hash}\noffer a p 20 {hash}\noffer low p 10 {hash}\noffer miss p 100 {other}\noffer self maker 40 {hash}\noffer private p 60 rival {hash}\noffer judge p 90\noffer gone p 99 {hash}\ncancel gone p").unwrap();
        }
    });
    for r in &result[1..3] {
        assert_eq!(r["result"]["isError"], true);
    }
    assert_eq!(result[3]["error"]["code"], -32602);
    let page = &result[4]["result"]["structuredContent"];
    assert_eq!(page["added"], json!(["a", "b", "judge", "low", "miss", "mixed", "private", "self", "z"]));
    assert_eq!(
        page["reuse"],
        json!({"who":"maker","day":0,"unit_cost":9,"matched":2,"scanned":9,"margin":29,"earned":47,
        "items":[{"source":"src","ids":["z","a"],"earned":47,"margin":29,"assigned":1}]})
    );
    assert_eq!(result[5]["result"]["structuredContent"]["items"][0]["ids"], json!(["old"]));
}

#[test]
fn offer_changes_share_one_ranking_across_prices_and_validate_before_consuming() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-offer-prices-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("sha256-{}", deals::hash(b"x"));
    fs::write(&path, format!("deposit p 5000\noffer src p 10 {proof}\nprove src m 78\n")).unwrap();
    let start = ("offer_changes", json!({}));
    let initial = session(&dir.0, &[], vec![start.clone()]);
    let rev = &initial[0]["result"]["structuredContent"]["revision"];
    let invalid = [
        json!({"since":rev,"costs":[0]}),
        json!({"who":"m","costs":[0]}),
        json!({"who":"m","since":rev,"min_margins":[0]}),
        json!({"who":"m","since":rev,"costs":[1],"min_margins":[]}),
        json!({"who":"m","since":rev,"costs":[1,2],"min_margins":[1]}),
        json!({"who":"m","since":rev,"costs":[1],"min_margins":[-1]}),
        json!({"who":"m","since":rev,"costs":[1],"min_margins":[256000000001u64]}),
        json!({"who":"m","since":rev,"costs":[1],"min_margins":null}),
        json!({"who":"m","since":rev,"costs":vec![1;257]}),
    ];
    let mut calls = vec![start];
    calls.extend(invalid.iter().cloned().map(|args| ("offer_changes", args)));
    calls.push((
        "offer_changes",
        json!({"who":"m","since":rev,"unit_cost":20,"limit":2,"costs":[19,9,9,29,0],"min_margins":[10,29,30,0,47]}),
    ));
    let out = session_after(&dir.0, &[], calls, |i| {
        if i == 0 {
            writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(),
            "offer z p 30 m {proof}\noffer b p 20 {proof}\noffer a p 20 {proof}\noffer private p 90 other {proof}\noffer miss p 40").unwrap();
        }
    });
    for r in &out[1..=invalid.len()] {
        assert_eq!(r["error"]["code"], -32602, "{r}");
    }
    let page = &out.last().unwrap()["result"]["structuredContent"];
    assert_eq!(page["added"], json!(["a", "b", "miss", "private", "z"]));
    assert_eq!(page["reuse"]["matched"], 1);
    assert_eq!(
        page["comparison"],
        json!({
            "orders":[["src","z",28,true],["src","a",19,false]],
            "counts":[1,2,2,0,2],"earned":[28,47,47,0,47],
            "margins":[9,29,29,0,47],"eligible":[false,true,false,false,true]
        })
    );
}
