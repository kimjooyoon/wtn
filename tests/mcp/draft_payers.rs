use super::*;

#[test]
fn selected_payer_floor_rechecks_the_batch_and_keeps_open_scope_visible() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-payer-floor-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("check-{}", deals::hash(b"has x"));
    let data = format!(
        "deposit a 500\ndeposit b 100\ndeposit c 500\ncheck 6861732078\noffer one a 100 m {proof}\noffer two a 100 m {proof}\noffer small b 20 m {proof}\noffer public c 300 {proof}\n"
    );
    fs::write(&path, &data).unwrap();
    let query = |scope, limit| {
        (
            "draft_plan",
            json!({"who":"m","text":"x","ids":{"proof":proof,"scope":scope},"limit":limit,"cost":18,"payer_summary":true}),
        )
    };
    let give = |ids: Value, floor| ("give_many", json!({"ids":ids,"text":"x","min_assigned_without_largest":floor}));
    let all = json!(["one", "two", "small", "public"]);
    let r = session(
        &dir.0,
        &["--as", "m"],
        vec![
            ("demand", json!({"who":"m","cost":18,"assigned_only":true,"screened":true})),
            query("open", 4),
            query("both", 4),
            query("assigned", 2),
            query("assigned", 3),
            give(json!(["one", "two", "public"]), 1),
            give(all.clone(), 20),
        ],
    );
    let page = |i: usize| &r[i]["result"]["structuredContent"];
    assert_eq!(page(0)["matched"], 1);
    assert_eq!(page(1)["ids"], json!(["public"]));
    assert_eq!(page(2)["scanned"], 4);
    assert_eq!(page(2)["assigned_without_largest"], 19);
    assert_eq!(page(3)["assigned_margin_without_largest"], -18);
    assert_eq!(page(4)["assigned_margin_without_largest"], 1);
    for reply in &r[5..] {
        assert_eq!(reply["result"]["isError"], true);
        assert!(reply["result"]["content"][0]["text"].as_str().unwrap().contains("min_assigned_without_largest"));
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), data);
    let paid = session(&dir.0, &["--as", "m"], vec![give(all, 19)]);
    let receipt = &paid[0]["result"]["structuredContent"];
    assert_eq!(receipt["assigned_without_largest"], 19);
    assert_eq!(receipt["earned"], 494);
}

#[test]
fn draft_payer_cap_is_global_and_applies_before_limit() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-cap-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("check-{}", deals::hash(b"has x"));
    let data = format!(
        "deposit a 500\ndeposit b 100\ndeposit c 100\ncheck 6861732078\noffer a0 a 20 {proof}\noffer a1 a 100 m {proof}\noffer a2 a 100 m {proof}\noffer b0 b 60 m {proof}\noffer c0 c 60 {proof}\n"
    );
    fs::write(&path, &data).unwrap();
    let group = json!({"proof":proof,"scope":"both"});
    let plan = |ids: Value, limit, cap| {
        (
            "draft_plan",
            json!({"who":"m","text":"x","ids":ids,"limit":limit,"cost":18,"payer_summary":true,"max_per_payer":cap}),
        )
    };
    let r = session(
        &dir.0,
        &[],
        vec![
            plan(group.clone(), 2, 2),
            plan(group.clone(), 2, 1),
            plan(group.clone(), 64, 1),
            plan(json!(["a0", "a1", "a2", "b0", "c0"]), 2, 1),
            plan(json!("c0 b0 a2 a1 a0"), 2, 1),
            plan(group.clone(), 2, 64),
            plan(group.clone(), 2, 0),
            plan(group, 2, 65),
        ],
    );
    let page = |i: usize| &r[i]["result"]["structuredContent"];
    assert_eq!(page(0)["ids"], json!(["a1", "a2"]));
    assert_eq!(page(0)["assigned_without_largest"], 0);
    assert_eq!(page(1)["ids"], json!(["a1", "b0"]));
    assert_eq!(page(1)["eligible"], 5);
    assert_eq!(page(1)["assigned_without_largest"], 57);
    assert_eq!(page(1)["assigned_margin_without_largest"], 39);
    assert_eq!(page(2)["ids"], json!(["a1", "b0", "c0"]));
    assert_eq!(page(1), page(3));
    assert_eq!(page(1), page(4));
    assert_eq!(page(5)["ids"], page(0)["ids"]);
    for reply in &r[6..] {
        assert_eq!(reply["error"]["code"], -32602);
    }
    assert_eq!(fs::read_to_string(path).unwrap(), data);
}

#[test]
fn draft_compares_every_payer_cap_without_changing_the_selected_jobs() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-compare-payers-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("check-{}", deals::hash(b"has x"));
    let data = format!(
        "check 6861732078\ndeposit a 500\ndeposit b 100\ndeposit c 100\noffer a1 a 100 m {proof}\noffer a2 a 90 m {proof}\noffer a3 a 80 {proof}\noffer b1 b 60 m {proof}\noffer c1 c 40 {proof}\n"
    );
    fs::write(&path, &data).unwrap();
    let plan = |ids: Value, compare: Value, text| {
        (
            "draft_plan",
            json!({"who":"m","text":text,"ids":ids,"limit":3,"cost":18,"max_per_payer":2,"compare_payers":compare}),
        )
    };
    let group = json!({"proof":proof,"scope":"both"});
    let r = session(
        &dir.0,
        &[],
        vec![
            plan(group.clone(), json!(true), "x"),
            plan(json!("a3 a2 a1 c1 b1"), json!(true), "x"),
            plan(group.clone(), json!(false), "x"),
            plan(group.clone(), json!(true), "miss"),
            plan(group, json!(1), "x"),
        ],
    );
    let page = |i: usize| &r[i]["result"]["structuredContent"];
    assert_eq!(page(0), page(1));
    assert_eq!(page(0)["ids"], json!(["a1", "a2", "b1"]));
    assert_eq!(
        page(0)["payer_comparison"],
        json!({"counts":[3,3,3],"earned":[190,237,256],"assigned_without_largest":[57,57,0]})
    );
    let mut plain = page(0).clone();
    plain.as_object_mut().unwrap().remove("payer_comparison");
    assert_eq!(&plain, page(2));
    assert_eq!(page(3)["payer_comparison"]["counts"], json!([0, 0, 0]));
    assert_eq!(r[4]["error"]["code"], -32602);
    assert_eq!(fs::read_to_string(path).unwrap(), data);
}

#[test]
fn draft_selects_the_best_qualifying_cap_and_returns_no_ids_on_failure() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-choose-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("check-{}", deals::hash(b"has x"));
    let data = format!(
        "check 6861732078\ndeposit a 500\ndeposit b 100\ndeposit c 100\noffer a1 a 100 m {proof}\noffer a2 a 90 m {proof}\noffer a3 a 80 {proof}\noffer b1 b 60 m {proof}\noffer c1 c 40 {proof}\n"
    );
    fs::write(&path, &data).unwrap();
    let group = json!({"proof":proof,"scope":"both"});
    let plan = |ids: Value, total, remaining, cap, compare| {
        (
            "draft_plan",
            json!({"who":"m","text":"x","ids":ids,"limit":3,"cost":18,"min_total_earned":total,"min_assigned_without_largest":remaining,"max_per_payer":cap,"compare_payers":compare}),
        )
    };
    let r = session(
        &dir.0,
        &[],
        vec![
            plan(group.clone(), 237, 57, 64, true),
            plan(json!("c1 a3 a2 a1 b1"), 237, 57, 64, true),
            plan(group.clone(), 238, 57, 64, false),
            plan(group.clone(), 0, 58, 64, false),
            plan(group.clone(), 0, 0, 1, false),
            plan(group.clone(), 0, 0, 64, false),
            plan(group.clone(), -1, 0, 64, false),
            plan(group, 0, -1, 64, false),
        ],
    );
    let page = |i: usize| &r[i]["result"]["structuredContent"];
    assert_eq!(page(0), page(1));
    assert_eq!(page(0)["selected_max_per_payer"], 2);
    assert_eq!(page(0)["ids"], json!(["a1", "a2", "b1"]));
    assert_eq!(page(0)["earned"], 237);
    assert_eq!(page(0)["assigned_margin_without_largest"], 39);
    assert_eq!(page(0)["payer_comparison"]["earned"], json!([190, 237, 256]));
    for i in [2, 3] {
        assert_eq!(page(i).get("selected_max_per_payer"), Some(&Value::Null));
        assert_eq!(page(i)["ids"], json!([]));
        assert_eq!(page(i)["earned"], 0);
        assert_eq!(page(i)["eligible"], 5);
    }
    assert_eq!(page(4)["selected_max_per_payer"], 1);
    assert_eq!(page(4)["earned"], 190);
    assert_eq!(page(5)["selected_max_per_payer"], 3);
    assert_eq!(page(5)["earned"], 256);
    for i in [6, 7] {
        assert_eq!(r[i]["error"]["code"], -32602);
    }
    assert_eq!(fs::read_to_string(path).unwrap(), data);
}

#[test]
fn draft_alternatives_cover_larger_pages_until_the_group_changes() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-alternatives-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("check-{}", deals::hash(b"has x"));
    let mut data = String::from("check 6861732078\ndeposit a 200000\ndeposit b 1000\n");
    for i in 0..1100 {
        data += &format!("offer j{i:04} a 100 m {proof}\n");
    }
    data += &format!("offer low b 60 m {proof}\n");
    fs::write(&path, data).unwrap();
    let plan = |limit, cap| {
        (
            "draft_plan",
            json!({"who":"m","text":"x","cost":0,"ids":{"proof":proof,"scope":"both"},"limit":limit,"max_per_payer":cap,"compare_payers":true}),
        )
    };
    let calls = vec![plan(3, 1), plan(64, 64), plan(64, 1), plan(64, 1), plan(64, 1)];
    let replies = session_after(&dir.0, &[], calls, |i| {
        let change = match i {
            2 => "cancel low b\n".to_owned(),
            3 => format!("offer new b 80 m {proof}\n"),
            _ => return,
        };
        fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(change.as_bytes()).unwrap();
    });
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(0)["ids"], json!(["j0000", "low"]));
    assert_eq!(page(1)["ids"][63], "j0063");
    assert_eq!(page(1)["payer_comparison"]["earned"][63], 6080);
    assert_eq!(page(2)["ids"], page(0)["ids"]);
    assert_eq!(page(3)["payer_comparison"]["earned"][0], 95);
    assert_eq!(page(4)["payer_comparison"]["earned"][0], 171);
    assert_eq!(page(4)["ids"], json!(["j0000", "new"]));
}

#[test]
fn draft_live_caps_include_low_new_payers_and_replace_cancelled_winners() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-live-caps-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("check-{}", deals::hash(b"has x"));
    let mut data = String::from("check 6861732078\ndeposit a 100000\ndeposit b 1000\ndeposit c 1000\n");
    for i in 0..300 {
        data += &format!("offer j{i:03} a 100 m {proof}\n");
    }
    fs::write(&path, data).unwrap();
    let plan = |cap| {
        (
            "draft_plan",
            json!({"who":"m","text":"x","cost":0,"ids":{"proof":proof,"scope":"both"},"limit":64,"max_per_payer":cap,"compare_payers":true}),
        )
    };
    let changes = [
        format!("offer low b 60 m {proof}\n"),
        format!("cancel j299 a\noffer higher c 80 {proof}\n"),
        format!("offer fast a 200 m {proof}\ncancel fast a\ncancel j000 a\n"),
        "cancel low b\n".into(),
    ];
    let replies = session_after(&dir.0, &[], vec![plan(64), plan(64), plan(1), plan(64), plan(1)], |i| {
        if let Some(change) = changes.get(i) {
            fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(change.as_bytes()).unwrap();
        }
    });
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(0)["payer_comparison"]["earned"][0], 95);
    assert_eq!(page(1)["payer_comparison"]["earned"][0], 152);
    assert_eq!(page(1)["ids"], page(0)["ids"]);
    assert_eq!(page(2)["ids"], json!(["j000", "higher", "low"]));
    assert_eq!(page(2)["payer_comparison"]["assigned_without_largest"][0], 57);
    assert_eq!(page(3)["ids"][63], "j064");
    assert_eq!(page(4)["ids"], json!(["j001", "higher"]));
}

#[test]
fn draft_covered_prefix_still_finds_a_payer_below_every_full_page() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-covered-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("check-{}", deals::hash(b"has x"));
    let mut data = String::from("check 6861732078\ndeposit a 100000\ndeposit b 100000\ndeposit c 1000\n");
    for i in 0..300 {
        let payer = if i % 2 == 0 { "a" } else { "b" };
        data += &format!("offer j{i:03} {payer} 100 m {proof}\n");
    }
    fs::write(&path, data).unwrap();
    let plan = |limit| {
        (
            "draft_plan",
            json!({"who":"m","text":"x","cost":0,"ids":{"proof":proof,"scope":"both"},"limit":limit,"max_per_payer":1,"compare_payers":true}),
        )
    };
    let replies = session_after(&dir.0, &[], vec![plan(2), plan(64), plan(64), plan(64)], |i| {
        let edit = match i {
            0 => format!("offer low c 60 m {proof}\n"),
            1 => "cancel j000 a\n".into(),
            2 => "cancel low c\n".into(),
            _ => return,
        };
        fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(edit.as_bytes()).unwrap();
    });
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(0)["ids"], json!(["j000", "j001"]));
    assert_eq!(page(1)["ids"], json!(["j000", "j001", "low"]));
    assert_eq!(page(1)["payer_comparison"]["earned"][30], 62 * 95 + 57);
    assert_eq!(page(1)["payer_comparison"]["earned"][31], 64 * 95);
    assert_eq!(page(2)["ids"], json!(["j001", "j002", "low"]));
    assert_eq!(page(3)["ids"], json!(["j001", "j002"]));
}

#[test]
fn draft_comparison_keeps_late_payer_winners_and_falls_back_at_the_payer_limit() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-draft-samples-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("check-{}", deals::hash(b"has x"));
    let mut data = String::from("check 6861732078\ndeposit a 1000000\ndeposit b 100000\n");
    let mut ids = Vec::new();
    for i in 0..1024 {
        let id = format!("j{i:04}");
        let payer = if i < 896 { "a" } else { "b" };
        let reward = if i < 896 {
            200
        } else if i < 960 {
            10
        } else {
            90
        };
        let by = if i % 2 == 0 { " m" } else { "" };
        data += &format!("offer {id} {payer} {reward}{by} {proof}\n");
        ids.push(id);
    }
    for i in 0..=64 {
        if i > 0 {
            let id = format!("z{i:02}");
            let reward = if i == 64 { 70 } else { 20 };
            data += &format!("deposit p{i} 100\noffer {id} p{i} {reward} m {proof}\n");
            ids.push(id);
        }
        if ![0, 61, 62, 63, 64].contains(&i) {
            continue;
        }
        fs::write(&path, &data).unwrap();
        let plan = |input: Value, cap| {
            (
                "draft_plan",
                json!({"who":"m","text":"x","ids":input,"limit":64,"cost":4,"max_per_payer":cap,"compare_payers":true,"payer_summary":true}),
            )
        };
        let group = json!({"proof":proof,"scope":"both"});
        let all = json!(ids.join(" "));
        let replies =
            session(&dir.0, &[], vec![plan(group.clone(), 1), plan(all.clone(), 1), plan(group, 32), plan(all, 32)]);
        for pair in replies.as_chunks::<2>().0 {
            assert!(pair[0]["result"]["structuredContent"]["ids"].is_array(), "{:?}", pair[0]);
            assert_eq!(pair[0]["result"], pair[1]["result"], "extra payers {i}");
        }
        assert_eq!(replies[0]["result"]["structuredContent"]["ids"][1], "j0960");
        assert_eq!(replies[2]["result"]["structuredContent"]["ids"][63], "j0991");
        if i >= 63 {
            let ids = &replies[0]["result"]["structuredContent"]["ids"];
            assert_eq!(ids[2], if i == 64 { "z64" } else { "z01" });
            assert_eq!(ids[63], if i == 64 { "z61" } else { "z62" });
        }
    }
}
