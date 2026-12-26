use super::*;

#[test]
fn demand_reprices_and_refreshes_for_maker_mode_and_external_changes() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-reprice-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = deals::hash(b"has x");
    fs::write(&path,format!("check 6861732078\ndeposit p 100\ndeposit q 100\noffer a p 20 m check-{proof}\noffer b q 20 m check-{proof}\n")).unwrap();
    let ask = |who: &str, cost, screened| ("demand", json!({"who":who,"cost":cost,"screened":screened}));
    let calls = vec![
        ask("m", 19, true),
        ask("m", 18, true),
        ask("other", 18, true),
        ask("m", 18, true),
        ask("m", 18, true),
        ask("m", 18, false),
        ask("m", 18, false),
        ask("m", 18, false),
    ];
    let replies = session_after(&dir.0, &[], calls, |i| {
        let change = match i {
            3 => "cancel a p\n",
            5 => "day\n",
            6 => "cancel b q\n",
            _ => return,
        };
        write!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "{change}").unwrap();
    });
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(0)["matched"], 0);
    assert_eq!(page(1)["items"][0]["margin_without_largest_payer"], 1);
    assert_eq!(page(2)["groups"], 0);
    assert_eq!(page(3), page(1));
    assert_eq!(page(4)["matched"], 0);
    assert_eq!(page(5)["items"][0]["margin"], 1);
    assert_eq!(page(6)["day"].as_u64().unwrap(), page(5)["day"].as_u64().unwrap() + 1);
    assert_eq!(page(7)["groups"], 0);
}

#[test]
fn demand_refreshes_counts_after_external_appends_and_replacement() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-demand-change-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let rule = format!("check-{}", deals::hash(b"has x"));
    let digest = format!("sha256-{}", deals::hash(b"x"));
    let data = format!("deposit p 500\ndeposit m 200\ncheck 6861732078\noffer a p 20 {rule}\noffer b p 10 {digest}\n");
    fs::write(&path, &data).unwrap();
    let updates = [
        "cancel b p".into(),
        format!("offer rival p 30 other {rule}"),
        format!("offer own m 30 {rule}"),
        format!("offer job p 40 m {digest}"),
        "prove job m 78".into(),
        format!("offer c p 20 m {rule}"),
        "cancel a p".into(),
    ];
    let query = ("demand", json!({"who":"m","cost":2}));
    let replies = session_after(&dir.0, &[], vec![query; 9], |i| {
        if let Some(line) = updates.get(i) {
            writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "{line}").unwrap();
        } else if i == 7 {
            fs::write(&path, data.replace("a p 20", "a p 70")).unwrap();
        }
    });
    for (reply, (scanned, skipped, gross)) in replies.iter().zip([
        (2, 1, 20),
        (1, 0, 20),
        (1, 0, 20),
        (2, 1, 20),
        (3, 2, 20),
        (2, 1, 20),
        (3, 1, 40),
        (2, 1, 20),
        (2, 1, 70),
    ]) {
        let v = &reply["result"]["structuredContent"];
        assert_eq!(v["scanned"], scanned);
        assert_eq!(v["skipped"], skipped);
        assert_eq!(v["items"][0]["gross"], gross);
    }
}

#[test]
fn demand_matches_fresh_scans_after_payer_turnover_and_history_gaps() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-deltas-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let x = format!("check-{}", deals::hash(b"has x"));
    let y = format!("check-{}", deals::hash(b"has y"));
    let mut data =
        String::from("deposit a 50000\ndeposit b 50000\ngrant pool 1000\ncheck 6861732078\ncheck 6861732079\n");
    for i in 0..512 {
        data += &format!("offer j{i} a 10 m {x}\n");
    }
    let steps =
        [
            format!("offer b1 b 100 m {x}\noffer b2 b 10 {x}\noffer gift pool 100 m {x}\n"),
            format!("cancel b1 b\noffer y1 a 60 m {y}\noffer y2 b 60 m {y}\n"),
            "cancel b2 b\ncancel y1 a\ncancel y2 b\n".into(),
            (0..64).map(|i| format!("cancel j{i} a\n")).collect(),
            (64..129).map(|i| format!("cancel j{i} a\n")).collect(),
            (0..1024).map(|i| format!("offer run{i} b 21 m {x}\n")).collect(),
            (1024..1153).map(|i| format!("offer run{i} b 21 m {x}\n")).collect(),
            (0..1153).map(|i| format!("cancel run{i} b\n")).collect(),
            (0..256).map(|i| format!("offer mix{i} b {} m {x}\n", 20 + i % 2)).collect(),
            (256..513).map(|i| format!("offer mix{i} b {} m {x}\n", 20 + i % 2)).collect(),
            (0..513).map(|i| format!("cancel mix{i} b\n")).collect(),
            (0..513)
                .map(|i| {
                    if i % 2 == 0 { format!("offer pair{i} a 21 m {x}\n") } else { format!("offer pair{i} b 41 {y}\n") }
                })
                .collect(),
            (0..513).map(|i| format!("cancel pair{i} {}\n", if i % 2 == 0 { "a" } else { "b" })).collect(),
            (0..257).map(|i| format!("offer fallback{i} b {} m {x}\n", 20 + i % 3)).collect(),
            format!("offer back b 100 m {x}\n"),
            "season\n".into(),
        ];
    for screened in [true, false] {
        fs::write(&path, &data).unwrap();
        let query = ("demand", json!({"who":"m","cost":2,"screened":screened}));
        let mut expected = Vec::new();
        let actual = session_after(&dir.0, &[], vec![query.clone(); steps.len() + 1], |i| {
            expected.push(session(&dir.0, &[], vec![query.clone()])[0]["result"]["structuredContent"].clone());
            if let Some(delta) = steps.get(i) {
                write!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "{delta}").unwrap();
            }
        });
        for (reply, fresh) in actual.iter().zip(expected) {
            assert!(fresh["groups"].is_number());
            assert_eq!(reply["result"]["structuredContent"], fresh);
        }
    }
}

#[test]
fn demand_ids_follow_selection_and_refresh_without_retaining_cancelled_orders() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-demand-ids-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let x = deals::hash(b"has x");
    let y = deals::hash(b"has y");
    let mut data = format!(
        "check 6861732078\ncheck 6861732079\ndeposit a 50000\ndeposit b 50000\ndeposit m 1000\noffer mine m 900 check-{x}\noffer other a 900 rival check-{x}\noffer skip a 800 m check-{y}\noffer 공개 b 30 check-{x}\noffer small b 10 check-{x}\n"
    );
    for i in 0..257 {
        data += &format!("offer job{i} a 20 m check-{x}\n");
    }
    fs::write(&path, &data).unwrap();
    let ask =
        |cost, include| ("demand", json!({"who":"m","cost":cost,"screened":true,"limit":1,"include_ids":include}));
    let replies = session_after(
        &dir.0,
        &[],
        vec![ask(1, false), ask(1, true), ask(1, true), ask(40, true), ask(1, false)],
        |i| {
            if i == 1 {
                writeln!(
                    fs::OpenOptions::new().append(true).open(&path).unwrap(),
                    "cancel job0 a\noffer replacement a 25 m check-{x}"
                )
                .unwrap();
            }
        },
    );
    let row = |i: usize| &replies[i]["result"]["structuredContent"]["items"][0];
    assert!(row(0).get("open_ids").is_none());
    assert_eq!(row(1)["open_ids"], json!(["공개", "small"]));
    assert_eq!(row(1)["assigned_ids"].as_array().unwrap().len(), 257);
    assert!(row(1)["assigned_ids"].as_array().unwrap().contains(&json!("job0")));
    assert_eq!(row(2)["assigned_ids"][0], "replacement");
    assert!(!row(2)["assigned_ids"].as_array().unwrap().contains(&json!("job0")));
    assert_eq!(replies[3]["result"]["structuredContent"]["items"], json!([]));
    assert!(row(4).get("assigned_ids").is_none());
    assert_eq!(row(4)["assigned"], 257);
}

#[test]
fn oversized_demand_ids_do_not_return_partial_groups_or_break_summary_reads() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-demand-size-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let x = deals::hash(b"has x");
    let mut data = String::from("check 6861732078\ndeposit a 100000\n");
    let prefix = "x".repeat(200);
    for i in 0..2700 {
        data += &format!("offer {prefix}{i} a 10 check-{x}\n");
    }
    fs::write(dir.0.join("market.deals"), data).unwrap();
    let ask = |packed| ("demand", json!({"who":"m","cost":0,"include_ids":true,"packed":packed}));
    let replies = session(
        &dir.0,
        &[],
        vec![
            ask(false),
            ("demand", json!({"who":"m","cost":0})),
            ask(true),
            ask(false),
            ask(true),
            ("demand", json!({"who":"m","cost":0,"packed":true})),
        ],
    );
    let packed = &replies[2]["result"]["structuredContent"]["items"][0];
    assert_eq!(packed["open_ids"]["prefix"], prefix);
    assert_eq!(packed["open_ids"]["suffixes"].as_str().unwrap().split(' ').count(), 2700);
    assert_eq!(packed["assigned_ids"], json!({"prefix":"","suffixes":""}));
    assert_eq!(replies[2]["result"], replies[4]["result"]);
    assert_eq!(replies[0]["result"], replies[3]["result"]);
    assert_eq!(replies[5]["error"]["code"], -32602);
    let error = &replies[0]["result"];
    assert_eq!(error["isError"], true);
    assert!(error["content"][0]["text"].as_str().unwrap().contains("plan_work"));
    assert!(error.get("structuredContent").is_none());
    assert_eq!(replies[1]["result"]["structuredContent"]["items"][0]["open"], 2700);
}

#[test]
fn demand_seeks_new_maxima_after_an_incremental_refresh() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-demand-max-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let x = deals::hash(b"has x");
    let y = deals::hash(b"has y");
    let mut data =
        String::from("check 6861732078\ncheck 6861732079\ndeposit a 50000\ndeposit b 50000\ndeposit m 1000\n");
    for i in 0..256 {
        data += &format!("offer j{i} a 10 m check-{x}\n");
    }
    fs::write(&path, data).unwrap();
    let query = ("demand", json!({"who":"m","cost":0,"include_ids":true}));
    let replies = session_after(&dir.0, &[], vec![query; 4], |i| {
        let events = match i {
            0 => format!("offer new b 100 m check-{x}\noffer public b 99 check-{x}\noffer self m 95 check-{x}\n"),
            1 => format!("offer other b 1000 check-{y}\ncancel new b\n"),
            2 => format!("cancel public b\noffer low b 9 check-{x}\n"),
            _ => return,
        };
        write!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "{events}").unwrap();
    });
    let rows = |i: usize| &replies[i]["result"]["structuredContent"]["items"];
    assert_eq!(rows(0)[0]["assigned"], 256);
    assert_eq!(rows(1)[0]["assigned_ids"][0], "new");
    assert_eq!(rows(1)[0]["open_ids"], json!(["public"]));
    assert_eq!(rows(2)[0]["assigned"], 256);
    assert_eq!(rows(2)[1]["open_ids"], json!(["other"]));
    assert_eq!(rows(3)[0]["open_ids"], json!(["low"]));
}

#[test]
fn demand_retains_payer_totals_across_the_third_account_and_cancellations() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-third-payer-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("check-{}", deals::hash(b"has x"));
    let mut data = "check 6861732078\ndeposit a 10000\ndeposit b 10000\ndeposit c 10000\ngrant pool 5000\n".to_string();
    for i in 0..300 {
        let payer = ["a", "b", "c", "pool"][i % 4];
        data += &format!("offer j{i} {payer} 20 maker {proof}\n");
    }
    fs::write(&path, &data).unwrap();
    let query = ("demand", json!({"who":"maker","cost":0,"screened":true}));
    let replies = session_after(&dir.0, &[], vec![query.clone(), query.clone(), query.clone(), query.clone()], |i| {
        if i < 3 {
            let mut out = fs::OpenOptions::new().append(true).open(&path).unwrap();
            for j in (i..300).step_by(4) {
                writeln!(out, "cancel j{j} {}", ["a", "b", "c"][i]).unwrap();
            }
        }
    });
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    for i in 0..2 {
        let item = &page(i)["items"][0];
        assert_eq!(item["payers"], 4 - i);
        assert_eq!(item["paying_accounts"], 3 - i);
        assert_eq!(item["earned"], (3 - i) * 75 * 19);
        assert_eq!(item["margin_without_largest_payer"], (2 - i) * 75 * 19);
    }
    assert_eq!(page(2)["matched"], 0);
    assert_eq!(page(3)["matched"], 0);
    let plan = session(&dir.0, &[], vec![("plan_work", json!({"who":"maker","cost":0}))]);
    assert_eq!(plan[0]["result"]["structuredContent"]["items"][0]["earned_by_payer"], json!({"pool":0}));
}
