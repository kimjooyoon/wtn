use super::*;

#[test]
fn exact_batches_require_the_floor_and_revision_and_settle_multiple_sources_once() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-exact-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let x = format!("sha256-{}", deals::hash(b"x"));
    let y = format!("sha256-{}", deals::hash(b"y"));
    let rule = format!("check-{}", deals::hash(b"has x"));
    let data = format!(
        "check 6861732078\ndeposit p 2000\ndeposit m 500\ngrant pool 90\ndeposit pool 10\noffer a p 10 {x}\nprove a m 78\noffer b p 10 {y}\nprove b m 79\noffer c p 10 {rule}\nprove c m 78\noffer wide p 300 {rule}\noffer private p 110 rival {x}\noffer mine m 110 {x}\noffer mixed pool 100 {x}\noffer best p 20 m {y}\noffer zero p 10 {x}\n"
    );
    fs::write(&path, &data).unwrap();
    let run = |calls| session(&dir.0, &["--as", "m"], calls);
    let query = ("reuse_exact", json!({"unit_cost":9,"min_margin":11}));
    let preview = run(vec![query.clone()])[0]["result"]["structuredContent"].clone();
    assert_eq!(preview["status"], "preview");
    assert_eq!(preview["eligible"], true);
    assert_eq!(preview["ids"], json!(["best", "mixed"]));
    assert_eq!(preview["sources"], json!(["b", "a"]));
    assert_eq!(preview["earned"], 29);
    assert_eq!(preview["free"], 85);
    assert_eq!(preview["margin"], 11);
    let commit =
        |margin| ("reuse_exact", json!({"unit_cost":9,"min_margin":margin,"commit_revision":preview["revision"]}));
    let rejected = run(vec![
        commit(12),
        ("reuse_exact", json!({"unit_cost":9,"min_margin":1,"commit_revision":"latest"})),
        ("reuse_exact", json!({"unit_cost":0,"min_margin":0,"limit":257})),
    ]);
    assert_eq!(rejected[0]["result"]["isError"], true);
    for r in &rejected[1..] {
        assert_eq!(r["error"]["code"], -32602);
    }
    for options in [&[][..], &["--sponsor", "m"][..]] {
        assert_eq!(session(&dir.0, options, vec![commit(11)])[0]["error"]["code"], -32602);
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), data);
    let paid = run(vec![
        commit(11),
        commit(11),
        ("ledger_head", json!({})),
        ("earnings", json!({"who":"m","ids":preview["ids"],"cost":18})),
        query,
    ]);
    let get = |i: usize| &paid[i]["result"]["structuredContent"];
    assert_eq!(get(0)["status"], "paid");
    assert_eq!(paid[1]["result"]["isError"], true);
    assert_eq!(get(0)["next_revision"], get(2)["revision"]);
    for field in ["earned", "free", "gross", "net", "fee", "cost", "margin"] {
        assert_eq!(get(0)[field], get(3)[field]);
    }
    assert_eq!(get(4)["eligible"], false);
    assert_eq!(fs::read_to_string(path).unwrap(), format!("{data}reuse best m b\nreuse mixed m a\n"));
}

#[test]
fn signed_exact_writers_cannot_advance_to_the_next_order_on_retry() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-exact-race-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let hash = format!("sha256-{}", deals::hash(b"x"));
    for args in [
        ["key", "buyer"],
        ["key", "maker"],
        ["add", "deposit buyer 100"],
        ["add", &format!("offer src buyer 10 {hash}")],
        ["add", "prove src maker 78"],
        ["add", &format!("offer a buyer 10 {hash}")],
        ["add", &format!("offer b buyer 10 {hash}")],
    ] {
        let out = Command::new(crate::archive::artifact("archive_market"))
            .arg(&dir.0)
            .args(args)
            .env("LINES_CACHE", dir.0.join("setup"))
            .env("LINES_KEYS", dir.0.join("keys"))
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    }
    let rev =
        crate::historical_session(&dir.0, &[], vec![("ledger_head", json!({}))])[0]["result"]["structuredContent"]["revision"].clone();
    let submit = || {
        crate::historical_session(
            &dir.0,
            &["--as", "maker"],
            vec![("reuse_exact", json!({"unit_cost":0,"min_margin":1,"limit":1,"commit_revision":rev}))],
        )
        .remove(0)
    };
    let pair = std::thread::scope(|s| {
        let t = s.spawn(submit);
        [submit(), t.join().unwrap()]
    });
    assert_eq!(pair.iter().filter(|r| r["result"]["structuredContent"]["status"] == "paid").count(), 1, "{pair:?}");
    assert_eq!(pair.iter().filter(|r| r["result"]["isError"] == true).count(), 1);
    assert_eq!(
        fs::read_to_string(dir.0.join("market.deals"))
            .unwrap()
            .lines()
            .filter(|l| l.starts_with("reuse ") && l.contains(" ~"))
            .count(),
        1
    );
}

#[test]
fn compact_exact_checks_the_whole_event_budget_before_publication() {
    use std::fmt::Write as _;
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-budget-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let x = format!("sha256-{}", deals::hash(b"x"));
    let mut text = format!("deposit p 1000000\noffer s p 10 {x}\nprove s m 78\n");
    for n in 0..4097 {
        writeln!(text, "offer {n:0245} p 20 {x}").unwrap();
    }
    fs::write(&path, &text).unwrap();
    let run = |calls| session(&dir.0, &["--as", "m"], calls);
    let query = |limit: usize| json!({"compact":true,"limit":limit,"unit_cost":2,"min_margin":69632});
    let preview = run(vec![("reuse_exact", query(4096))])[0]["result"]["structuredContent"].clone();
    assert_eq!(preview["margin"], 69632);
    assert_eq!(preview["eligible"], true);
    assert_eq!(preview["ids"].as_str().unwrap().split(' ').count(), 4096);
    assert_eq!(preview["sources"], vec!["s"; 4096].join(" "));
    let mut bounded = query(32768);
    bounded["max_event_bytes"] = json!(1048576);
    bounded["prepare"] = json!(true);
    let sized = run(vec![("reuse_exact", bounded)]);
    let sized = &sized[0]["result"]["structuredContent"];
    assert_eq!(sized["event_bytes"], 1048576);
    assert_eq!(sized["next_event_bytes"], 256);
    assert_eq!(sized["ids"], preview["ids"]);
    assert_eq!(sized["margin"], preview["margin"]);
    assert!(sized["ticket"].is_string());
    let commit = |n| {
        let mut args = query(n);
        args["commit_revision"] = preview["revision"].clone();
        ("reuse_exact", args)
    };
    let mut high = commit(4096);
    high.1["min_margin"] = json!(69633);
    let rejected = run(vec![("reuse_exact", query(4097)), commit(4097), high, ("reuse_exact", query(32769))]);
    for r in &rejected[..2] {
        assert!(r["result"]["content"][0]["text"].as_str().unwrap().contains("limit 4096"));
    }
    assert_eq!(rejected[2]["result"]["isError"], true);
    assert_eq!(rejected[3]["error"]["code"], -32602);
    assert_eq!(fs::read_to_string(&path).unwrap(), text);
    let replies = run(vec![
        commit(4096),
        commit(4096),
        ("earnings", json!({"who":"m","ids":preview["ids"],"cost":preview["cost"]})),
        ("reuse_exact", query(1)),
    ]);
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(0)["status"], "paid");
    assert_eq!(page(0)["ids"], preview["ids"]);
    assert_eq!(page(0)["sources"], preview["sources"]);
    assert_eq!(replies[1]["result"]["isError"], true);
    assert_eq!(page(2)["codes"], "A".repeat(4096));
    assert_eq!(page(2)["legend"]["A"], "paid");
    assert_eq!(page(2)["margin"], preview["margin"]);
    assert_eq!(page(3)["ids"], format!("{:0245}", 4096));
    assert_eq!(fs::metadata(&path).unwrap().len() as usize, text.len() + 1024 * 1024);
}

#[test]
fn exact_candidates_never_expand_to_the_whole_market() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-subset-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let x = format!("sha256-{}", deals::hash(b"x"));
    let y = format!("sha256-{}", deals::hash(b"y"));
    let rule = format!("check-{}", deals::hash(b"has x"));
    let data = format!(
        "check 6861732078\ndeposit p 2000\ndeposit m 500\noffer a p 10 {x}\nprove a m 78\noffer b p 10 {y}\nprove b m 79\noffer c p 10 {rule}\nprove c m 78\noffer outside p 500 {x}\noffer wide p 300 {rule}\noffer private p 110 rival {x}\noffer mine m 110 {x}\noffer gone p 90 {x}\ncancel gone p\noffer z p 20 {x}\noffer j p 20 {x}\noffer k p 30 m {y}\noffer zero p 10 {x}\n"
    );
    fs::write(&path, &data).unwrap();
    let run = |calls| session(&dir.0, &["--as", "m"], calls);
    let query = |ids: Value| ("reuse_exact", json!({"candidates":ids,"unit_cost":9,"limit":2,"min_margin":1}));
    let scoped = query(json!(["z", "private", "wide", "gone", "mine", "k", "unknown", "zero", "j", "a"]));
    let mut many: Vec<_> = (0..1024).map(|i| format!("missing{i}")).collect();
    let res = run(vec![scoped.clone(), query(json!([])), query(json!(many))]);
    let preview = &res[0]["result"]["structuredContent"];
    assert_eq!(preview["ids"], json!(["k", "j"]));
    assert_eq!(preview["sources"], json!(["b", "a"]));
    assert_eq!(preview["scanned"], 10);
    for r in &res[1..] {
        assert_eq!(r["result"]["structuredContent"]["eligible"], false);
    }
    many.push("j".into());
    let commit = |ids| {
        let mut call = query(ids);
        call.1["commit_revision"] = preview["revision"].clone();
        call
    };
    let bad = run(vec![
        commit(json!(null)),
        commit(json!(["j", "j"])),
        commit(json!(many)),
        commit(json!(["a b"])),
        commit(json!([])),
    ]);
    for r in &bad[..4] {
        assert_eq!(r["error"]["code"], -32602);
    }
    assert_eq!(bad[4]["result"]["isError"], true);
    assert_eq!(fs::read_to_string(&path).unwrap(), data);
    let pay = commit(scoped.1["candidates"].clone());
    let paid = run(vec![pay.clone(), pay]);
    assert_eq!(paid[0]["result"]["structuredContent"]["ids"], preview["ids"]);
    assert_eq!(paid[1]["result"]["isError"], true);
    assert_eq!(fs::read_to_string(&path).unwrap(), format!("{data}reuse k m b\nreuse j m a\n"));
}

#[test]
fn prepared_exact_is_scoped_consumed_and_pinned_to_the_reviewed_revision() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-ticket-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let x = format!("sha256-{}", deals::hash(b"x"));
    let data = format!("deposit p 500\noffer a p 10 {x}\nprove a m 78\noffer outside p 100 {x}\noffer j p 20 {x}\n");
    fs::write(&path, &data).unwrap();
    let run = |calls| session(&dir.0, &["--as", "m"], calls);
    let prepare = |floor| ("reuse_exact", json!({"prepare":true,"unit_cost":2,"min_margin":floor,"candidates":["j"]}));
    let preview = run(vec![prepare(17)])[0]["result"]["structuredContent"].clone();
    assert_eq!(preview["ids"], json!(["j"]));
    assert_eq!(preview["margin"], 17);
    let pay = ("commit_exact", json!({"ticket":preview["ticket"]}));
    let invalid = run(vec![
        pay.clone(),
        prepare(17),
        prepare(18),
        pay.clone(),
        prepare(16),
        pay.clone(),
        ("commit_exact", json!({"ticket":preview["ticket"],"ids":["outside"]})),
        ("reuse_exact", json!({"prepare":true,"unit_cost":2,"min_margin":0,"commit_revision":preview["revision"]})),
    ]);
    for i in [0, 3, 5] {
        assert_eq!(invalid[i]["result"]["isError"], true);
    }
    assert!(invalid[2]["result"]["structuredContent"].get("ticket").is_none());
    for i in [6, 7] {
        assert_eq!(invalid[i]["error"]["code"], -32602);
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), data);
    let paid = run(vec![prepare(17), ("commit_exact", json!({"ticket":"wrong"})), pay.clone(), pay]);
    assert_eq!(paid[1]["result"]["isError"], true);
    let receipt = &paid[2]["result"]["structuredContent"];
    assert_eq!(receipt["status"], "paid");
    assert_eq!(receipt["ticket"], preview["ticket"]);
    assert_ne!(receipt["next_revision"], preview["revision"]);
    assert_eq!(paid[3]["result"]["isError"], true);
    let before = format!("{data}reuse j m a\n");
    assert_eq!(fs::read_to_string(&path).unwrap(), before);
    let all = ("reuse_exact", json!({"prepare":true,"unit_cost":2,"min_margin":1}));
    let ticket = run(vec![all.clone()])[0]["result"]["structuredContent"]["ticket"].clone();
    let submit = ("commit_exact", json!({"ticket":ticket}));
    let changed = format!("{before}deposit p 1\n");
    let stale = session_after(&dir.0, &["--as", "m"], vec![all, submit.clone(), submit], |i| {
        if i == 0 {
            fs::write(&path, &changed).unwrap()
        }
    });
    for (i, code) in [(1, "ledger_changed"), (2, "preview_expired")] {
        assert!(stale[i]["result"]["content"][0]["text"].as_str().unwrap().starts_with(code));
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), changed);
}

#[test]
fn prepared_exact_earnings_match_the_post_commit_ledger_with_mixed_funding() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-receipt-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let x = format!("sha256-{}", deals::hash(b"x"));
    let y = format!("sha256-{}", deals::hash(b"y"));
    let data = format!(
        "deposit p 500\ngrant pool 90\ndeposit pool 10\noffer a p 10 {x}\nprove a m 78\noffer b p 10 {y}\nprove b m 79\noffer outside p 100 {x}\noffer 혼합 pool 100 {x}\noffer j p 20 m {y}\n"
    );
    fs::write(&path, &data).unwrap();
    let run = |calls| session(&dir.0, &["--as", "m"], calls);
    let prepare = ("reuse_exact", json!({"prepare":true,"unit_cost":9,"min_margin":11,"candidates":["혼합","j"]}));
    let preview = run(vec![prepare.clone()])[0]["result"]["structuredContent"].clone();
    assert_eq!(preview["ids"], json!(["j", "혼합"]));
    let ticket = &preview["ticket"];
    let pay = ("commit_exact", json!({"ticket":ticket,"with_earnings":true}));
    let result = run(vec![
        prepare,
        ("commit_exact", json!({"ticket":ticket,"with_earnings":"true"})),
        ("commit_exact", json!({"ticket":ticket,"with_earnings":true,"cost":0})),
        pay.clone(),
        pay,
    ]);
    for r in &result[1..3] {
        assert_eq!(r["error"]["code"], -32602);
    }
    let paid = &result[3]["result"]["structuredContent"];
    assert_eq!(paid["status"], "paid");
    assert!(paid.get("earnings_error").is_none());
    assert_eq!(result[4]["result"]["isError"], true);
    let separate =
        run(vec![("earnings", json!({"who":"m","ids":"j 혼합","cost":18,"revision":paid["next_revision"]}))]);
    let receipt = &paid["earnings"];
    assert_eq!(receipt, &separate[0]["result"]["structuredContent"]);
    assert_eq!(receipt["codes"], "AA");
    assert_eq!(receipt["legend"], json!({"A":"paid"}));
    assert_eq!(receipt["free"], 85);
    assert_eq!(receipt["margin"], 11);
    assert_eq!(receipt["revision"], paid["next_revision"]);
    assert_eq!(fs::read_to_string(&path).unwrap(), format!("{data}reuse j m b\nreuse 혼합 m a\n"));
}

#[test]
fn mixed_width_exact_previews_keep_the_same_events_in_both_encodings() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-exact-widths-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let x = format!("sha256-{}", deals::hash(b"x"));
    let y = format!("sha256-{}", deals::hash(b"y"));
    let source = format!("{}yz", "가".repeat(166));
    let long = "r".repeat(500);
    let data = format!(
        "deposit p 5000\noffer s p 10 {x}\nprove s m 78\noffer {source} p 10 {y}\nprove {source} m 79\noffer b p 20 {y}\noffer {long} p 40 {x}\noffer 한글 p 30 {y}\n"
    );
    fs::write(&path, &data).unwrap();
    let preview = |compact| ("reuse_exact", json!({"unit_cost":2,"min_margin":1,"compact":compact,"prepare":true}));
    let replies = session(&dir.0, &["--as", "m"], vec![preview(false), preview(true)]);
    let array = &replies[0]["result"]["structuredContent"];
    let compact = &replies[1]["result"]["structuredContent"];
    assert_eq!(array["ids"], json!([long, "한글", "b"]));
    assert_eq!(array["sources"], json!(["s", source, source]));
    assert_eq!(compact["ids"], format!("{long} 한글 b"));
    assert_eq!(compact["sources"], format!("s {source} {source}"));
    assert_eq!(array["ticket"], compact["ticket"]);
    let paid = session(
        &dir.0,
        &["--as", "m"],
        vec![preview(false), ("commit_exact", json!({"ticket":compact["ticket"],"with_earnings":true}))],
    );
    assert_eq!(paid[1]["result"]["structuredContent"]["earnings"]["margin"], 79);
    assert_eq!(
        fs::read_to_string(path).unwrap(),
        format!("{data}reuse {long} m s\nreuse 한글 m {source}\nreuse b m {source}\n")
    );
}
