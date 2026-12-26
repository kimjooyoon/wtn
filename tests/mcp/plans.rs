use super::*;

#[test]
fn plan_separates_contested_orders_and_aggregates_each_payer_before_costs() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-plan-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let mut data = String::from("deposit maker 200\ndeposit alice 500\ngrant bob 8\ndeposit bob 20\ngrant pool 30\n");
    for rule in ["starts report", "starts other"] {
        let hex = rule.as_bytes().iter().map(|b| format!("{b:02x}")).collect::<String>();
        data += &format!("check {hex}\n");
    }
    let rule = format!("check-{}", deals::hash(b"starts report"));
    let other = format!("check-{}", deals::hash(b"starts other"));
    let digest = format!("sha256-{}", deals::hash(b"report"));
    data += &format!(
        "offer mine maker 100 {rule}\noffer digest alice 90 {digest}\noffer rival alice 120 rival {rule}\noffer judged alice 100 maker\noffer open alice 70 {other}\noffer a alice 21 maker {rule}\noffer b bob 21 maker {rule}\noffer c alice 11 {rule}\noffer gift pool 30 {rule}\n"
    );
    fs::write(&path, &data).unwrap();
    let run = |calls| session(&dir.0, &[], calls);
    let plan = |cost| ("plan_work", json!({"who":"maker","cost":cost}));
    let result = run(vec![
        plan(32i64),
        plan(0),
        plan(256_000_000_000),
        plan(-1),
        plan(256_000_000_001),
        ("plan_work", json!({"who":"maker"})),
        ("plan_work", json!({"who":"maker","cost":0,"scan":257})),
        ("plan_work", json!({"who":"maker","cost":0,"scan":0})),
        ("plan_work", json!({"who":"maker","cost":0.5})),
        ("plan_work", json!({"who":"maker","cost":32,"scan":2})),
    ]);
    let page = |i: usize| &result[i]["result"]["structuredContent"];
    assert_eq!(page(0)["scanned"], 7);
    assert_eq!(page(0)["skipped"], 2);
    assert!(page(0)["next_cursor"].is_null());
    let groups = page(0)["items"].as_array().unwrap();
    assert_eq!(groups.len(), 2);
    assert_eq!(
        groups[0],
        json!({"proof":rule,"rules":"starts report","assigned_ids":["a","b"],"open_ids":["gift","c"],
        "payers":3,"earned_by_payer":{"alice":29,"bob":13,"pool":0},"gross":83,"fee":7,"net":76,"earned":42,"margin":10,"assigned_margin":0,"margin_without_largest_payer":-19})
    );
    assert_eq!(groups[1]["margin"], 34);
    assert_eq!(groups[1]["assigned_margin"], -32);
    assert_eq!(groups[1]["margin_without_largest_payer"], -32);
    assert_eq!(page(1)["items"][0]["margin"], 42);
    assert_eq!(page(2)["items"][0]["margin"], -255_999_999_958i64);
    assert!(result[3..9].iter().all(|r| r["error"]["code"] == -32602));
    assert_eq!(page(9)["items"], json!([]));
    let demand = run(vec![
        ("demand", json!({"who":"maker","cost":32,"limit":1})),
        ("demand", json!({"who":"maker","cost":32,"cursor":"bad"})),
        ("demand", json!({"who":"maker","cost":32,"limit":0})),
    ]);
    assert_eq!(
        demand[0]["result"]["structuredContent"],
        json!({"day":0,"who":"maker","cost":32,
        "scanned":7,"skipped":2,"groups":2,"items":[{"proof":rule,"rules":"starts report",
        "assigned":2,"open":2,"paying_accounts":2,"payers":3,"gross":83,"fee":7,"net":76,
        "earned":42,"margin":10,"assigned_margin":0,"margin_without_largest_payer":-19}]})
    );
    assert!(demand[1..].iter().all(|r| r["error"]["code"] == -32602));
    let rest = run(vec![("plan_work", json!({"who":"maker","cost":32,"cursor":page(9)["next_cursor"]}))]);
    assert_eq!(rest[0]["result"]["structuredContent"]["items"], page(0)["items"]);
    assert_eq!(fs::read_to_string(&path).unwrap(), data);
    let replies = session(
        &dir.0,
        &["--as", "maker"],
        vec![
            ("give_many", json!({"ids":["a","b","gift","c"],"text":"report"})),
            ("balances", json!({"people":["maker"]})),
            plan(32),
        ],
    );
    for field in ["fee", "gross", "net"] {
        assert_eq!(replies[0]["result"]["structuredContent"][field], groups[0][field]);
    }
    assert_eq!(replies[1]["result"]["structuredContent"]["accounts"]["maker"], json!({"earned":142,"free":34}));
    assert_eq!(replies[2]["result"]["structuredContent"]["items"], json!([groups[1]]));
}

#[test]
fn plans_keep_large_rewards_and_repeated_payers_across_pages() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-plan-pages-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let proof = deals::hash(b"has x");
    let mut data = "check 6861732078\n".to_string();
    for n in 0..257 {
        data += &format!("deposit buyer 1000000000\noffer j{n:03} buyer 1000000000 check-{proof}\n");
    }
    fs::write(dir.0.join("market.deals"), data).unwrap();
    let read = |args| session(&dir.0, &[], vec![("plan_work", args)])[0]["result"]["structuredContent"].clone();
    let first = read(json!({"who":"maker","cost":1}));
    let second = read(json!({"who":"maker","cost":1,"cursor":first["next_cursor"]}));
    assert_eq!(first["scanned"], 256);
    assert_eq!(second["scanned"], 1);
    assert!(second["next_cursor"].is_null());
    let a = &first["items"][0];
    let b = &second["items"][0];
    assert_eq!(a["open_ids"][255], "j255");
    assert_eq!(b["open_ids"][0], "j256");
    assert_eq!(a["earned_by_payer"]["buyer"], 243_200_000_000u64);
    assert_eq!(a["margin"], 243_199_999_999u64);
    assert_eq!(b["margin"], 949_999_999);
    assert_eq!(a["margin_without_largest_payer"], -1);
    assert_eq!(b["proof"], a["proof"]);
    let reply = session(&dir.0, &[], vec![("demand", json!({"who":"maker","cost":1}))]);
    let g = &reply[0]["result"]["structuredContent"]["items"][0];
    assert_eq!(g["margin"], 244_149_999_999u64);
    assert_eq!(g["margin_without_largest_payer"], -1);
    assert_eq!(g["open"], 257);
}

#[test]
fn draft_plan_ranks_earned_units_and_rechecks_before_delivery() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-draft-plan-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("sha256-{}", deals::hash(b"hello"));
    let rule = format!("check-{}", deals::hash(b"starts he"));
    let initial = format!(
        "deposit p 1000\ndeposit m 100\ngrant pool 500\ncheck 737461727473206865\noffer j3 p 20 {proof}\noffer j2 p 20 m {rule}\noffer j1 p 10 {proof}\noffer j4 pool 300 {proof}\noffer j5 m 50 {proof}\noffer j6 p 40 other {proof}\noffer j7 p 20\noffer j8 p 100 sha256-{}\n",
        deals::hash(b"other")
    );
    fs::write(&path, &initial).unwrap();
    let plan = |ids: Value| ("draft_plan", json!({"who":"m","ids":ids,"cost":39,"text":"hello","limit":2}));
    let replies = session(
        &dir.0,
        &[],
        vec![
            plan(json!({"prefix":"j","suffixes":"9 8 7 6 5 4 3 2 1"})),
            plan(json!("j1 j2 j3 j4 j5 j6 j7 j8 j9")),
            plan(json!(["j3", "j1", "j2", "j4", "j5", "j6", "j7", "j8", "j9"])),
            plan(json!("j2 j2")),
            plan(json!(["j1", "j1"])),
            plan(json!([])),
            plan(json!("j7 j8")),
        ],
    );
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(0), page(1));
    assert_eq!(page(0), page(2));
    assert_eq!(page(0)["ids"], json!(["j2", "j3"]));
    assert_eq!(page(0)["eligible"], 3);
    assert_eq!(page(0)["margin"], -1);
    assert_eq!(page(0)["earned"], 38);
    assert_eq!(page(0)["fee"], 2);
    assert_eq!(page(0)["free"], 0);
    assert_eq!(page(0)["scanned"], 9);
    assert_eq!(page(6)["ids"], json!([]));
    assert_eq!(page(6)["margin"], -39);
    for r in &replies[3..5] {
        assert_eq!(r["result"]["isError"], true);
    }
    assert_eq!(replies[5]["error"]["code"], -32602);
    assert_eq!(fs::read_to_string(&path).unwrap(), initial);
    let give = ("give_many", json!({"ids":page(0)["ids"],"text":"hello","min_total_earned":page(0)["earned"]}));
    let paid = session(&dir.0, &["--as", "m"], vec![give.clone(), give, plan(json!("j1 j2 j3"))]);
    for key in ["earned", "fee", "gross", "free"] {
        assert_eq!(paid[0]["result"]["structuredContent"][key], page(0)[key]);
    }
    assert_eq!(paid[1]["result"]["isError"], true);
    assert_eq!(paid[2]["result"]["structuredContent"]["ids"], json!(["j1"]));
}

#[test]
fn draft_groups_follow_the_requested_maker_scope_and_revision() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-group-plan-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("check-{}", deals::hash(b"starts he"));
    let mut data = format!(
        "deposit p 1000\ndeposit m 100\ncheck 737461727473206865\noffer a p 10 m {proof}\noffer b p 20 {proof}\noffer c p 30 other {proof}\noffer d m 40 {proof}\n"
    );
    fs::write(&path, &data).unwrap();
    let group =
        |who, scope| ("draft_plan", json!({"who":who,"text":"hello","cost":1,"ids":{"proof":proof,"scope":scope}}));
    let demand = ("demand", json!({"who":"m","cost":1}));
    let bad = |ids: Value| ("draft_plan", json!({"who":"m","text":"hello","cost":1,"ids":ids}));
    let calls = vec![
        demand.clone(),
        group("m", "assigned"),
        group("m", "open"),
        group("m", "both"),
        group("m", "both"),
        demand,
        group("other", "both"),
        group("m", "both"),
        group("m", "bad"),
        bad(json!({"proof":"check-invalid","scope":"both"})),
        bad(json!({"proof":proof})),
        bad(json!({"proof":proof,"scope":"open","prefix":"a"})),
    ];
    let replies = session_after(&dir.0, &[], calls, |i| {
        if i == 3 {
            let delta = format!("cancel b p\noffer e p 100 {proof}\noffer f p 60 m {proof}\n");
            fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(delta.as_bytes()).unwrap();
            data += &delta;
        }
    });
    let ids = |i: usize| &replies[i]["result"]["structuredContent"]["ids"];
    assert_eq!(ids(1), &json!(["a"]));
    assert_eq!(ids(2), &json!(["b"]));
    assert_eq!(ids(3), &json!(["b", "a"]));
    assert_eq!(ids(4), &json!(["e", "f", "a"]));
    assert_eq!(ids(6), &json!(["e", "d", "c"]));
    assert_eq!(ids(7), ids(4));
    for r in &replies[8..] {
        assert_eq!(r["error"]["code"], -32602);
    }
    assert_eq!(fs::read_to_string(path).unwrap(), data);
}

#[test]
fn repeated_group_plans_recheck_each_draft_and_replace_equal_rewards() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-draft-repeat-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("check-{}", deals::hash(b"starts he"));
    let mut data =
        format!("deposit p 100000\ngrant pool 1000\ncheck 737461727473206865\noffer zero pool 100 {proof}\n");
    for i in 0..80 {
        data += &format!("offer job{i:02} p 20 {proof}\n");
    }
    fs::write(&path, &data).unwrap();
    let plan = |text, limit, cost| {
        (
            "draft_plan",
            json!({"who":"maker","ids":{"proof":proof,"scope":"open"},"text":text,"limit":limit,"cost":cost}),
        )
    };
    let replies = session_after(
        &dir.0,
        &[],
        vec![
            plan("miss", 1, 1),
            plan("hello", 64, 10),
            plan("miss", 64, 15),
            plan("he", 1, 20),
            plan("he", 2, 20),
            plan("hello", 64, 0),
        ],
        |i| {
            if i == 3 {
                let delta = format!("cancel job00 p\noffer first p 20 {proof}\n");
                fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(delta.as_bytes()).unwrap();
                data += &delta;
            }
        },
    );
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    for i in [0, 2] {
        assert_eq!(page(i)["scanned"], 81);
        assert_eq!(page(i)["ids"], json!([]));
        assert_eq!(page(i)["eligible"], 0);
    }
    assert_eq!(page(1)["eligible"], 80);
    assert_eq!(page(1)["margin"], 64 * 19 - 10);
    assert_eq!(page(1)["ids"][63], "job63");
    assert_eq!(page(3)["ids"], json!(["job00"]));
    assert_eq!(page(3)["margin"], -1);
    assert_eq!(page(4)["ids"], json!(["first", "job01"]));
    assert_eq!(page(5)["ids"][0], "first");
    assert_eq!(page(5)["ids"][63], "job63");
    assert_eq!(fs::read_to_string(path).unwrap(), data);
}

#[test]
fn demand_revision_pins_the_draft_and_expires_after_a_live_refresh() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-demand-revision-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("check-{}", deals::hash(b"has x"));
    let data =
        format!("deposit a 1000\ndeposit b 1000\ncheck 6861732078\noffer a1 a 40 m {proof}\noffer b1 b 40 m {proof}\n");
    fs::write(&path, &data).unwrap();
    let demand =
        |revision: &str| ("demand", json!({"who":"m","cost":10,"screened":true,"costs":[10,50],"revision":revision}));
    let plan = |revision: &str| {
        ("draft_plan", json!({"who":"m","text":"x","cost":10,"ids":{"proof":proof,"scope":"both"},"revision":revision}))
    };
    let first = session(&dir.0, &[], vec![demand("latest")]);
    let rev = first[0]["result"]["structuredContent"]["revision"].as_str().unwrap();
    let token = format!("snapshot-{rev}");
    let replies = session_after(
        &dir.0,
        &[],
        vec![
            demand("snapshot"),
            plan(rev),
            demand(&token),
            plan(&token),
            plan(rev),
            demand(rev),
            demand("latest"),
            demand(&token),
            demand("bad"),
        ],
        |i| {
            if i == 1 {
                writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "cancel b1 b").unwrap();
            }
        },
    );
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(0)["revision"], token);
    assert_eq!(page(0), page(2));
    assert_eq!(page(0)["matched_by_cost"], json!([1, 0]));
    assert_eq!(page(1)["ids"], json!(["a1", "b1"]));
    assert_eq!(page(1)["ids"], page(3)["ids"]);
    assert_eq!(page(3)["revision"], token);
    for (i, reason) in [(4, "ledger_changed"), (5, "ledger_changed"), (7, "snapshot_expired")] {
        assert!(replies[i]["result"]["content"][0]["text"].as_str().unwrap().starts_with(reason));
    }
    assert_ne!(page(6)["revision"], rev);
    assert_eq!(page(6)["matched_by_cost"], json!([0, 0]));
    assert_eq!(replies[8]["error"]["code"], -32602);
    assert_eq!(fs::read_to_string(&path).unwrap(), format!("{data}cancel b1 b\n"));
}
