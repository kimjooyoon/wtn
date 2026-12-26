use super::*;

#[test]
fn exact_arrivals_consume_only_a_valid_poll_and_match_explicit_candidates() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-direct-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let x = format!("sha256-{}", deals::hash(b"x"));
    let before = format!("deposit p 5000\noffer src p 10 {x}\nprove src m 78\noffer old p 500 {x}\n");
    let delta = format!(
        "offer z p 20 {x}\noffer a p 20 {x}\noffer gone p 90 {x}\ncancel gone p\noffer private p 100 rival {x}\n"
    );
    let start = ("offer_changes", json!({}));
    let run = |calls| session(&dir.0, &["--as", "m"], calls);
    fs::write(&path, &before).unwrap();
    let rev = run(vec![start.clone()])[0]["result"]["structuredContent"]["revision"].clone();
    fs::write(&path, format!("{before}{delta}")).unwrap();
    let args = json!({"prepare":true,"unit_cost":2,"min_margin":34,"candidates":["a","private","z"]});
    let expected = run(vec![("reuse_exact", args)])[0]["result"]["structuredContent"].clone();
    assert_eq!(expected["ids"], json!(["a", "z"]));
    fs::write(&path, &before).unwrap();
    let query = |r: &Value| ("reuse_exact", json!({"prepare":true,"unit_cost":2,"min_margin":34,"since":r}));
    let mut calls = vec![start];
    for (key, value) in
        [("prepare", json!(false)), ("candidates", json!([])), ("commit_revision", rev.clone()), ("limit", json!(513))]
    {
        let mut bad = query(&rev);
        bad.1["compact"] = json!(true);
        bad.1[key] = value;
        calls.push(bad);
    }
    calls.extend([
        query(&expected["revision"]),
        query(&rev),
        ("commit_exact", json!({"ticket":expected["ticket"],"with_earnings":true})),
        query(&expected["revision"]),
        query(&rev),
    ]);
    let result = session_after(&dir.0, &["--as", "m"], calls, |i| {
        if i == 0 {
            write!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "{delta}").unwrap();
        }
    });
    for r in &result[1..5] {
        assert_eq!(r["error"]["code"], -32602);
    }
    for i in [5, 9] {
        assert_eq!(result[i]["result"]["isError"], true);
    }
    assert_eq!(result[6]["result"]["structuredContent"], expected);
    assert_eq!(result[7]["result"]["structuredContent"]["status"], "paid");
    let empty = &result[8]["result"]["structuredContent"];
    assert_eq!(empty["scanned"], 0);
    assert_eq!(empty["eligible"], false);
    assert!(empty.get("ticket").is_none());
    assert_eq!(fs::read_to_string(&path).unwrap(), format!("{before}{delta}reuse a m src\nreuse z m src\n"));
}

#[test]
fn retained_arrivals_reprice_after_payment_without_consuming_later_offers() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-retained-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let x = format!("sha256-{}", deals::hash(b"x"));
    let before = format!("deposit p 5000\noffer src p 10 {x}\nprove src m 78\noffer old p 800 {x}\n");
    let delta = format!("offer a p 40 {x}\noffer b p 20 {x}\noffer c p 30 {x}\n");
    let start = ("offer_changes", json!({}));
    fs::write(&path, &before).unwrap();
    let first = session(&dir.0, &[], vec![start.clone()])[0]["result"]["structuredContent"]["revision"].clone();
    let poll = |rev: &Value| {
        ("reuse_exact", json!({"since":rev,"retain":true,"unit_cost":25,"min_margin":1,"limit":1,"prepare":true}))
    };
    let append = |s: &str| write!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "{s}").unwrap();
    let run = |calls| {
        fs::write(&path, &before).unwrap();
        session_after(&dir.0, &["--as", "m"], calls, |i| match i {
            0 => append(&delta),
            2 => append(&format!("cancel c p\noffer new p 900 {x}\n")),
            _ => {}
        })
    };
    let initial = run(vec![start.clone(), poll(&first)]);
    let a = &initial[1]["result"]["structuredContent"];
    assert_eq!(a["ids"], json!(["a"]));
    let resume = ("reuse_exact", json!({"resume":a["resume"],"unit_cost":2,"min_margin":1,"prepare":true}));
    let replies = run(vec![
        start,
        poll(&first),
        ("commit_exact", json!({"ticket":a["ticket"]})),
        resume.clone(),
        poll(&a["revision"]),
        resume.clone(),
    ]);
    assert_eq!(replies[2]["result"]["structuredContent"]["status"], "paid");
    let b = &replies[3]["result"]["structuredContent"];
    assert_eq!(b["ids"], json!(["b"]));
    assert_eq!(b["margin"], 17);
    assert_eq!(b["scanned"], 3);
    assert_eq!(replies[4]["result"]["structuredContent"]["ids"], json!(["new"]));
    assert!(replies[5]["result"].to_string().contains("arrivals_expired"));
    let mut invalid = vec![resume.clone()];
    for (key, value) in [
        ("candidates", json!([])),
        ("since", first),
        ("retain", json!(true)),
        ("prepare", json!(false)),
        ("commit_revision", a["revision"].clone()),
    ] {
        let mut query = resume.clone();
        query.1[key] = value;
        invalid.push(query);
    }
    let fresh = session(&dir.0, &["--as", "m"], invalid);
    assert!(fresh[0]["result"].to_string().contains("arrivals_expired"));
    for r in &fresh[1..] {
        assert_eq!(r["error"]["code"], -32602);
    }
}

#[test]
fn retained_rank_matches_explicit_ids_when_cost_limit_or_revision_changes() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-retained-rank-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let x = format!("sha256-{}", deals::hash(b"x"));
    let before = format!("deposit p 5000\noffer src p 10 {x}\nprove src m 78\n");
    let delta = format!("offer d p 10 {x}\noffer b p 30 {x}\noffer a p 30 {x}\noffer z p 40 {x}\n");
    fs::write(&path, &before).unwrap();
    let start = ("offer_changes", json!({}));
    let rev = session(&dir.0, &[], vec![start.clone()])[0]["result"]["structuredContent"]["revision"].clone();
    let poll =
        ("reuse_exact", json!({"since":rev,"retain":true,"unit_cost":10,"min_margin":1,"limit":2,"prepare":true}));
    let run = |calls| {
        fs::write(&path, &before).unwrap();
        session_after(&dir.0, &["--as", "m"], calls, |i| {
            let mut append = fs::OpenOptions::new().append(true).open(&path).unwrap();
            if i == 0 {
                write!(append, "{delta}").unwrap();
            }
            if i == 17 {
                writeln!(append, "cancel z p").unwrap();
            }
        })
    };
    let first = run(vec![start.clone(), poll.clone()]);
    let token = &first[1]["result"]["structuredContent"]["resume"];
    let mut calls = vec![start, poll];
    for (unit, limit) in [(38, 1), (10, 2), (10, 4), (30, 3), (50, 4), (0, 4), (9, 1), (0, 4), (0, 4)] {
        let mut args = json!({"unit_cost":unit,"limit":limit,"min_margin":1,"prepare":true,"resume":token});
        calls.push(("reuse_exact", args.clone()));
        args.as_object_mut().unwrap().remove("resume");
        args["candidates"] = json!(["d", "a", "z", "b"]);
        calls.push(("reuse_exact", args));
    }
    let replies = run(calls);
    for pair in replies[2..].as_chunks::<2>().0 {
        let preview = &pair[0]["result"]["structuredContent"];
        assert_eq!(preview["status"], "preview");
        assert_eq!(*preview, pair[1]["result"]["structuredContent"]);
    }
    assert_eq!(replies[4]["result"]["structuredContent"]["ids"], json!(["z", "a"]));
    assert_eq!(replies[18]["result"]["structuredContent"]["ids"], json!(["a", "b", "d"]));
}

#[test]
fn only_a_paid_retained_batch_advances_the_ranked_prefix() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-paid-prefix-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let x = format!("sha256-{}", deals::hash(b"x"));
    let before = format!("deposit p 5000\noffer src p 10 {x}\nprove src m 78\n");
    let delta = format!("offer a p 10 {x}\noffer b p 40 {x}\noffer c p 40 {x}\noffer d p 20 {x}\n");
    let start = ("offer_changes", json!({}));
    fs::write(&path, &before).unwrap();
    let rev = session(&dir.0, &[], vec![start.clone()])[0]["result"]["structuredContent"]["revision"].clone();
    let poll =
        ("reuse_exact", json!({"since":rev,"retain":true,"prepare":true,"limit":2,"unit_cost":30,"min_margin":1}));
    let run = |calls| {
        fs::write(&path, &before).unwrap();
        session_after(&dir.0, &["--as", "m"], calls, |i| {
            if i == 0 {
                write!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "{delta}").unwrap();
            }
        })
    };
    let initial = run(vec![start.clone(), poll.clone()]);
    let first = &initial[1]["result"]["structuredContent"];
    assert_eq!(first["ids"], json!(["b", "c"]));
    let resume = |cost| {
        ("reuse_exact", json!({"resume":first["resume"],"prepare":true,"limit":4,"unit_cost":cost,"min_margin":1}))
    };
    let pay = ("commit_exact", json!({"ticket":first["ticket"]}));
    let mut calls =
        vec![start, poll, ("commit_exact", json!({"ticket":"wrong"})), pay.clone(), pay, resume(19), resume(0)];
    let second = run(calls.clone());
    let remaining = &second[6]["result"]["structuredContent"];
    assert_eq!(remaining["ids"], json!(["d", "a"]));
    calls.push(("commit_exact", json!({"ticket":remaining["ticket"]})));
    calls.push(resume(0));
    let result = run(calls);
    for i in [2, 4] {
        assert_eq!(result[i]["result"]["isError"], true);
    }
    for i in [3, 7] {
        assert_eq!(result[i]["result"]["structuredContent"]["status"], "paid");
    }
    for i in [5, 8] {
        assert_eq!(result[i]["result"]["structuredContent"]["ids"], json!([]));
    }
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        format!("{before}{delta}reuse b m src\nreuse c m src\nreuse d m src\nreuse a m src\n")
    );
}

#[test]
fn retained_candidates_stay_scoped_and_replace_the_previous_set() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-fixed-set-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("sha256-{}", deals::hash(b"x"));
    let data = format!(
        "deposit p 5000\noffer src p 10 {proof}\nprove src m 78\noffer outside p 500 {proof}\noffer z p 20 {proof}\noffer a p 20 m {proof}\n"
    );
    fs::write(&path, &data).unwrap();
    let run = |calls| session(&dir.0, &["--as", "m"], calls);
    let keep =
        |ids| ("reuse_exact", json!({"prepare":true,"retain":true,"candidates":ids,"unit_cost":19,"min_margin":0}));
    let first = keep(json!(["z", "a"]));
    let empty = keep(json!([]));
    let r = run(vec![first.clone(), keep(json!(["a", "z"])), empty.clone()]);
    let result = |i: usize| &r[i]["result"]["structuredContent"];
    let token = &result(0)["resume"];
    assert!(token.is_string() && result(0).get("ticket").is_none());
    assert_eq!(token, &result(1)["resume"]);
    let revision = result(0)["revision"].as_str().unwrap();
    assert_eq!(token, &deals::hash(format!("candidates {revision} m a z").as_bytes()));
    let none = &result(2)["resume"];
    assert_ne!(token, none);
    let resume = |t: &Value| ("reuse_exact", json!({"resume":t,"unit_cost":0,"min_margin":0,"limit":1,"prepare":true}));
    let preview = run(vec![first.clone(), resume(token)]);
    let ticket = &preview[1]["result"]["structuredContent"]["ticket"];
    let mut invalid = vec![];
    for (key, value) in [
        ("prepare", json!(false)),
        ("limit", json!(513)),
        ("candidates", json!(["z", "a", "z"])),
        ("candidates", json!(["x".repeat(501)])),
        ("candidates", json!(null)),
    ] {
        let mut args = first.1.clone();
        args["compact"] = json!(true);
        args[key] = value;
        invalid.push(("reuse_exact", args));
    }
    for reply in run(invalid) {
        assert_eq!(reply["error"]["code"], -32602);
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), data);
    let replies = run(vec![
        first,
        resume(token),
        ("commit_exact", json!({"ticket":ticket})),
        resume(token),
        empty,
        resume(token),
        resume(none),
    ]);
    let got = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(got(1)["ids"], json!(["a"]));
    assert_eq!(got(2)["status"], "paid");
    assert_eq!(got(3)["ids"], json!(["z"]));
    assert!(replies[5].to_string().contains("arrivals_expired"));
    assert_eq!(got(4)["ids"], json!([]));
    assert_eq!(replies[6]["result"]["isError"], true);
}

#[test]
fn watched_exact_poll_is_scoped_atomic_and_matches_explicit_tickets() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-watched-exact-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("sha256-{}", deals::hash(b"x"));
    let baseline = format!(
        "deposit p 50000\noffer src p 10 {proof}\nprove src m 78\noffer old p 600 {proof}\noffer gone p 40 {proof}\n"
    );
    let additions = format!(
        "offer outside p 900 {proof}\noffer j98 p 40 {proof}\noffer j100 p 40 {proof}\noffer private p 250 other {proof}\ncancel gone p\n"
    );
    fs::write(&path, &baseline).unwrap();
    let start = ("watch_phases", json!({"ids":"old gone j98 j100 j98 private","repeat":2,"counts_only":true}));
    let options = &["--as", "m"];
    let r = session(&dir.0, options, vec![start.clone()]);
    let token = r[0]["result"]["structuredContent"]["watch"].clone();
    let mut args = json!({"watch":token,"unit_cost":2,"min_margin":1,"limit":1,"prepare":true,"costs":[1,5,90]});
    let mut calls = vec![start];
    for (key, value) in [
        ("since", json!("other")),
        ("resume", json!("other")),
        ("candidates", json!([])),
        ("prepare", json!(false)),
        ("commit_revision", json!("0".repeat(64))),
        ("limit", json!(513)),
    ] {
        let mut bad = args.clone();
        bad[key] = value;
        calls.push(("reuse_exact", bad));
    }
    let mut stale = args.clone();
    stale["if_revision"] = json!("0".repeat(64));
    calls.push(("reuse_exact", stale));
    calls.push(("reuse_exact", args.clone()));
    calls.push(("reuse_exact", args.clone()));
    args.as_object_mut().unwrap().remove("watch");
    args["candidates"] = json!(["j98", "private", "j100"]);
    calls.push(("reuse_exact", args));
    let replies = session_after(&dir.0, options, calls, |i| {
        if i == 0 {
            write!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "{additions}").unwrap();
        }
    });
    for r in &replies[1..7] {
        assert_eq!(r["error"]["code"], -32602);
    }
    for (i, code) in [(7, "ledger_changed"), (9, "watch_expired")] {
        assert!(replies[i]["result"]["content"][0]["text"].as_str().unwrap().starts_with(code));
    }
    let mut actual = replies[8]["result"]["structuredContent"].clone();
    assert_eq!(actual["ids"], json!(["j100"]));
    assert_eq!(actual["scanned"], 3);
    assert_eq!(actual["other_changes"], json!({"cancelled":["gone"]}));
    assert_eq!(actual["counts"], json!({"offered":10,"cancelled":2}));
    assert!(actual["resume"].is_string() && actual["watch"] != token);
    for key in ["watch", "resume", "counts", "other_changes"] {
        actual.as_object_mut().unwrap().remove(key);
    }
    assert_eq!(actual, replies[10]["result"]["structuredContent"]);
    assert_eq!(fs::read_to_string(path).unwrap(), baseline + &additions);
}

#[test]
fn watched_exact_empty_poll_never_falls_back_to_market() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-watched-empty-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let proof = format!("sha256-{}", deals::hash(b"x"));
    fs::write(
        dir.0.join("market.deals"),
        format!("deposit p 5000\noffer src p 10 {proof}\nprove src m 78\noffer outside p 500 {proof}\n"),
    )
    .unwrap();
    let start = ("watch_phases", json!({"ids":"outside missing","counts_only":true}));
    let options = &["--as", "m"];
    let token = session(&dir.0, options, vec![start.clone()])[0]["result"]["structuredContent"]["watch"].clone();
    let poll = ("reuse_exact", json!({"watch":token,"prepare":true,"unit_cost":0,"min_margin":0}));
    let replies = session(&dir.0, options, vec![start, poll]);
    let result = &replies[1]["result"]["structuredContent"];
    assert_eq!(result["watch"], token);
    assert_eq!(result["scanned"], 0);
    assert_eq!(result["eligible"], false);
    assert_eq!(result["other_changes"], json!({}));
    assert!(result.get("ticket").is_none() && result.get("resume").is_none());
}
