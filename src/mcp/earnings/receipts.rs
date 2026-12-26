use super::*;

#[test]
fn router_reuses_range_counts_but_checks_the_maker_revision_and_each_cost() {
    let dir = std::env::temp_dir().join(format!("wtn-receipt-router-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let text = "deposit p 200\ndeposit m 100\noffer j127 p 20\nclaim j127 m\n";
    std::fs::write(&path, text).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut sessions: [Session; 2] =
        std::array::from_fn(|i| Session { ready: true, slot: Some(i as u8), ..Session::default() });
    let mut cache = RouterCache::default();
    let mut call = |slot: usize, who: &str, cost: u64, revision: &str| {
        let args = json!({"who":who,"ids":{"prefix":"j","first":"000","count":256},
            "cost":[{"count":128,"cost":cost},{"count":128,"cost":3}],"summary":true,"revision":revision});
        let request = json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":"earnings","arguments":args,
            "_meta":{"io.github.kimjooyoon/session":slot}}});
        let mut result = reply(&mut market, None, false, &mut sessions, &mut cache, request).unwrap();
        (result["result"].take(), cache.receipt.as_ref().unwrap().parts.as_ptr())
    };
    let (first, parts) = call(0, "m", 1, "latest");
    let rev = first["structuredContent"]["revision"].as_str().unwrap();
    assert_eq!(first["structuredContent"]["rows"][0][8]["open"], 1);
    let (next, same) = call(1, "m", 9, rev);
    assert_eq!(parts, same);
    assert_eq!(next["structuredContent"]["rows"][0][6], -9);
    std::fs::write(&path, format!("{text}accept j127 p\noffer j128 p 10\n")).unwrap();
    assert_eq!(call(0, "m", 0, rev).0["isError"], true);
    let (paid, _) = call(1, "m", 0, "latest");
    let rows = &paid["structuredContent"]["rows"];
    assert_eq!(rows[0][8], json!({"paid":1,"missing":127}));
    assert_eq!(rows[1][8], json!({"offered":1,"missing":127}));
    let (other, _) = call(0, "other", 4, "latest");
    assert_eq!(other["structuredContent"]["rows"][0][8]["other_maker"], 1);
    assert_eq!(other["structuredContent"]["rows"][0][6], -4);
    assert_eq!(call(1, "m", 0, "latest").0, paid);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn earnings_rows_reuse_the_batch_allocation_and_reject_a_short_last_batch() {
    let ledger = deals::Ledger::default();
    let mut ids = json!({"prefix":"일","first":"00000","count":32768});
    let costs = || (0..256).map(|i| json!({"count":128,"cost":i})).collect::<Vec<_>>();
    for summary in [false, true] {
        let input = costs();
        let address = input.as_ptr();
        let answer = batch_earnings(&ledger, "m", &ids, input, summary).unwrap();
        let rows = answer["rows"].as_array().unwrap();
        assert_eq!(rows.as_ptr(), address);
        assert_eq!(rows.len(), 256);
        for (i, row) in rows.iter().enumerate() {
            assert_eq!(row[6], -(i as i64));
            if summary {
                assert_eq!(row[7], 128);
                assert_eq!(row[8], json!({"missing":128}));
            } else {
                assert_eq!(row[7], "A".repeat(128));
                assert_eq!(row[8], json!({"A":"missing"}));
            }
        }
    }
    ids["count"] = json!(32767);
    assert!(batch_earnings(&ledger, "m", &ids, costs(), true).is_err());
}

#[test]
fn reconciliation_ranges_match_flat_rows_and_reject_misaligned_batches() {
    let ledger = deals::Ledger::default();
    let costs = || vec![json!({"count":3,"cost":7}), json!({"count":2,"cost":11})];
    let a = json!({"prefix":"j","first":"99","count":3,"grow":true});
    let b = json!({"prefix":"j","first":"002","step":3,"count":2});
    let ids = json!({"ranges":[a,b]});
    for summary in [true, false] {
        assert_eq!(
            batch_earnings(&ledger, "m", &ids, costs(), summary).unwrap(),
            batch_earnings(&ledger, "m", &json!("j99 j100 j101 j002 j005"), costs(), summary).unwrap()
        );
    }
    for ranges in [
        json!([]),
        json!([a]),
        json!([b, a]),
        json!([a,{"prefix":"j","first":"100","count":2}]),
        json!([a,{"prefix":"j1","first":"00","count":2}]),
        json!([a,{"prefix":"j","first":"1","gaps":"3"}]),
    ] {
        assert!(batch_earnings(&ledger, "m", &json!({"ranges":ranges}), costs(), true).is_err());
    }
    let large =
        json!({"ranges":[{"prefix":"a","first":"00000","count":32768},{"prefix":"a","first":"32768","count":1}]});
    assert!(
        batch_earnings(&ledger, "m", &large, vec![json!({"count":32768,"cost":1}), json!({"count":1,"cost":1})], true)
            .is_err()
    );
}

#[test]
fn distinct_receipt_prefixes_preserve_order_and_reject_aliases() {
    let mut ledger = deals::Ledger::default();
    let proof = format!("sha256-{}", deals::hash(b"x"));
    for event in
        ["deposit p 500", &format!("offer 서울9 p 20 {proof}"), "prove 서울9 m 78", &format!("offer b1 p 30 {proof}")]
    {
        ledger.add(0, event).unwrap();
    }
    let query = |ids: Value, summary| {
        batch_earnings(&ledger, "m", &ids, vec![json!({"count":2,"cost":7}), json!({"count":2,"cost":1})], summary)
    };
    let range = |prefix: &str, first: &str| json!({"prefix":prefix,"first":first,"count":2,"grow":true});
    let ids = |a: &str, b: &str| json!({"ranges":[range(a,"9"),range(b,"0")]});
    for summary in [true, false] {
        let rows = query(ids("서울", "b"), summary).unwrap();
        assert_eq!(rows, query(json!("서울9 서울10 b0 b1"), summary).unwrap());
        assert_eq!(rows["rows"][0][0], 20);
        assert_eq!(rows["rows"][1][0], 0);
        assert!(query(ids("j", "j1"), summary).is_err());
        assert!(query(ids("", "1"), summary).is_err());
        assert!(query(json!({"ranges":[range("j","9"),range("j","9")]}), summary).is_err());
        assert!(query(json!({"ranges":[range("a","9"),range("b","not-a-number")]}), summary).is_err());
    }
}

#[test]
fn regrouped_batches_require_exact_spelling_spacing_and_counts() {
    let a = json!({"prefix":"j","first":"098","count":3,"grow":true});
    let b = json!({"prefix":"j","first":"101","count":2});
    let costs = [json!({"count":2,"cost":9}), json!({"count":3,"cost":2})];
    let join = |b: Value| contiguous_batches(&json!({"ranges":[b,a]}), &costs, 5);
    let (range, order, lanes) = join(b.clone()).unwrap();
    assert_eq!(lanes, None);
    assert_eq!(range, json!({"prefix":"j","first":"098","count":5,"grow":true}));
    assert_eq!(order, [1, 0]);
    for (key, value) in [
        ("prefix", json!("k")),
        ("first", json!("0101")),
        ("first", json!("102")),
        ("first", json!("100")),
        ("step", json!(2)),
        ("count", json!(3)),
    ] {
        let mut wrong = b.clone();
        wrong[key] = value;
        assert!(join(wrong).is_none());
    }
    let ids = json!({"ranges":[{"prefix":"x","first":"100","count":2},{"prefix":"x","first":"97","count":3}]});
    assert_eq!(contiguous_batches(&ids, &costs, 5).unwrap().0["first"], "97");
    assert!(contiguous_batches(&ids, &costs, 6).is_none());
    assert!(contiguous_batches(&ids, &costs[..1], 1).is_none());
    let large =
        json!({"ranges":[{"prefix":"a","first":"00000","count":32768},{"prefix":"a","first":"32768","count":1}]});
    assert!(contiguous_batches(&large, &[json!({"count":32768}), json!({"count":1})], 1).is_none());
}

#[test]
fn regrouped_receipts_refresh_changed_jobs_and_reprice_in_ticket_order() {
    let dir = std::env::temp_dir().join(format!("wtn-regroup-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let text = "deposit p 200\ndeposit m 100\noffer j127 p 20\nclaim j127 m\n";
    std::fs::write(&path, text).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut sessions = [Session { ready: true, ..Session::default() }];
    let mut cache = RouterCache::default();
    let mut ask = |who: &str, cut: usize, cost: usize| {
        let args = json!({"who":who,"ids":{"ranges":[{"prefix":"j","first":format!("{cut:03}"),"count":256-cut},{"prefix":"j","first":"000","count":cut}]},
          "cost":[{"count":256-cut,"cost":cost},{"count":cut,"cost":3}],"summary":true,"revision":"latest"});
        let req = json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":"earnings","arguments":args}});
        let value = reply(&mut market, None, false, &mut sessions, &mut cache, req).unwrap();
        assert!(cache.receipt.is_some());
        value["result"]["structuredContent"]["rows"].clone()
    };
    let before = ask("m", 128, 7);
    assert_eq!(before[1][8]["open"], 1);
    assert_eq!(before[0][6], -7);
    std::fs::write(&path, format!("{text}accept j127 p\noffer j128 p 10\n")).unwrap();
    let after = ask("m", 128, 5);
    assert_eq!(after[1][8]["paid"], 1);
    assert_eq!(after[0][8]["offered"], 1);
    assert_eq!(after[0][6], -5);
    let shifted = ask("m", 127, 1);
    assert_eq!(shifted[0][8], json!({"offered":1,"paid":1,"missing":127}));
    assert_eq!(ask("other", 127, 1)[0][8]["other_maker"], 1);
    assert_eq!(ask("m", 128, 5), after);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn interleaved_receipts_track_incomplete_rounds_and_isolate_layouts() {
    let dir = std::env::temp_dir().join(format!("wtn-lanes-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let text = "deposit p 200\ndeposit m 100\noffer j99 p 20\nclaim j99 m\n";
    std::fs::write(&path, text).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut sessions = [Session { ready: true, ..Session::default() }];
    let mut cache = RouterCache::default();
    let mut ask = |lanes: usize, cost: usize, who: &str| {
        let mut ranges = vec![];
        let mut batches = vec![];
        for i in (0..lanes).rev() {
            let count = (256 - i).div_ceil(lanes);
            ranges.push(json!({"prefix":"j","first":(98+i).to_string(),"grow":true,"step":lanes,"count":count}));
            batches.push(json!({"count":count,"cost":cost+i}));
        }
        let args = json!({"who":who,"ids":{"ranges":ranges},"cost":batches,"summary":true,"revision":"latest"});
        let req = json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":"earnings","arguments":args}});
        let value = reply(&mut market, None, false, &mut sessions, &mut cache, req).unwrap();
        let receipt = cache.receipt.as_ref().unwrap();
        assert_eq!(receipt.lane_start, (lanes > 1).then_some(98));
        assert_eq!(receipt.parts.len(), lanes);
        value["result"]["structuredContent"]["rows"].clone()
    };
    assert_eq!(ask(3, 2, "m")[1][8]["open"], 1);
    std::fs::write(&path, format!("{text}accept j99 p\noffer j353 p 10\n")).unwrap();
    let rows = ask(3, 8, "m");
    assert_eq!(rows[1][8]["paid"], 1);
    assert_eq!(rows[2][8], json!({"missing":85,"offered":1}));
    assert_eq!(rows[0][6], -10);
    assert_eq!(ask(2, 8, "m")[0][8], json!({"missing":126,"offered":1,"paid":1}));
    assert_eq!(ask(1, 8, "m")[0][8], json!({"missing":254,"offered":1,"paid":1}));
    assert_eq!(ask(3, 8, "other")[1][8]["other_maker"], 1);
    assert_eq!(ask(3, 8, "m"), rows);
    std::fs::remove_dir_all(dir).unwrap();
}
