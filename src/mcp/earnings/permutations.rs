use super::*;

#[test]
fn earnings_watch_rows_preserve_full_costs_permutations_and_late_exceptions() {
    let Cost(max) = BATCH_TOTAL else { unreachable!() };
    assert!(max < 1 << 45);
    for n in [1, 2, 3, 63, 64, 65, 127, 128, 129, 255, 256] {
        let mut order: Vec<_> = (0..n).rev().collect();
        order.rotate_left(n / 2);
        let mut batches: Vec<_> = (0..n).map(|i| json!({"cost":max-i as u64})).collect();
        let check = |order: &[usize], batches: &[Value], regular: bool| {
            let rows = WatchRows::new(batches, order);
            assert_eq!(matches!(rows, WatchRows::Run { .. }), regular);
            for (part, &i) in order.iter().enumerate() {
                assert_eq!(rows.at(i, n), (part, batches[i]["cost"].as_i64().unwrap()));
            }
        };
        check(&order, &batches, true);
        if n >= 2 {
            batches[1]["cost"] = 0.into();
            check(&order, &batches, n == 2);
            batches[1]["cost"] = (max - 1).into();
        }
        if n >= 4 {
            batches[n - 1]["cost"] = max.into();
            check(&order, &batches, false);
            batches[n - 1]["cost"] = (max + 1 - n as u64).into();
            order.swap(n - 2, n - 1);
            check(&order, &batches, false);
        }
    }
}

#[test]
fn earnings_fork_checks_shared_slots_across_the_whole_request() {
    let tool = TOOLS.iter().find(|t| t.0 == "earnings_fork").unwrap();
    let valid = |targets: Value| tool.accepts(&mut json!({"watch":"w","targets":targets}));
    assert!(valid(json!([{"slots":"255:0 0:1","costs":"0 7"},{"slot":2}])));
    for bad in ["", "1", "1:", "1:0 ", "1:0  2:0", "1:+0", "01:0", "256:0", "1:256", "1:0 1:1", "１:0"] {
        assert!(!valid(json!([{"slots":bad,"costs":"0 7"}])));
    }
    for bad in [
        json!({"slot":1}),
        json!({"slots":"3:0 2:0","costs":"0 7"}),
        json!({"slots":"3:0","costs":[0,7]}),
        json!({"slots":"3:0","costs":{"patch":"0:1"}}),
        json!({"slots":"3:0","rotate":0,"costs":"0 7"}),
        json!({"slots":"3:0","costs":"00"}),
        json!({"slots":"3:0","slot":4,"costs":"0 7"}),
    ] {
        assert!(!valid(json!([{"slots":"1:0 2:1","costs":"0 7"},bad])));
    }
    let slots = (1..=255).map(|i| format!("{i}:0")).collect::<Vec<_>>().join(" ");
    assert!(valid(json!([{"slots":slots,"costs":"0"}])));
    assert!(!valid(json!([{"slots":slots,"costs":"0"},{"slot":0}])));
}

#[test]
fn earnings_fork_shares_full_tables_without_shifting_local_costs() {
    for n in [1, 7, 31, 32, 63, 128, 255, 256] {
        for irregular in [false, true] {
            let part = |i: usize| if irregular && n > 1 && i < 2 { 1 - i } else { i };
            let base = WatchRows::pack(n, |i| (part(i), i as i64));
            for exceptions in [false, true] {
                let value = |i: usize| if exceptions && i == n / 2 { MAX_BATCH_COST as i64 } else { 500 - i as i64 };
                let original = base.clone().with_costs(n, value);
                let shared = original.shift_parts(n - 1, n).shift_parts(n / 2, n);
                if exceptions && n >= 32 {
                    let (WatchRows::Sparse(a, ..), WatchRows::Sparse(b, ..)) = (&original, &shared) else { panic!() };
                    assert!(Rc::ptr_eq(a, b));
                }
                let rotated = shared.rotated(n / 3, n);
                let priced = rotated.clone().priced(n, 2, 3);
                let patched = rotated.clone().patched(n, &json!("0:7")).unwrap();
                for i in 0..n {
                    let j = (i + n / 3) % n;
                    let id = part((j + n - 1 + n / 2) % n);
                    assert_eq!(rotated.part(i, n), id);
                    assert_eq!(rotated.at(i, n), (id, value(j)));
                    assert_eq!(priced.at(i, n), (id, 2 + 3 * i as i64));
                    assert_eq!(patched.at(i, n), (id, if i == 0 { 7 } else { value(j) }));
                }
            }
        }
    }
}

#[test]
fn earnings_fork_shares_only_equal_costs_and_part_orders() {
    let dir = std::env::temp_dir().join(format!("wtn-fork-costs-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("market.deals"), "deposit p 200\n").unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut sessions = [0, 1, 2, 3, 4].map(|slot| Session { slot: Some(slot), ready: true, ..Session::default() });
    let mut cache = RouterCache::default();
    let args = json!({"who":"m","summary":true,"revision":"latest","watch":true,
        "ids":{"prefix":"j","first":"000","count":256},
        "cost":[{"count":64,"cost":0},{"count":64,"cost":7},{"count":64,"cost":0},{"count":64,"cost":1}]});
    let req = json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":"earnings","arguments":args,"_meta":{"io.github.kimjooyoon/session":0}}});
    let a = reply(&mut market, None, false, &mut sessions, &mut cache, req).unwrap();
    let watch = &a["result"]["structuredContent"]["watch"];
    assert!(watch.is_string(), "{a}");
    let args = json!({"watch":watch,"targets":[{"slot":1,"costs":"0 7 0 1"},{"slot":2,"costs":[0,7,0,2]},
        {"slot":3,"costs":"0 7 0 2"},{"slot":4,"rotate":1,"costs":"0 7 0 2"}]});
    earnings_fork(&mut cache, &sessions, 0, &args).unwrap();
    let watches = &cache.receipt.as_ref().unwrap().watches;
    let shared = |i: usize, j: usize| {
        let (WatchRows::Exact(a, _), WatchRows::Exact(b, _)) = (&watches[i].rows, &watches[j].rows) else { panic!() };
        Rc::ptr_eq(a, b)
    };
    assert!(shared(0, 1) && shared(2, 3));
    assert!(!shared(1, 2) && !shared(3, 4));
    assert_eq!(watches[4].rows.at(3, 4), (0, 2));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn earnings_offsets_cover_non_power_of_two_lengths_and_late_permutation_changes() {
    for n in 2..=256 {
        let step = if n % 2 == 1 { 2 } else { n - 1 };
        let part = |i: usize| (1 + step * i) % n;
        let mut inverse = vec![0; n];
        for row in 0..n {
            inverse[part(row)] = row as u8;
        }
        let base = WatchRows::pack(n, |i| (part(i), 0));
        for rotate in [0, 1, n / 2, n - 1] {
            for exact in [false, true] {
                let rows = WatchRows::pack(n, |i| (part(i + rotate), i64::from(exact && i == n - 1)));
                let expected = Some((n - rotate) % n);
                assert_eq!(rows.offset(&inverse, Some(&base)), expected);
                assert_eq!(rows.offset(&inverse, None), expected);
            }
        }
        if n > 2 {
            inverse.swap(n - 1, n - 2);
            assert_eq!(base.offset(&inverse, None), None);
        }
    }
}

#[test]
fn compact_earnings_keep_skips_and_do_not_merge_different_pending_sets() {
    let dir = std::env::temp_dir().join(format!("wtn-offsets-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let text = "deposit p 200\n";
    std::fs::write(&path, text).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut sessions = [0, 1, 2, 3].map(|slot| Session { slot: Some(slot), ready: true, ..Session::default() });
    let mut cache = RouterCache::default();
    let mut ask = |slot: usize, name: &str, args: Value| {
        let req = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args,"_meta":{"io.github.kimjooyoon/session":slot}}});
        reply(&mut market, None, false, &mut sessions, &mut cache, req).unwrap()["result"]["structuredContent"].take()
    };
    let args = json!({"who":"m","summary":true,"revision":"latest","watch":true,
      "ids":{"prefix":"j","first":"000","count":320},"cost":vec![json!({"count":64,"cost":3});5]});
    let a = ask(0, "earnings", args)["watch"].take();
    let old = ask(0, "earnings_fork", json!({"watch":a,"targets":[{"slot":1}]}))["watches"][0].take();
    std::fs::write(&path, format!("{text}offer j064 p 10\n")).unwrap();
    let b = ask(0, "earnings_changes", json!({"watch":a}))["watch"].take();
    let copies = ask(
        0,
        "earnings_fork",
        json!({"watch":b,"targets":[{"slot":2,"rotate":3,"costs":"0 1 2 3 0"},{"slot":3}]}),
    )["watches"]
        .take();
    std::fs::write(&path, format!("{text}offer j064 p 10\noffer j000 p 10\noffer j256 p 10\n")).unwrap();
    let out = ask(
        1,
        "earnings_group",
        json!({"compact":true,"release":true,"watches":[{"slot":0,"watch":b},copies[0],old,copies[1]]}),
    );
    assert_eq!(out["slots"], json!([[0, null, "0 - 4"], [2, null, 2], [1, null, "0 1 4"], [3, null, 0]]));
    assert_eq!(out["rows"].as_array().unwrap().len(), 3);
    assert!(cache.receipt.is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn keyed_earnings_share_absolute_rows_across_uneven_lanes() {
    let dir = std::env::temp_dir().join(format!("wtn-keyed-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let text = "deposit p 200\n";
    std::fs::write(&path, text).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut sessions = [0, 1, 2, 3].map(|slot| Session { slot: Some(slot), ready: true, ..Session::default() });
    let mut cache = RouterCache::default();
    let mut ask = |slot: usize, name: &str, args: Value| {
        let req = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args,"_meta":{"io.github.kimjooyoon/session":slot}}});
        reply(&mut market, None, false, &mut sessions, &mut cache, req).unwrap()["result"]["structuredContent"].take()
    };
    let args = json!({"who":"m","summary":true,"revision":"latest","watch":true,
        "ids":{"ranges":[{"prefix":"j","first":"001","count":128,"step":2},{"prefix":"j","first":"000","count":129,"step":2}]},
        "cost":[{"count":128,"cost":3},{"count":129,"cost":4}]});
    let a = ask(0, "earnings", args)["watch"].take();
    let copies =
        ask(0, "earnings_fork", json!({"watch":a,"targets":[{"slot":1,"rotate":1},{"slot":2}]}))["watches"].take();
    std::fs::write(&path, format!("{text}offer j001 p 10\n")).unwrap();
    let b = ask(0, "earnings_changes", json!({"watch":a}))["watch"].take();
    std::fs::write(&path, format!("{text}offer j001 p 10\noffer j000 p 20\n")).unwrap();
    let watches = json!([copies[0],{"slot":0,"watch":b}]);
    assert!(ask(0, "earnings_group", json!({"watches":watches,"keyed":true,"compact":true}))["slots"].is_null());
    let out = ask(0, "earnings_group", json!({"watches":watches,"keyed":true,"release":true}));
    assert_eq!(out["slots"], json!([[1, null], [0, null]]));
    assert_eq!(out["batch_ends"], json!([256, 255]));
    assert_eq!(out["rows"][0][5], 129);
    assert_eq!(out["rows"][1][5], 128);
    let other = ask(2, "earnings_group", json!({"watches":[copies[1]],"keyed":true,"release":true}));
    assert_eq!(other["rows"], out["rows"]);
    assert!(cache.receipt.is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn earnings_inherited_rotations_share_storage_and_keep_costs_across_wraparound() {
    for n in [1, 2, 3, 63, 64, 65, 127, 128, 129, 255, 256] {
        for irregular in [false, true] {
            let source = WatchRows::pack(n, |i| {
                (n - 1 - i, if irregular && i == n - 1 { 0 } else { MAX_BATCH_COST as i64 - i as i64 })
            });
            let mut rows = source.clone();
            let mut start = 0;
            for shift in 0..n {
                rows = rows.rotated(shift, n);
                start = (start + shift) % n;
                match (&source, &rows) {
                    (WatchRows::Exact(a, _), WatchRows::Exact(b, _)) => assert!(Rc::ptr_eq(a, b)),
                    (WatchRows::Run { .. }, WatchRows::Run { .. }) => (),
                    _ => panic!(),
                }
                for i in 0..n {
                    assert_eq!(rows.at(i, n), source.at((i + start) % n, n));
                }
            }
        }
    }
}

#[test]
fn earnings_repricing_resets_cost_origin_without_copying_permutations() {
    for n in [4, 5, 63, 64, 65, 127, 128, 129, 255, 256] {
        let source = WatchRows::pack(n, |i| (if i < 2 { 1 - i } else { i }, 0));
        let mut inverse = vec![0; n];
        for i in 0..n {
            inverse[source.at(i, n).0] = i as u8;
        }
        let mut rows = source.clone();
        let mut origin = 0;
        for shift in [n - 1, 0, n / 2, 1, n - 1] {
            rows = rows.rotated(shift, n).with_costs(n, |i| MAX_BATCH_COST as i64 - i as i64).rotated(n - 1, n);
            origin = (origin + shift + n - 1) % n;
            assert!(Rc::ptr_eq(source.order().unwrap(), rows.order().unwrap()));
            assert_eq!(rows.offset(&inverse, Some(&source)), Some((n - origin) % n));
            for i in 0..n {
                assert_eq!(
                    rows.at(i, n),
                    (source.at((i + origin) % n, n).0, MAX_BATCH_COST as i64 - ((i + n - 1) % n) as i64)
                );
            }
        }
        let last = rows.with_costs(n, |i| i64::from(i == n - 1));
        assert_eq!(last.at(n - 1, n).1, 1);
        assert_eq!(last.at(n - 2, n).1, 0);
    }
}
