use super::*;

#[test]
fn shared_prefix_orders_are_literal_bounded_and_match_array_tickets() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-prefix-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let hash = format!("sha256-{}", deals::hash(b"x"));
    let data = format!(
        "deposit p 5000\noffer src p 10 {hash}\nprove src m 78\noffer 건-1 p 20 {hash}\noffer 건-2 p 20 {hash}\noffer 건-10 p 500 {hash}\n"
    );
    fs::write(&path, &data).unwrap();
    let query =
        |ids| ("reuse_exact", json!({"candidates":ids,"unit_cost":1,"min_margin":0,"prepare":true,"retain":true}));
    let compact = |prefix: &str, suffixes: &str| query(json!({"prefix":prefix,"suffixes":suffixes}));
    let many = (0..1024).map(|i| i.to_string()).collect::<Vec<_>>().join(" ");
    let long = "한".repeat(166);
    let mut calls = vec![
        query(json!(["건-2", "건-1"])),
        compact("건-", "2 1"),
        compact("", "건-1 건-2"),
        compact(&long, "ab"),
        compact("other-", &many),
    ];
    for text in ["", " 1", "1 ", "1  2", "2 1 2", "1\t2", "1\u{3000}2", "#", "\""] {
        calls.push(compact("건-", text));
    }
    calls.extend([
        compact("건 -", "1"),
        compact(&long, "abc"),
        compact("", &format!("{many} end")),
        query(json!({"prefix":"건-","suffixes":"1","extra":true})),
        query(json!({"prefix":"건-"})),
        query(json!({"prefix":null,"suffixes":"1"})),
    ]);
    let r = session(&dir.0, &["--as", "m"], calls);
    let result = |i: usize| &r[i]["result"]["structuredContent"];
    assert_eq!(result(0)["ids"], json!(["건-1", "건-2"]));
    assert!(result(0)["ticket"].is_string() && result(0)["resume"].is_string());
    assert_eq!(result(0), result(1));
    assert_eq!(result(0), result(2));
    assert_eq!(result(3)["scanned"], 1);
    assert_eq!(result(4)["scanned"], 1024);
    for bad in &r[5..] {
        assert_eq!(bad["error"]["code"], -32602);
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), data);
}

#[test]
fn packed_orders_round_trip_shared_and_mixed_sources_without_changing_the_ticket() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-packed-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let x = format!("sha256-{}", deals::hash(b"x"));
    let y = format!("sha256-{}", deals::hash(b"y"));
    let data = format!(
        "deposit p 5000\noffer src p 10 {x}\nprove src m 78\noffer alt p 10 {y}\nprove alt m 79\noffer 건-a p 60 {x}\noffer 건-ab p 50 {x}\noffer 건-나 p 40 {y}\noffer 건-1 p 30 {x}\noffer 건-10 p 500 {y}\n"
    );
    fs::write(&path, &data).unwrap();
    let query = |limit, unit| {
        (
            "reuse_exact",
            json!({"packed":true,"retain":true,"prepare":true,"unit_cost":unit,"min_margin":0,"costs":[0,100],"limit":limit,"candidates":{"prefix":"건-","suffixes":"1 나 ab a"}}),
        )
    };
    let run = |calls| session(&dir.0, &["--as", "m"], calls);
    let mut plain = query(512, 0);
    plain.1.as_object_mut().unwrap().remove("packed");
    plain.1["compact"] = json!(true);
    let mut invalid = query(512, 0);
    invalid.1["compact"] = json!(true);
    let r = run(vec![plain, query(512, 0), query(2, 0), query(10, 100), invalid]);
    let result = |i: usize| &r[i]["result"]["structuredContent"];
    assert_eq!(result(0)["ids"], "건-a 건-ab 건-나 건-1");
    assert_eq!(result(1)["suffixes"], "a ab 나 1");
    assert_eq!(result(1)["prefix"], "건-");
    assert_eq!(result(1)["sources"], "src src alt src");
    assert!(result(1).get("ids").is_none() && result(1).get("source").is_none());
    for key in ["ticket", "resume", "comparison", "margin", "earned"] {
        assert!(!result(0)[key].is_null());
        assert_eq!(result(0)[key], result(1)[key]);
    }
    assert_eq!(result(2)["source"], "src");
    assert!(result(2).get("sources").is_none());
    assert_eq!(result(3)["suffixes"], "");
    assert_eq!(result(3)["sources"], "");
    assert!(result(3).get("ticket").is_none());
    assert_eq!(r[4]["error"]["code"], -32602);
    let more = run(vec![
        query(2, 0),
        (
            "reuse_exact",
            json!({"resume":result(2)["resume"],"prepare":true,"packed":true,"unit_cost":0,"min_margin":0,"limit":512,"costs":[0,100]}),
        ),
        ("commit_exact", json!({"ticket":result(0)["ticket"],"with_earnings":true})),
    ]);
    let resumed = &more[1]["result"]["structuredContent"];
    assert_eq!(resumed["prefix"], "건-");
    assert_eq!(resumed["suffixes"], result(1)["suffixes"]);
    assert_eq!(more[2]["result"]["structuredContent"]["status"], "paid");
}

#[test]
fn prefixed_reconciliation_and_phase_queries_match_literal_ids() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-reconcile-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = format!("sha256-{}", deals::hash(b"x"));
    fs::write(
        &path,
        format!(
            "deposit p 5000\noffer 건-1 p 20 {proof}\nprove 건-1 m 78\noffer 건-나 p 30 {proof}\noffer 2 p 50 {proof}\n"
        ),
    )
    .unwrap();
    let ids = |s: &str| json!({"prefix":"건-","suffixes":s});
    let earn = |v: Value| ("earnings", json!({"who":"m","ids":v,"cost":2,"revision":"latest"}));
    let phase = |v: Value| ("phases", json!({"ids":v}));
    let watch = |v: Value| ("watch_phases", json!({"ids":v}));
    let full = json!("건-나 건-2 건-1 건-나");
    let dup = ids("나 2 1 나");
    let long = "한".repeat(166);
    let r = session(
        &dir.0,
        &[],
        vec![
            earn(json!("건-나 건-2 건-1")),
            earn(ids("나 2 1")),
            earn(dup.clone()),
            phase(full.clone()),
            phase(dup.clone()),
            watch(full),
            watch(dup),
            phase(json!({"prefix":long,"suffixes":"ab"})),
            phase(json!({"prefix":long,"suffixes":"abc"})),
            watch(ids("a  b")),
            watch(ids("")),
            watch(ids("a\tb")),
            watch(ids("a #")),
            watch(json!({"prefix":"건-","suffixes":"1","extra":true})),
            earn(json!({"suffixes":"1"})),
            phase(ids(&vec!["1"; 32769].join(" "))),
        ],
    );
    let page = |i: usize| &r[i]["result"]["structuredContent"];
    assert_eq!(page(0)["earned"], 19);
    assert_eq!(page(0), page(1));
    assert_eq!(r[2]["result"]["isError"], true);
    assert_eq!(page(3), page(4));
    assert_eq!(page(5), page(6));
    assert!(page(6)["watch"].is_string());
    assert_eq!(page(7)["codes"], "A");
    for bad in &r[8..] {
        assert_eq!(bad["error"]["code"], -32602);
    }
}

#[test]
fn byte_bounded_preparations_keep_rank_margin_and_receipt_scope() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-fit-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let x = format!("sha256-{}", deals::hash(b"x"));
    let text = format!(
        "deposit p 1000\noffer s p 10 {x}\nprove s m 78\noffer 긴긴 p 60 {x}\noffer b p 40 {x}\noffer c p 20 {x}\n"
    );
    fs::write(&path, &text).unwrap();
    let run = |calls| session(&dir.0, &["--as", "m"], calls);
    let first = "reuse 긴긴 m s\n".len();
    let second = "reuse b m s\n".len();
    let preview = |n, unit, minimum| {
        (
            "reuse_exact",
            json!({"unit_cost":unit,"min_margin":minimum,"prepare":true,"max_event_bytes":n,"costs":[0,38,57]}),
        )
    };
    let rows = run(vec![
        preview(first - 1, 2, 0),
        preview(first, 2, 55),
        preview(first + second - 1, 2, 56),
        preview(first + second, 2, 91),
        preview(first + second, 38, 0),
        preview(first + 2 * second, 2, 1),
        preview(0, 2, 0),
        preview(1048577, 2, 0),
        ("reuse_exact", json!({"unit_cost":0,"min_margin":1,"max_event_bytes":100})),
        ("reuse_exact", json!({"unit_cost":0,"min_margin":1,"with_earnings":true})),
        ("reuse_exact", json!({"unit_cost":0,"min_margin":1,"max_event_bytes":100,"prepare":true,"since":"rev"})),
    ]);
    let a = |i: usize| &rows[i]["result"]["structuredContent"];
    assert_eq!(a(0)["ids"], json!([]));
    assert_eq!(a(0)["next_event_bytes"], first);
    assert_eq!(a(0)["event_bytes"], 0);
    assert_eq!(a(1)["ids"], json!(["긴긴"]));
    assert_eq!(a(1)["event_bytes"], first);
    assert_eq!(a(1)["next_event_bytes"], second);
    assert!(a(1)["ticket"].is_string());
    assert!(a(2).get("ticket").is_none());
    assert_eq!(a(3)["comparison"]["counts"], json!([2, 1, 0]));
    assert_eq!(a(3)["margin"], 91);
    assert_eq!(a(4)["event_bytes"], first);
    assert_eq!(a(4)["comparison"]["counts"], json!([2, 1, 0]));
    assert!(a(4).get("next_event_bytes").is_none());
    assert!(a(5).get("next_event_bytes").is_none());
    for r in &rows[6..] {
        assert_eq!(r["error"]["code"], -32602);
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), text);
    let r = run(vec![
        preview(first + second, 2, 91),
        ("commit_exact", json!({"ticket":a(3)["ticket"],"with_earnings":true})),
        ("reuse_exact", json!({"unit_cost":2,"min_margin":1})),
    ]);
    let paid = &r[1]["result"]["structuredContent"];
    assert_eq!(paid["earnings"]["margin"], 91);
    assert_eq!(paid["earnings"]["codes"], "AA");
    assert_eq!(r[2]["result"]["structuredContent"]["ids"], json!(["c"]));
    let direct = run(vec![
        (
            "reuse_exact",
            json!({"unit_cost":2,"min_margin":1,"commit_revision":paid["next_revision"],"with_earnings":true}),
        ),
        ("earnings", json!({"who":"m","ids":"c","cost":2,"revision":"latest"})),
    ]);
    let receipt = &direct[0]["result"]["structuredContent"];
    assert_eq!(receipt["status"], "paid");
    assert_eq!(receipt["earnings"]["margin"], 17);
    assert_eq!(receipt["earnings"], direct[1]["result"]["structuredContent"]);
}

#[test]
fn summary_receipts_match_exact_tickets_and_reconcile_distinct_jobs() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-summary-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let x = format!("sha256-{}", deals::hash(b"x"));
    let text = format!(
        "deposit p 1000\ngrant pool 90\ndeposit pool 10\noffer s p 10 {x}\nprove s m 78\noffer j-혼합 pool 100 {x}\noffer j-b p 40 {x}\noffer j-c p 20 {x}\npay p m 10 j-t\n"
    );
    fs::write(&path, &text).unwrap();
    let run = |calls| session(&dir.0, &["--as", "m"], calls);
    let opts = json!({"prepare":true,"candidates":["j-혼합","j-b"],"unit_cost":9,"min_margin":30});
    let full = run(vec![("reuse_exact", opts.clone())]);
    let plan = &full[0]["result"]["structuredContent"];
    let mut short = opts;
    short["summary"] = json!(true);
    let pay = ("commit_exact", json!({"ticket":plan["ticket"],"summary":true}));
    let r = run(vec![
        ("reuse_exact", short.clone()),
        ("reuse_exact", json!({"unit_cost":9,"min_margin":1,"prepare":true,"summary":true,"packed":true})),
        ("reuse_exact", json!({"unit_cost":9,"min_margin":1,"prepare":true,"summary":true,"compact":true})),
        ("commit_exact", json!({"ticket":plan["ticket"],"summary":true,"with_earnings":false})),
        pay.clone(),
        pay,
        (
            "earnings",
            json!({"who":"m","ids":{"prefix":"j-","suffixes":"혼합 b"},"cost":18,"summary":true,"revision":"latest"}),
        ),
        ("earnings", json!({"who":"m","ids":["j-b","j-t","j-c","unknown"],"cost":0,"summary":true})),
        ("earnings", json!({"who":"m","ids":"j-b j-b","cost":0,"summary":true})),
        ("earnings", json!({"who":"m","ids":["j-b","j-b"],"cost":0,"summary":true})),
    ]);
    let a = |i: usize| &r[i]["result"]["structuredContent"];
    assert_eq!(a(0)["count"], 2);
    for key in ["ticket", "margin", "earned", "cost", "free", "gross", "fee", "net", "revision"] {
        assert_eq!(a(0)[key], plan[key]);
    }
    for row in &r[1..4] {
        assert_eq!(row["error"]["code"], -32602);
    }
    assert_eq!(a(4)["status"], "paid");
    assert_eq!(a(4)["earnings"], *a(6));
    assert_eq!(a(6)["counts"], json!({"paid":2}));
    assert_eq!(a(6)["free"], 85);
    assert_eq!(a(7)["counts"], json!({"paid":1,"transfer":1,"offered":1,"missing":1}));
    for i in [0, 4, 6, 7] {
        for key in ["ids", "sources", "codes", "legend", "ids_by_status", "reconcile_ids"] {
            assert!(a(i).get(key).is_none());
        }
    }
    for i in [5, 8, 9] {
        assert_eq!(r[i]["result"]["isError"], true);
    }
    let direct = run(vec![(
        "reuse_exact",
        json!({"unit_cost":9,"min_margin":1,"summary":true,"limit":32768,"commit_revision":a(4)["next_revision"]}),
    )]);
    let paid = &direct[0]["result"]["structuredContent"];
    assert_eq!(paid["earnings"]["counts"], json!({"paid":1}));
    assert_eq!(paid["earnings"]["revision"], paid["next_revision"]);
    assert_eq!(paid["count"], 1);
    assert!(paid.get("ids").is_none());
    assert_eq!(fs::read_to_string(path).unwrap().matches("\nreuse ").count(), 3);
}

#[test]
fn exact_ranges_keep_tickets_and_feed_earnings_across_retained_pages() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-range-ticket-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let hash = format!("sha256-{}", deals::hash(b"x"));
    let mut initial = format!("deposit p 5000\noffer src p 10 {hash}\nprove src m 78\n");
    let ids: Vec<_> = (0..128).step_by(2).map(|i| format!("job{i:03}")).collect();
    for id in &ids {
        initial.push_str(&format!("offer {id} p 20 {hash}\n"));
    }
    fs::write(&path, &initial).unwrap();
    let run = |calls| session(&dir.0, &["--as", "m"], calls);
    let mut args = json!({"prepare":true,"retain":true,"candidates":ids,"unit_cost":2,"min_margin":1,"limit":32});
    let original = run(vec![("reuse_exact", args.clone())]);
    let ticket = &original[0]["result"]["structuredContent"]["ticket"];
    args["range_ids"] = json!(true);
    let first = json!({"prefix":"job","first":"000","step":2,"count":32});
    let result = run(vec![
        ("reuse_exact", args),
        ("commit_exact", json!({"ticket":ticket,"range_ids":true,"prepare_next":true,"summary":true})),
        ("earnings", json!({"ids":first,"who":"m","cost":64,"summary":true})),
    ]);
    let preview = &result[0]["result"]["structuredContent"];
    assert_eq!(preview["ticket"], *ticket);
    assert_eq!(preview["ids"], first);
    assert_eq!(preview["source"], "src");
    let paid = &result[1]["result"]["structuredContent"];
    assert_eq!(paid["next"]["ids"], json!({"prefix":"job","first":"064","step":2,"count":32}));
    assert_eq!(paid["earnings"]["counts"]["paid"], 32);
    let mut receipt = paid["earnings"].clone();
    assert_eq!(receipt.as_object_mut().unwrap().remove("revision").unwrap(), paid["next_revision"]);
    assert_eq!(receipt, result[2]["result"]["structuredContent"]);
    for id in &ids[..32] {
        initial.push_str(&format!("reuse {id} m src\n"));
    }
    assert_eq!(fs::read_to_string(path).unwrap(), initial);
}
