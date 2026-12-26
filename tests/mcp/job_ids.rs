use super::*;

#[test]
fn compact_jobs_keep_status_order_and_reject_duplicates_before_ranking() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-ordered-jobs-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let proof = format!("check-{}", deals::hash(b"has x"));
    let data = format!(
        "deposit p 1000\ncheck 6861732078\noffer 일-a p 30 m {proof}\noffer 일-b p 30 m {proof}\nprove 일-b m 78\n"
    );
    fs::write(dir.0.join("market.deals"), data).unwrap();
    let mut calls = Vec::new();
    for suffixes in ["a b c", "c b a", "b c a", "a b a", "b b a", "c b a c"] {
        let ids = json!({"prefix":"일-","suffixes":suffixes});
        calls.push(("earnings", json!({"who":"m","ids":ids,"cost":2})));
        calls.push(("earnings", json!({"who":"m","ids":ids,"cost":2,"summary":true})));
        calls.push(("draft_plan", json!({"who":"m","ids":ids,"cost":2,"text":"x"})));
    }
    let replies = session(&dir.0, &[], calls);
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    for (i, order) in [["offered", "paid", "missing"], ["missing", "paid", "offered"], ["paid", "missing", "offered"]]
        .iter()
        .enumerate()
    {
        let receipt = page(i * 3);
        assert_eq!(receipt["codes"], "ABC");
        assert_eq!(receipt["legend"], json!({"A":order[0],"B":order[1],"C":order[2]}));
        assert_eq!(page(i * 3 + 1), page(1));
        assert_eq!(page(i * 3 + 2)["ids"], json!(["일-a"]));
        assert_eq!(page(i * 3 + 2)["scanned"], 3);
    }
    for reply in &replies[9..] {
        assert!(reply["result"]["content"][0]["text"].as_str().unwrap().contains("Duplicate job ID"));
    }
}

#[test]
fn decimal_ranges_match_explicit_ids_and_enforce_width_and_repeat_limits() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-decimal-jobs-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let proof = format!("check-{}", deals::hash(b"has x"));
    let data = format!(
        "deposit p 1000\ncheck 6861732078\noffer 일-098 p 30 m {proof}\noffer 일-100 p 30 m {proof}\nprove 일-100 m 78\n"
    );
    fs::write(dir.0.join("market.deals"), &data).unwrap();
    let mut calls = Vec::new();
    let range = json!({"prefix":"일-","first":"098","count":3});
    for ids in [&range, &json!("일-098 일-099 일-100")] {
        let plan = json!({"ids":ids,"text":"x","cost":2});
        calls.extend([
            ("phases", json!({"ids":ids,"repeat":2})),
            ("phases", json!({"ids":ids,"counts_only":true,"repeat":2})),
            ("earnings", json!({"who":"m","cost":0,"ids":ids})),
            ("earnings", json!({"who":"m","cost":0,"ids":ids,"summary":true})),
            ("draft_plan", json!({"who":"m","ids":ids,"text":"x","cost":2})),
            ("draft_plans", json!({"who":"m","plans":[plan]})),
        ]);
    }
    calls.push(("phases", json!({"ids":{"prefix":"","first":"999999999","count":1}})));
    calls.push(("phases", json!({"ids":{"prefix":"a".repeat(495),"first":"00000","count":32768},"counts_only":true})));
    calls.push(("phases", json!({"ids":range,"repeat":10923})));
    calls.push(("watch_phases", json!({"ids":range,"repeat":10923})));
    for ids in [
        json!({"prefix":"","first":"999999999","count":2}),
        json!({"prefix":"","first":"99","count":2}),
        json!({"prefix":"","first":"0000000000","count":1}),
        json!({"prefix":"","first":"+1","count":1}),
        json!({"prefix":"","first":"１","count":1}),
        json!({"prefix":"","first":1,"count":2}),
        json!({"prefix":"","first":"1","count":0}),
        json!({"prefix":"","first":"00000","count":32769}),
        json!({"prefix":"a".repeat(496),"first":"00000","count":2}),
        json!({"prefix":"a b","first":"1","count":2}),
        json!({"prefix":"","first":"1","count":2,"suffixes":"a b"}),
        json!({"first":"1","count":2}),
    ] {
        calls.push(("watch_phases", json!({"ids":ids})));
        calls.push(("phases", json!({"ids":ids})));
        calls.push(("draft_plan", json!({"who":"m","ids":ids,"text":"x","cost":2})));
        calls.push(("earnings", json!({"who":"m","cost":0,"ids":ids})));
    }
    let replies = session(&dir.0, &[], calls);
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    for (i, reply) in replies.iter().take(6).enumerate() {
        assert!(page(i).is_object(), "{reply}");
        assert_eq!(page(i), page(i + 6));
    }
    assert_eq!(page(0)["codes"], "ABCABC");
    assert_eq!(page(1)["counts"]["missing"], 2);
    assert_eq!(page(4)["ids"], json!(["일-098"]));
    assert_eq!(page(12)["codes"], "A");
    assert_eq!(page(13)["counts"]["missing"], 32768);
    for reply in &replies[14..] {
        assert_eq!(reply["error"]["code"], -32602, "{reply}");
    }
    assert_eq!(fs::read_to_string(dir.0.join("market.deals")).unwrap(), data);
}

#[test]
fn decimal_steps_count_only_selected_jobs_and_reject_invalid_endpoints() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-step-jobs-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let proof = format!("check-{}", deals::hash(b"has x"));
    let data = format!(
        "deposit p 1000\ncheck 6861732078\noffer j098 p 30 m {proof}\noffer j099 p 80 m {proof}\noffer j100 p 30 m {proof}\nprove j100 m 78\n"
    );
    fs::write(dir.0.join("market.deals"), &data).unwrap();
    let range = json!({"prefix":"j","first":"098","count":3,"step":2});
    let mut calls = Vec::new();
    for ids in [&range, &json!("j098 j100 j102")] {
        let plan = json!({"ids":ids,"text":"x","cost":2});
        calls.extend([
            ("phases", json!({"ids":ids,"repeat":10922,"counts_only":true})),
            ("phases", json!({"ids":ids,"repeat":2})),
            ("earnings", json!({"who":"m","cost":0,"ids":ids})),
            ("draft_plan", json!({"who":"m","ids":ids,"text":"x","cost":2})),
            ("draft_plans", json!({"who":"m","plans":[plan],"best_only":true})),
        ]);
    }
    calls.push(("phases", json!({"ids":{"prefix":"","first":"000000000","step":999999999,"count":2}})));
    calls.push(("phases", json!({"ids":range,"repeat":10923})));
    for step in [json!(0), json!(-1), json!(null), json!("2"), json!(1.5), json!(451), json!(u64::MAX)] {
        calls.push(("phases", json!({"ids":{"prefix":"j","first":"098","step":step,"count":3}})));
    }
    calls.push(("phases", json!({"ids":{"prefix":"","first":"0","step":1000000000,"count":1}})));
    calls.push(("phases", json!({"ids":{"prefix":"","first":"000000000","step":999999999,"count":32768}})));
    let replies = session(&dir.0, &[], calls);
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    for i in 0..5 {
        assert!(page(i).is_object());
        assert_eq!(page(i), page(i + 5));
    }
    assert_eq!(page(0)["counts"]["missing"], 10922);
    assert_eq!(page(3)["ids"], json!(["j098"]));
    assert_eq!(page(10)["codes"], "AA");
    for reply in &replies[11..] {
        assert_eq!(reply["error"]["code"], -32602, "{reply}");
    }
    assert_eq!(fs::read_to_string(dir.0.join("market.deals")).unwrap(), data);
}

#[test]
fn decimal_ranges_grow_only_on_request_and_keep_padding_and_status_order() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-grow-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let proof = format!("check-{}", deals::hash(b"has x"));
    let data = format!(
        "deposit p 1000\ncheck 6861732078\noffer j98 p 30 m {proof}\noffer j098 p 90 m {proof}\noffer j100 p 30 m {proof}\noffer j102 p 50 m {proof}\nprove j102 m 78\n"
    );
    fs::write(dir.0.join("market.deals"), &data).unwrap();
    let mut calls = Vec::new();
    for ids in [json!({"prefix":"j","first":"98","step":2,"count":4,"grow":true}), json!("j98 j100 j102 j104")] {
        let plan = json!({"ids":ids,"text":"x","cost":2});
        calls.extend([
            ("phases", json!({"ids":ids,"repeat":2})),
            ("earnings", json!({"who":"m","cost":0,"ids":ids})),
            ("draft_plan", json!({"who":"m","ids":ids,"text":"x","cost":2})),
            ("draft_plans", json!({"who":"m","plans":[plan]})),
        ]);
    }
    for ids in [
        json!({"prefix":"j","first":"98","count":3}),
        json!({"prefix":"j","first":"98","count":3,"grow":false}),
        json!({"prefix":"j","first":"98","count":3,"grow":1}),
        json!({"prefix":"j","first":"98","count":3,"grow":true,"extra":true}),
        json!({"prefix":"j","first":"999999999","count":2,"grow":true}),
        json!({"prefix":"j".repeat(498),"first":"99","count":2,"grow":true}),
    ] {
        calls.push(("phases", json!({"ids":ids})));
    }
    let replies = session(&dir.0, &[], calls);
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    for i in 0..4 {
        assert!(page(i).is_object());
        assert_eq!(page(i), page(i + 4));
    }
    assert_eq!(page(0)["codes"], "AABCAABC");
    assert_eq!(page(2)["ids"], json!(["j100", "j98"]));
    for reply in &replies[8..] {
        assert_eq!(reply["error"]["code"], -32602, "{reply}");
    }
    assert_eq!(fs::read_to_string(dir.0.join("market.deals")).unwrap(), data);
}

#[test]
fn gap_ids_match_explicit_jobs_across_queries_watches_and_exact_candidates() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-gap-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let proof = format!("sha256-{}", deals::hash(b"x"));
    fs::write(dir.0.join("market.deals"),format!("deposit p 5000\noffer src p 10 {proof}\nprove src m 78\noffer 일-98 p 30 {proof}\noffer 일-105 p 30 {proof}\noffer 일-99 p 90 {proof}\n")).unwrap();
    let gaps = json!({"prefix":"일-","first":"98","gaps":"2 5"});
    let mut calls = Vec::new();
    for ids in [gaps.clone(), json!("일-98 일-100 일-105")] {
        let plan = json!({"ids":ids,"text":"x","cost":2});
        calls.extend([
            ("phases", json!({"ids":ids,"repeat":2})),
            ("watch_phases", json!({"ids":ids,"repeat":2,"with_counts":true})),
            ("earnings", json!({"who":"m","ids":ids,"cost":0})),
            ("draft_plan", json!({"who":"m","ids":ids,"text":"x","cost":2})),
            ("draft_plans", json!({"who":"m","plans":[plan]})),
        ]);
    }
    let replies = session(&dir.0, &[], calls);
    for i in 0..5 {
        assert!(replies[i]["result"]["structuredContent"].is_object(), "{:?}", replies[i]);
        assert_eq!(replies[i]["result"], replies[i + 5]["result"]);
    }
    let preview =
        |ids| ("reuse_exact", json!({"unit_cost":1,"min_margin":0,"prepare":true,"retain":true,"candidates":ids}));
    let bad = json!({"prefix":"x","first":"0","gaps":"1 ".repeat(1023)+"1"});
    let replies = session(
        &dir.0,
        &["--as", "m"],
        vec![preview(gaps), preview(json!(["일-105", "일-98", "일-100"])), preview(bad)],
    );
    assert!(replies[0]["result"]["structuredContent"]["ticket"].is_string(), "{:?}", replies[0]);
    assert_eq!(replies[0]["result"], replies[1]["result"]);
    assert_eq!(replies[2]["error"]["code"], -32602);
}

#[test]
fn gap_ids_reject_noncanonical_gaps_overflow_and_excess_repeats_before_replacing_watch() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-gap-bad-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    fs::write(dir.0.join("market.deals"), "deposit p 1000\n").unwrap();
    let start = ("watch_phases", json!({"ids":{"prefix":"k","first":"00","gaps":"1 3"},"counts_only":true}));
    let token = session(&dir.0, &[], vec![start.clone()])[0]["result"]["structuredContent"]["watch"].clone();
    let mut calls = vec![start];
    for gaps in ["", " 1", "1 ", "1  2", "1\t2", "1 0", "01", "+1", "-1", "１", "1.0", "1000000000", "999999999"] {
        calls.push(("watch_phases", json!({"ids":{"prefix":"k","first":"1","gaps":gaps}})));
    }
    for ids in [
        json!({"prefix":"p","first":"9","gaps":"1","step":2}),
        json!({"prefix":"p","first":"9","gaps":"1","count":2}),
        json!({"prefix":"p","first":"9","gaps":"1","grow":true}),
        json!({"prefix":"p","first":"9","gaps":1}),
        json!({"prefix":"q".repeat(499),"first":"9","gaps":"1"}),
        json!({"prefix":"","first":"0","gaps":"1 ".repeat(32767)+"1"}),
    ] {
        calls.push(("watch_phases", json!({"ids":ids})));
    }
    calls.push(("watch_phases", json!({"ids":{"prefix":"k","first":"0","gaps":"2"},"repeat":16385})));
    calls.push(("phase_changes", json!({"watch":token,"by_id":true})));
    let replies = session(&dir.0, &[], calls);
    for reply in &replies[1..replies.len() - 1] {
        assert_eq!(reply["error"]["code"], -32602, "{reply}");
    }
    assert_eq!(replies.last().unwrap()["result"]["structuredContent"]["watch"], token);
}
