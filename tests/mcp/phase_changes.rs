use super::*;

#[test]
fn guarded_phase_poll_defers_without_consuming_changes() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-guarded-poll-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    fs::write(&path, "deposit p 100\noffer a p 10\n").unwrap();
    let start = ("watch_phases", json!({"ids":["a","new","a"]}));
    let first = session(&dir.0, &[], vec![start.clone()]);
    let baseline = &first[0]["result"]["structuredContent"];
    let append = "cancel a p\noffer new p 10\n";
    let poll = |rev: Value| json!({"watch":baseline["watch"],"if_revision":rev});
    let stale = poll(baseline["revision"].clone());
    let mut calls = vec![start, ("phase_changes", stale.clone()), ("phase_changes", poll(json!("latest")))];
    for flag in ["counts_only", "by_id", "compact", "distinct"] {
        let mut args = stale.clone();
        args[flag] = true.into();
        calls.push(("phase_changes", args));
    }
    calls.push(("phase_changes", json!({"watch":baseline["watch"]})));
    let replies = session_after(&dir.0, &[], calls, |i| {
        if i == 1 {
            fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(append.as_bytes()).unwrap();
        }
    });
    assert_eq!(replies[1]["result"]["structuredContent"]["changes"], json!({}));
    assert_eq!(replies[2]["error"]["code"], -32602);
    let delta = &replies[7]["result"]["structuredContent"];
    assert_eq!(delta["changes"], json!({"cancelled":[0,2],"offered":[1]}));
    assert_ne!(delta["revision"], baseline["revision"]);
    for reply in &replies[3..7] {
        assert_eq!(reply["result"]["structuredContent"], json!({"status":"deferred","revision":delta["revision"]}));
    }
}

#[test]
fn watch_reports_net_phases_and_rejects_lost_or_replaced_cursors() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-watch-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    fs::write(&path, "deposit p 100\noffer a p 10\n").unwrap();
    let start = ("watch_phases", json!({"ids":["a","new","a","unknown"]}));
    let first = session(&dir.0, &[], vec![start.clone()]);
    let baseline = &first[0]["result"]["structuredContent"];
    let poll = ("phase_changes", json!({"watch":baseline["watch"]}));
    let replies = session_after(
        &dir.0,
        &[],
        vec![
            poll.clone(),
            start.clone(),
            poll.clone(),
            ("phase_changes", json!({"watch":"wrong"})),
            poll.clone(),
            poll.clone(),
            start,
            ("watch_phases", json!({"ids":["new"]})),
            poll,
            ("watch_phases", json!({"ids":[]})),
            ("watch_phases", json!({"ids":vec!["a";32769]})),
        ],
        |i| {
            if i == 2 {
                writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "cancel a p\noffer new p 10")
                    .unwrap();
            }
        },
    );
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(1), baseline);
    assert_eq!(page(1)["phases"], json!(["offered", null, "offered", null]));
    assert_eq!(page(2)["changes"], json!({}));
    assert_eq!(page(2)["watch"], baseline["watch"]);
    assert_eq!(page(4)["changes"], json!({"cancelled":[0,2],"offered":[1]}));
    assert_ne!(page(4)["watch"], baseline["watch"]);
    assert_eq!(page(4)["revision"], page(6)["revision"]);
    assert_eq!(page(6)["phases"], json!(["cancelled", "offered", "cancelled", null]));
    assert_eq!(page(7)["phases"], json!(["offered"]));
    for i in [0, 3, 5, 8] {
        assert!(replies[i]["result"]["content"][0]["text"].as_str().unwrap().starts_with("watch_expired"));
    }
    for i in [9, 10] {
        assert_eq!(replies[i]["error"]["code"], -32602);
    }
}

#[test]
fn compact_ids_preserve_positions_and_reject_ambiguous_lists_before_replacing_a_watch() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-compact-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    fs::write(&path, "deposit p 100\noffer a p 10\npay p m 5 gift\n").unwrap();
    let array = ("watch_phases", json!({"ids":["a","미등록","gift","a"]}));
    let old = session(&dir.0, &[], vec![array]);
    let baseline = &old[0]["result"]["structuredContent"];
    let mut calls = vec![
        ("watch_phases", json!({"ids":"a 미등록 gift a"})),
        ("phases", json!({"ids":"gift a 미등록","revision":baseline["revision"]})),
        ("phases", json!({"ids":vec!["a";32768].join(" ")})),
    ];
    for invalid in ["", " a", "a ", "a  b", "a\tb", "a\nb", "a\u{a0}b", "a #b", "a b\""] {
        calls.push(("watch_phases", json!({"ids":invalid})));
    }
    calls.push(("watch_phases", json!({"ids":vec!["a";32769].join(" ")})));
    calls.push(("claims", json!({"ids":"a gift"})));
    let end = calls.len();
    calls.push(("phase_changes", json!({"watch":baseline["watch"]})));
    let replies = session_after(&dir.0, &[], calls, |i| {
        if i + 1 == end {
            writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "cancel a p").unwrap();
        }
    });
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(0)["watch"], baseline["watch"]);
    for (i, expected) in [(0, baseline["phases"].clone()), (1, json!(["given", "offered", null]))] {
        assert!(page(i).get("phases").is_none());
        let codes = page(i)["codes"].as_str().unwrap();
        assert!(codes.is_ascii());
        let decoded: Vec<_> = codes.chars().map(|c| page(i)["legend"].get(c.to_string()).unwrap()).collect();
        assert_eq!(json!(decoded), expected);
        assert_eq!(page(i)["revision"], baseline["revision"]);
    }
    assert_eq!(page(2)["codes"].as_str().unwrap().len(), 32768);
    for r in &replies[3..end] {
        assert_eq!(r["error"]["code"], -32602);
    }
    assert_eq!(page(end)["changes"], json!({"cancelled":[0,3]}));
}

#[test]
fn phase_ranges_share_a_cursor_with_flat_updates_and_keep_sparse_groups_flat() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-ranges-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let initial = "deposit p 100\ndeposit m 100\noffer a p 10\noffer b p 10 m\n";
    let ids = (0..32768)
        .map(|i| match i {
            5 | 7 => "b",
            10 => "missing",
            _ => "a",
        })
        .collect::<Vec<_>>()
        .join(" ");
    let start = ("watch_phases", json!({"ids":ids}));
    fs::write(&path, initial).unwrap();
    let first = session(&dir.0, &[], vec![start.clone()]);
    let token = &first[0]["result"]["structuredContent"]["watch"];
    let poll = |flag: Value| ("phase_changes", json!({"watch":token,"ranges":flag}));
    let run = |flag: bool| {
        fs::write(&path, initial).unwrap();
        session_after(
            &dir.0,
            &[],
            vec![start.clone(), poll(json!("true")), poll(json!(flag)), poll(json!(true))],
            |i| {
                if i == 0 {
                    writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "cancel a p\nclaim b m")
                        .unwrap();
                }
            },
        )
    };
    let flat = run(false);
    let compact = run(true);
    assert_eq!(compact[1]["error"]["code"], -32602);
    let a = &flat[2]["result"]["structuredContent"];
    let b = &compact[2]["result"]["structuredContent"];
    assert_eq!(a["watch"], b["watch"]);
    assert_eq!(a["revision"], b["revision"]);
    assert_eq!(a["changes"]["cancelled"].as_array().unwrap().len(), 32765);
    assert_eq!(b["changes"], json!({"cancelled":{"ranges":[[0,5],[6,7],[8,10],[11,32768]]},"open":[5,7]}));
    assert_eq!(compact[3]["result"]["isError"], true);
}

#[test]
fn decimal_watch_matches_expanded_tokens_counts_and_codes() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-decimal-watch-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    fs::write(dir.0.join("market.deals"), "deposit p 1000\noffer 일-98 p 30\noffer 일-102 p 30\ncancel 일-102 p\n")
        .unwrap();
    let mut calls = Vec::new();
    for ids in [json!({"prefix":"일-","first":"98","count":3,"step":2,"grow":true}), json!("일-98 일-100 일-102")] {
        calls.push(("watch_phases", json!({"ids":ids,"repeat":2})));
        calls.push(("watch_phases", json!({"ids":ids,"repeat":2,"counts_only":true})));
    }
    calls.push(("watch_phases", json!({"ids":{"prefix":"","first":"00000","count":32768},"counts_only":true})));
    let replies = session(&dir.0, &[], calls);
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(0)["codes"], "ABCABC", "{replies:?}");
    assert_eq!(page(1)["counts"]["missing"], 2);
    assert_eq!(page(0), page(2));
    assert_eq!(page(1), page(3));
    assert_eq!(page(4)["counts"]["missing"], 32768);
}

#[test]
fn compact_phase_changes_include_consistent_counts_without_consuming_invalid_calls() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-delta-counts-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    fs::write(&path, "deposit p 1000\noffer b p 10\n").unwrap();
    let start = ("watch_phases", json!({"ids":"b a a missing","repeat":8192,"with_counts":true}));
    let baseline = session(&dir.0, &[], vec![start.clone()]);
    let token = &baseline[0]["result"]["structuredContent"]["watch"];
    let combined = ("phase_changes", json!({"watch":token,"compact":true,"with_counts":true}));
    let replies = session_after(
        &dir.0,
        &[],
        vec![
            start,
            combined.clone(),
            ("phase_changes", json!({"watch":token,"compact":true,"ranges":true})),
            ("phase_changes", json!({"watch":token,"compact":true,"counts_only":true})),
            ("phase_changes", json!({"watch":token,"with_counts":true,"counts_only":true})),
            ("phase_changes", json!({"watch":token,"compact":1})),
            ("watch_phases", json!({"ids":"a","with_counts":true,"counts_only":true})),
            ("watch_phases", json!({"ids":"a","with_counts":"true"})),
            combined.clone(),
            combined,
            ("phases", json!({"ids":"b a a missing","repeat":8192,"counts_only":true})),
            ("watch_phases", json!({"ids":["a","b","a"],"with_counts":true})),
            ("watch_phases", json!({"ids":{"prefix":"x","first":"000","count":128},"with_counts":true})),
        ],
        |i| {
            if i == 1 {
                writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "offer a p 10\ncancel b p").unwrap();
            }
        },
    );
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(0)["counts"], json!({"offered":8192,"missing":24576}));
    assert_eq!(page(0)["codes"].as_str().unwrap().len(), 32768);
    assert_eq!(page(1)["watch"], *token);
    assert_eq!(page(1)["counts"], page(0)["counts"]);
    assert_eq!(page(1)["changes"], json!({}));
    for reply in &replies[2..8] {
        assert_eq!(reply["error"]["code"], -32602, "{reply}");
    }
    assert_ne!(page(8)["watch"], *token);
    assert_eq!(
        page(8)["changes"],
        json!({"cancelled":{"runs":[[0,4,8192]]},"offered":{"runs":[[1,4,8192],[2,4,8192]]}})
    );
    assert_eq!(page(8)["counts"], page(10)["counts"]);
    assert_eq!(page(8)["counts"], json!({"offered":16384,"cancelled":8192,"missing":8192}));
    assert!(replies[9]["result"]["content"][0]["text"].as_str().unwrap().starts_with("watch_expired"));
    assert_eq!(page(11)["phases"], json!(["offered", "cancelled", "offered"]));
    assert_eq!(page(11)["counts"], json!({"offered":2,"cancelled":1}));
    assert_eq!(page(12)["counts"], json!({"missing":128}));
    assert_eq!(page(12)["codes"].as_str().unwrap().len(), 128);
}

#[test]
fn bitmap_and_distinct_polls_preserve_counts_cursor_and_expanded_order() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-bitmap-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let ids = (0..133).map(|i| if i >= 5 && matches!((i - 5) % 16, 0 | 7 | 9) { "a" } else { "b" }).collect::<Vec<_>>();
    let start = ("watch_phases", json!({"ids":ids,"counts_only":true}));
    fs::write(&path, "deposit p 50000\n").unwrap();
    let baseline = session(&dir.0, &[], vec![start.clone()]);
    let token = &baseline[0]["result"]["structuredContent"]["watch"];
    let run = |opts: Value| {
        fs::write(&path, "deposit p 50000\n").unwrap();
        let mut calls = vec![start.clone()];
        for mut bad in [
            json!({"bitmap":true,"counts_only":true}),
            json!({"distinct":true,"counts_only":true}),
            json!({"bitmap":true,"ranges":true}),
            json!({"bitmap":1}),
            json!({"distinct":"true"}),
        ] {
            bad["watch"] = token.clone();
            calls.push(("phase_changes", bad));
        }
        let mut args = opts;
        args["watch"] = token.clone();
        args["with_counts"] = json!(true);
        calls.push(("phase_changes", args.clone()));
        calls.push(("phase_changes", args));
        let replies = session_after(&dir.0, &[], calls, |i| {
            if i == 0 {
                writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "offer a p 10").unwrap();
            }
        });
        for reply in &replies[1..6] {
            assert_eq!(reply["error"]["code"], -32602);
        }
        assert!(replies[7]["result"]["content"][0]["text"].as_str().unwrap().starts_with("watch_expired"));
        replies[6]["result"]["structuredContent"].clone()
    };
    let flat = run(json!({}));
    let bits = run(json!({"bitmap":true}));
    let unique = run(json!({"bitmap":true,"distinct":true}));
    assert_eq!(bits["changes"]["offered"], json!({"start":5,"hex":"8102".repeat(8)}));
    assert_eq!(flat["changes"]["offered"].as_array().unwrap().len(), 24);
    assert_eq!(unique["changes"]["offered"], json!([5]));
    assert_eq!(unique["distinct"], true);
    assert!(flat.get("distinct").is_none() && bits.get("distinct").is_none());
    for r in [&bits, &unique] {
        assert_eq!(r["watch"], flat["watch"]);
        assert_eq!(r["revision"], flat["revision"]);
        assert_eq!(r["counts"], json!({"offered":24,"missing":109}));
    }
}

#[test]
fn by_id_polls_return_unique_names_without_consuming_invalid_requests() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-by-id-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    for ids in [
        json!({"prefix":"job-","first":"098","count":257,"grow":true}),
        json!({"prefix":"job-","suffixes":"100 098 100 099"}),
    ] {
        fs::write(&path, "deposit p 50000\n").unwrap();
        let start = ("watch_phases", json!({"ids":ids,"repeat":2,"counts_only":true}));
        let token = session(&dir.0, &[], vec![start.clone()])[0]["result"]["structuredContent"]["watch"].clone();
        let mut calls = vec![start];
        for field in ["counts_only", "compact", "ranges", "bitmap", "distinct", "by_id"] {
            let mut bad = json!({"watch":token,"by_id":true});
            bad[field] = if field == "by_id" { json!(1) } else { json!(true) };
            calls.push(("phase_changes", bad));
        }
        calls.push(("phase_changes", json!({"watch":token,"by_id":true,"with_counts":true})));
        calls.push(("phase_changes", json!({"watch":token,"by_id":true})));
        let replies = session_after(&dir.0, &[], calls, |i| {
            if i == 0 {
                writeln!(
                    fs::OpenOptions::new().append(true).open(&path).unwrap(),
                    "offer job-100 p 10\noffer job-098 p 10\noffer job-099 p 10\ncancel job-099 p"
                )
                .unwrap();
            }
        });
        for r in &replies[1..7] {
            assert_eq!(r["error"]["code"], -32602);
        }
        let delta = &replies[7]["result"]["structuredContent"];
        assert!(delta.get("changes").is_none());
        assert_eq!(delta["changed_ids"], json!({"offered":["job-098","job-100"],"cancelled":["job-099"]}));
        assert_eq!(delta["counts"]["offered"], if ids.get("count").is_some() { 4 } else { 6 });
        assert_eq!(delta["counts"]["cancelled"], 2);
        assert!(replies[8]["result"]["content"][0]["text"].as_str().unwrap().starts_with("watch_expired"));
    }
}

#[test]
fn by_id_packed_mixed_phases_keep_padding_counts_and_cursor() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-packed-id-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    fs::write(&path, "deposit p 50000\n").unwrap();
    let prefix = "가나다-".repeat(10);
    let start = (
        "watch_phases",
        json!({"ids":{"prefix":prefix,"first":"98","count":256,"grow":true},"repeat":2,"counts_only":true}),
    );
    let token = session(&dir.0, &[], vec![start.clone()])[0]["result"]["structuredContent"]["watch"].clone();
    let calls = vec![
        start,
        ("phase_changes", json!({"watch":token,"packed":true})),
        ("phase_changes", json!({"watch":token,"packed":1,"by_id":true})),
        ("phase_changes", json!({"watch":token,"packed":true,"by_id":true,"with_counts":true})),
    ];
    let replies = session_after(&dir.0, &[], calls, |i| {
        if i == 0 {
            let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
            for n in [105, 102, 98, 106, 100, 104] {
                writeln!(file, "offer {prefix}{n} p 10").unwrap();
                if [102, 104, 106].contains(&n) {
                    writeln!(file, "cancel {prefix}{n} p").unwrap();
                }
            }
        }
    });
    for r in &replies[1..3] {
        assert_eq!(r["error"]["code"], -32602);
    }
    let result = &replies[3]["result"]["structuredContent"];
    assert_eq!(result["changed_ids"]["offered"], json!({"prefix":prefix,"first":"98","gaps":"2 5"}));
    assert_eq!(
        result["changed_ids"]["cancelled"],
        json!({"prefix":prefix,"first":"102","count":3,"step":2,"grow":true})
    );
    assert_eq!(result["counts"], json!({"missing":500,"offered":6,"cancelled":6}));
    assert_ne!(result["watch"], token);
}
