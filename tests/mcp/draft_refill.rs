use super::*;

#[test]
fn rising_draft_rewards_keep_the_lowest_tied_id_across_blocks() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-rising-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let proof = format!("check-{}", deals::hash(b"has x"));
    let mut data = "deposit a 1000000\ndeposit b 1000000\ncheck 6861732078\n".to_owned();
    for i in 0..1025 {
        let payer = if i % 2 == 0 { "a" } else { "b" };
        let reward = 10 + (i / 5).min(204);
        data.push_str(&format!("offer job-{i:04} {payer} {reward} m {proof}\n"));
    }
    fs::write(dir.0.join("market.deals"), data).unwrap();
    let plan = |cap| {
        (
            "draft_plan",
            json!({"who":"m","text":"x","cost":0,"ids":{"proof":proof,"scope":"both"},"max_per_payer":cap,"limit":4}),
        )
    };
    let r = session(&dir.0, &[], vec![plan(1), plan(2)]);
    for (i, n) in [2, 4].into_iter().enumerate() {
        let page = &r[i]["result"]["structuredContent"];
        assert_eq!(page["eligible"], 1025);
        assert_eq!(page["ids"], json!(&["job-1020", "job-1021", "job-1022", "job-1023"][..n]));
    }
}

#[test]
fn draft_edits_rerank_capped_payers_and_restore_omitted_jobs_on_exit() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-draft-edits-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("check-{}", deals::hash(b"has x"));
    let data = format!(
        "deposit a 500\ndeposit b 500\ndeposit c 500\ncheck 6861732078\noffer a0 a 20 m {proof}\noffer b0 b 40 {proof}\n"
    );
    fs::write(&path, &data).unwrap();
    let plan = (
        "draft_plan",
        json!({"who":"m","text":"x","cost":1,"ids":{"proof":proof,"scope":"both"},"max_per_payer":1,"payer_summary":true}),
    );
    let edits = [
        format!("offer a1 a 100 {proof}\noffer c0 c 60 m {proof}\n"),
        format!("offer c1 c 120 m {proof}\ncancel c1 c\noffer b1 b 10 {proof}\n"),
        "cancel a1 a\n".to_owned(),
        format!("cancel b1 b\noffer a2 a 20 m {proof}\n"),
    ];
    let replies = session_after(&dir.0, &[], vec![plan; 5], |i| {
        if let Some(delta) = edits.get(i) {
            fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(delta.as_bytes()).unwrap();
        }
    });
    for (i, (expected, count, remaining)) in [
        (json!(["b0", "a0"]), 2, 0),
        (json!(["a1", "c0", "b0"]), 4, 0),
        (json!(["a1", "c0", "b0"]), 5, 0),
        (json!(["c0", "b0", "a0"]), 4, 19),
        (json!(["c0", "b0", "a0"]), 4, 19),
    ]
    .into_iter()
    .enumerate()
    {
        let page = &replies[i]["result"]["structuredContent"];
        assert_eq!(page["ids"], expected);
        assert_eq!(page["eligible"], count);
        assert_eq!(page["assigned_without_largest"], remaining);
    }
}

#[test]
fn draft_refill_keeps_lower_prices_tied_after_fees_and_skips_free_rewards() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-refill-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("check-{}", deals::hash(b"has x"));
    let mut data = format!(
        "check 6861732078\ndeposit p 10000\ngrant free 200\noffer top p 80 {proof}\noffer freejob free 100 {proof}\n"
    );
    for i in 0..66 {
        data += &format!("offer z{i:02} p 21 {proof}\n");
    }
    data += &format!("offer a p 20 {proof}\noffer b p 20 m {proof}\n");
    fs::write(&path, data).unwrap();
    let plan = ("draft_plan", json!({"who":"m","text":"x","cost":0,"ids":{"proof":proof,"scope":"both"},"limit":64}));
    let replies = session_after(&dir.0, &[], vec![plan; 2], |i| {
        if i == 0 {
            fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(b"cancel top p\n").unwrap();
        }
    });
    let page = &replies[1]["result"]["structuredContent"];
    assert_eq!(page["scanned"], 69);
    assert_eq!(page["eligible"], 68);
    assert_eq!(page["ids"][0], "a");
    assert_eq!(page["ids"][1], "b");
    assert_eq!(page["ids"][63], "z61");
    assert_eq!(page["earned"], 64 * 19);
}

#[test]
fn draft_prefix_never_bridges_an_unknown_gap_after_cancellations() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-prefix-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("check-{}", deals::hash(b"has x"));
    let mut data = String::from("check 6861732078\ndeposit p 100000\ndeposit q 1000\n");
    let mut cancel = String::new();
    for i in 0..160 {
        data += &format!("offer j{i:03} p 100 m {proof}\n");
        if i < 64 {
            cancel += &format!("cancel j{i:03} p\n");
        }
    }
    fs::write(&path, data).unwrap();
    let plan = |cap| {
        (
            "draft_plan",
            json!({"who":"m","text":"x","cost":0,"ids":{"proof":proof,"scope":"both"},"limit":64,"max_per_payer":cap,"payer_summary":true}),
        )
    };
    let changes =
        [cancel, format!("cancel j064 p\noffer low q 10 m {proof}\n"), format!("offer first q 100 m {proof}\n")];
    let replies = session_after(&dir.0, &[], vec![plan(64), plan(64), plan(64), plan(1), plan(64)], |i| {
        if let Some(lines) = changes.get(i) {
            fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(lines.as_bytes()).unwrap();
        }
    });
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(0)["ids"][63], "j063");
    assert_eq!(page(1)["ids"][63], "j127");
    assert_eq!(page(2)["ids"][63], "j128");
    assert_eq!(page(3)["ids"], json!(["first", "j065"]));
    assert_eq!(page(3)["assigned_without_largest"], 95);
    assert_eq!(page(4)["ids"][63], "j127");
    assert_eq!(page(4)["assigned_without_largest"], 95);
}

#[test]
fn draft_scans_past_a_full_prefix_for_lower_rewards_from_other_payers() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-rank-floor-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let proof = format!("check-{}", deals::hash(b"has x"));
    let mut data = format!("check 6861732078\ndeposit rich 1000000\ngrant free 1000\noffer zero free 1000 {proof}\n");
    for i in 0..1024 {
        data += &format!("offer a{i:04} rich 100 m {proof}\n");
    }
    for i in 0..64 {
        data += &format!("deposit p{i} 100\noffer b{i:02} p{i} 20 m {proof}\n");
    }
    fs::write(dir.0.join("market.deals"), data).unwrap();
    let plan = |cap| {
        (
            "draft_plan",
            json!({"who":"m","text":"x","ids":{"proof":proof,"scope":"both"},"limit":64,"cost":0,"max_per_payer":cap,"payer_summary":true}),
        )
    };
    let replies = session(&dir.0, &[], vec![plan(1), plan(64), plan(1)]);
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(0)["scanned"], 1089);
    assert_eq!(page(0)["eligible"], 1088);
    assert_eq!(page(0)["ids"][0], "a0000");
    assert_eq!(page(0)["ids"][63], "b62");
    assert_eq!(page(0)["assigned_without_largest"], 63 * 19);
    assert_eq!(page(1)["ids"][63], "a0063");
    assert_eq!(page(0), page(2));
}

#[test]
fn draft_cancellations_preserve_tail_payers_and_rebuild_across_the_prefix_boundary() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-payer-tail-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("check-{}", deals::hash(b"has x"));
    let mut data = String::from("check 6861732078\ndeposit a 200000\ndeposit b 10000\ndeposit c 10000\n");
    for i in 0..400 {
        let payer = if i % 4 == 3 { "b" } else { "a" };
        let maker = if i % 3 == 0 { " m" } else { "" };
        data += &format!("offer j{i:03} {payer} 100{maker} {proof}\n");
    }
    data += &format!("offer low c 60 m {proof}\noffer lower c 50 {proof}\n");
    fs::write(&path, data).unwrap();
    let changes = [
        "cancel j000 a\n".to_owned(),
        format!("offer first a 101 {proof}\ncancel j001 a\n"),
        "cancel first a\n".into(),
        (2..42).filter(|i| i % 4 != 3).map(|i| format!("cancel j{i:03} a\n")).collect(),
        "cancel j042 a\n".into(),
        "cancel low c\n".into(),
        "cancel j003 b\n".into(),
    ];
    let plan = |cap| {
        (
            "draft_plan",
            json!({"who":"m","text":"x","cost":1,"ids":{"proof":proof,"scope":"both"},
        "limit":64,"max_per_payer":cap,"compare_payers":true}),
        )
    };
    let calls = [64, 1, 32, 63, 2, 64, 1, 31].map(plan);
    let mut expected = Vec::new();
    let replies = session_after(&dir.0, &[], calls.to_vec(), |i| {
        expected.push(session(&dir.0, &[], vec![calls[i].clone()]).remove(0));
        if let Some(change) = changes.get(i) {
            fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(change.as_bytes()).unwrap();
        }
    });
    for (i, (live, fresh)) in replies.iter().zip(expected).enumerate() {
        assert!(live["result"]["structuredContent"]["ids"].is_array(), "{live}");
        assert_eq!(live["result"], fresh["result"], "step {i}");
    }
    assert_eq!(replies[6]["result"]["structuredContent"]["ids"][2], "lower");
}

#[test]
fn draft_refills_when_the_first_uncovered_cap_needs_one_more_order() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-cap-edge-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("check-{}", deals::hash(b"has x"));
    let mut data = String::from("check 6861732078\ndeposit a 10000\ndeposit b 50000\ndeposit c 1000\n");
    for i in 0..300 {
        let payer = if i < 32 {
            "a"
        } else if i == 32 {
            "c"
        } else {
            "b"
        };
        data += &format!("offer j{i:03} {payer} 100 m {proof}\n");
    }
    data += &format!("offer tail a 80 {proof}\n");
    fs::write(&path, data).unwrap();
    let plan = (
        "draft_plan",
        json!({"who":"m","text":"x","cost":0,"ids":{"proof":proof,"scope":"both"},
        "limit":64,"max_per_payer":32,"compare_payers":true}),
    );
    let mut fresh = Vec::new();
    let replies = session_after(&dir.0, &[], vec![plan.clone(); 3], |i| {
        fresh.push(session(&dir.0, &[], vec![plan.clone()]).remove(0));
        if let Some(change) = ["cancel j000 a\n", "cancel j032 c\n"].get(i) {
            fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(change.as_bytes()).unwrap();
        }
    });
    for (live, cold) in replies.iter().zip(fresh) {
        assert_eq!(live["result"], cold["result"]);
    }
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(1)["ids"][63], "j064");
    assert_eq!(page(2)["ids"][63], "tail");
    assert_eq!(page(2)["payer_comparison"]["earned"][31], 63 * 95 + 76);
}
