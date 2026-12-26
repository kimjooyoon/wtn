use super::*;

#[test]
fn earnings_watch_storage_contracts_without_reordering_survivors() {
    let mut watches = (0..=255u8)
        .map(|slot| EarningsWatch {
            slot: Some(slot),
            dirty: [u64::from(slot); 4],
            token: [b'a'; 64],
            rows: WatchRows::pack(1, |_| (0, i64::from(slot))),
        })
        .collect::<Vec<_>>();
    let mut shrinks = 0;
    while !watches.is_empty() {
        watches.pop();
        let old = watches.capacity();
        trim_watches(&mut watches);
        shrinks += usize::from(watches.capacity() < old);
        assert!(watches.capacity() <= 4 * watches.len());
        for (i, w) in watches.iter().enumerate() {
            assert_eq!(w.slot, Some(i as u8));
            assert_eq!(w.rows.at(0, 1), (0, i as i64));
            assert_eq!(w.dirty, [i as u64; 4]);
        }
    }
    assert!(shrinks <= 5);
}

#[test]
fn earnings_watch_returns_ticket_deltas_once_and_expires_on_replacement() {
    let dir = std::env::temp_dir().join(format!("wtn-earnings-watch-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let text = "deposit p 200\ndeposit m 100\noffer j099 p 20\nclaim j099 m\n";
    std::fs::write(&path, text).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut sessions = [Session { ready: true, ..Session::default() }];
    let mut cache = RouterCache::default();
    let mut ask = |name: &str, args: Value| {
        let req = json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":name,"arguments":args}});
        reply(&mut market, None, false, &mut sessions, &mut cache, req).unwrap()["result"].take()
    };
    let args = json!({"who":"m","summary":true,"revision":"latest","watch":true,
        "ids":{"ranges":[{"prefix":"j","first":"001","count":128,"step":2},{"prefix":"j","first":"000","count":128,"step":2}]},
        "cost":[{"count":128,"cost":7},{"count":128,"cost":3}]});
    let mut baseline = ask("earnings", args.clone())["structuredContent"].take();
    let stale = json!({"watch":baseline["watch"]});
    baseline = ask("earnings", args.clone())["structuredContent"].take();
    assert_eq!(ask("earnings_changes", stale)["isError"], true);
    let start = json!({"watch":baseline["watch"]});
    std::fs::write(&path, format!("{text}accept j099 p\noffer j001 p 10\n")).unwrap();
    let delta = ask("earnings_changes", start.clone())["structuredContent"].take();
    assert_eq!(delta["changes"].as_array().unwrap().len(), 1);
    assert_eq!(delta["changes"][0][0], 0);
    baseline["rows"][0] = delta["changes"][0][1].clone();
    assert_eq!(ask("earnings_changes", start)["isError"], true);
    let idle = ask("earnings_changes", json!({"watch":delta["watch"]}))["structuredContent"].take();
    assert_eq!(idle["changes"], json!([]));
    assert_eq!(baseline["rows"], ask("earnings", args)["structuredContent"]["rows"]);
    assert_eq!(ask("earnings_changes", json!({"watch":idle["watch"]}))["isError"], true);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn earnings_alerts_keep_per_slot_costs_order_and_unread_rows() {
    let dir = std::env::temp_dir().join(format!("wtn-earnings-slots-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let text = "deposit p 200\n";
    std::fs::write(&path, text).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut sessions =
        [0, 1, 2].map(|i| Session { slot: Some(i), ready: true, reset_watches: true, ..Session::default() });
    let mut cache = RouterCache::default();
    let mut ask = |slot: usize, name: &str, args: Value| {
        let req = json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":name,"arguments":args,"_meta":{"io.github.kimjooyoon/session":slot}}});
        reply(&mut market, None, false, &mut sessions, &mut cache, req).unwrap()["result"]["structuredContent"].take()
    };
    let mut args = json!({"who":"m","summary":true,"revision":"latest","watch":true,
        "ids":{"ranges":[{"prefix":"j","first":"001","count":128,"step":2},{"prefix":"j","first":"000","count":128,"step":2}]},
        "cost":[{"count":128,"cost":7},{"count":128,"cost":3}]});
    let a = ask(0, "earnings", args.clone());
    args["ids"]["ranges"].as_array_mut().unwrap().reverse();
    args["cost"][1]["cost"] = 11.into();
    let b = ask(1, "earnings", args.clone());
    std::fs::write(&path, format!("{text}offer j003 p 10\n")).unwrap();
    let alerts = json!({"with_earnings":true});
    for _ in 0..2 {
        assert_eq!(ask(0, "phase_alerts", alerts.clone())["earnings"], json!({"pending":[0,1],"inactive":[2]}));
    }
    let delta = ask(1, "earnings_changes", json!({"watch":b["watch"]}));
    assert_eq!(delta["changes"][0][0], 1);
    assert_eq!(delta["changes"][0][1][5], 11);
    assert_eq!(ask(0, "phase_alerts", alerts.clone())["earnings"]["pending"], json!([0]));
    std::fs::write(&path, format!("{text}offer j003 p 10\noffer j004 p 20\n")).unwrap();
    ask(2, "earnings", args);
    let both = ask(0, "earnings_changes", json!({"watch":a["watch"]}));
    assert_eq!(both["changes"].as_array().unwrap().len(), 2);
    assert_eq!(both["changes"][0][1][5], 7);
    assert_eq!(ask(2, "phase_alerts", alerts)["earnings"], json!({"pending":[1],"inactive":[]}));
    let watches = &cache.receipt.as_ref().unwrap().watches;
    assert!(watches.iter().all(|w| matches!(w.rows, WatchRows::Run { .. })));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn earnings_group_rejects_faults_at_every_position_without_consuming_changes() {
    let dir = std::env::temp_dir().join(format!("wtn-earnings-positions-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let run = |shared: bool, inject: bool| {
        let path = dir.join("market.deals");
        std::fs::write(&path, "deposit p 200\n").unwrap();
        let mut market = Market::connect(dir.to_str().unwrap());
        let mut sessions: Vec<_> =
            (0..=255).map(|slot| Session { slot: Some(slot), ready: true, ..Session::default() }).collect();
        let mut cache = RouterCache::default();
        let request = |name: &str, args: Value| {
            json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":name,"arguments":args,
                "_meta":{"io.github.kimjooyoon/session":0}}})
        };
        let args = json!({"who":"m","summary":true,"revision":"latest","watch":true,
            "ids":{"ranges":[{"prefix":"j","first":"001","count":128,"step":2},{"prefix":"j","first":"000","count":128,"step":2}]},
            "cost":[{"count":128,"cost":7},{"count":128,"cost":3}]});
        let source = reply(&mut market, None, false, &mut sessions, &mut cache, request("earnings", args))
            .unwrap()["result"]["structuredContent"]["watch"].take();
        let slots: Vec<_> = (0..255).map(|i| (i * 128) % 255 + 1).collect();
        let old: Vec<_> = (1..=255)
            .map(|slot| {
                let targets = if shared { json!(slot.to_string()) } else { json!([{"slot":slot}]) };
                let out = earnings_fork(&mut cache, &sessions, 0, &json!({"watch":source,"targets":targets})).unwrap();
                let key = if shared { &out["watches"] } else { &out["watches"][0]["watch"] };
                key.as_str().unwrap().to_owned()
            })
            .collect();
        let watches = |keys: &[String]| {
            if shared {
                Value::String(keys.join(" "))
            } else {
                Value::Array(slots.iter().zip(keys).map(|(slot, key)| json!({"slot":slot,"watch":key})).collect())
            }
        };
        let tokens = |out: &Value| -> Vec<String> {
            if shared {
                out["watches"].as_str().unwrap().split(' ').map(str::to_owned).collect()
            } else {
                out["slots"].as_array().unwrap().iter().map(|s| s[1].as_str().unwrap().to_owned()).collect()
            }
        };
        let stale: Vec<_> = slots.iter().map(|&slot| old[slot - 1].clone()).collect();
        let mut args = json!({"keyed":shared,"watches":watches(&stale)});
        let mut keys = tokens(&earnings_group(&mut market, &mut cache, &mut args).unwrap());
        assert_eq!(keys.len(), 255);
        std::fs::write(&path, "deposit p 200\noffer j001 p 10\n").unwrap();
        phase_alerts(&mut market, &sessions, &json!({"with_earnings":true}), &mut cache).unwrap();
        if inject {
            let state = |cache: &RouterCache| {
                let r = cache.receipt.as_ref().unwrap();
                let groups: Vec<_> = r.bundles.iter().map(|g| (g.slots, g.dirty, g.token.clone())).collect();
                let single: Vec<_> = r.watches.iter().map(|w| (w.slot, w.dirty, w.token)).collect();
                (groups, single)
            };
            let expected = state(&cache);
            assert!(expected.0.iter().all(|g| g.1 != [0; 4]) && expected.1.iter().all(|w| w.1 != [0; 4]));
            for i in 0..keys.len() {
                let mut changed = keys[i][..63].to_owned();
                changed.push(if keys[i].ends_with('0') { '1' } else { '0' });
                let duplicate = keys[(i + 1) % keys.len()].clone();
                for (kind, bad) in [("stale", &stale[i]), ("changed", &changed), ("duplicate", &duplicate)] {
                    let original = std::mem::replace(&mut keys[i], bad.clone());
                    for release in [false, true] {
                        let mut args = json!({"keyed":shared,"release":release});
                        args["watches"] = watches(&keys);
                        let result = earnings_group(&mut market, &mut cache, &mut args);
                        assert!(
                            result.as_ref().is_err_and(|e| e.contains("earnings_watch_expired"))
                                && state(&cache) == expected,
                            "shared={shared} index={i} fault={kind} release={release} result={result:?}"
                        );
                    }
                    keys[i] = original;
                }
            }
        }
        let mut args = json!({"keyed":shared,"watches":watches(&keys)});
        let recovered = earnings_group(&mut market, &mut cache, &mut args).unwrap();
        assert_eq!(recovered["rows"].as_array().unwrap().len(), 1);
        let mut args = json!({"keyed":shared,"release":true,"watches":watches(&tokens(&recovered))});
        assert_eq!(earnings_group(&mut market, &mut cache, &mut args).unwrap()["rows"], json!([]));
        let r = cache.receipt.as_ref().unwrap();
        assert!(r.bundles.is_empty() && r.watches.len() == 1 && r.watches[0].slot == Some(0));
        let audit = reply(&mut market, None, false, &mut sessions, &mut cache, request("audit", json!({}))).unwrap();
        assert_eq!(audit["result"]["structuredContent"]["adds_up"], true);
        recovered
    };
    for shared in [true, false] {
        assert_eq!(run(shared, true), run(shared, false));
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn earnings_group_validates_every_cursor_before_draining_overlapping_changes() {
    let dir = std::env::temp_dir().join(format!("wtn-earnings-group-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let text = "deposit p 200\n";
    std::fs::write(&path, text).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut sessions = [0, 1, 2].map(|slot| Session { slot: Some(slot), ready: true, ..Session::default() });
    let mut cache = RouterCache::default();
    let mut ask = |slot: usize, name: &str, args: Value| {
        let req = json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":name,"arguments":args,"_meta":{"io.github.kimjooyoon/session":slot}}});
        reply(&mut market, None, false, &mut sessions, &mut cache, req).unwrap()
    };
    let mut args = json!({"who":"m","summary":true,"revision":"latest","watch":true,
        "ids":{"ranges":[{"prefix":"j","first":"001","count":128,"step":2},{"prefix":"j","first":"000","count":128,"step":2}]},
        "cost":[{"count":128,"cost":7},{"count":128,"cost":3}]});
    let a = ask(0, "earnings", args.clone())["result"]["structuredContent"]["watch"].take();
    args["ids"]["ranges"].as_array_mut().unwrap().reverse();
    let b = ask(1, "earnings", args.clone())["result"]["structuredContent"]["watch"].take();
    let c = ask(2, "earnings", args)["result"]["structuredContent"]["watch"].take();
    std::fs::write(&path, format!("{text}offer j001 p 10\n")).unwrap();
    let next = ask(1, "earnings_changes", json!({"watch":b}))["result"]["structuredContent"]["watch"].take();
    std::fs::write(&path, format!("{text}offer j001 p 10\noffer j002 p 15\n")).unwrap();
    let stale = json!({"watches":[{"slot":0,"watch":a},{"slot":1,"watch":b}]});
    assert_eq!(ask(0, "earnings_group", stale)["result"]["isError"], true);
    let duplicate = json!({"watches":[{"slot":0,"watch":a},{"slot":0,"watch":a}]});
    assert_eq!(ask(0, "earnings_group", duplicate)["error"]["code"], -32602);
    let group = json!({"watches":[{"slot":1,"watch":next},{"slot":0,"watch":a}]});
    let response = ask(2, "earnings_group", group.clone())["result"]["structuredContent"].take();
    assert_eq!(response["slots"][0][0], 1);
    assert_eq!(response["slots"][0][2], "0 -");
    assert_eq!(response["slots"][1][2], "1 0");
    assert_eq!(response["rows"].as_array().unwrap().len(), 2);
    assert_eq!(response["rows"][1][6]["offered"], 1);
    assert_eq!(ask(2, "earnings_group", group)["result"]["isError"], true);
    let remaining = ask(2, "earnings_changes", json!({"watch":c}));
    assert_eq!(remaining["result"]["structuredContent"]["changes"].as_array().unwrap().len(), 2);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn earnings_final_poll_keeps_other_slots_pending_and_releases_the_last_receipt() {
    let dir = std::env::temp_dir().join(format!("wtn-final-poll-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let text = "deposit p 200\n";
    std::fs::write(&path, text).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut sessions = [0, 1, 2].map(|slot| Session { slot: Some(slot), ready: true, ..Session::default() });
    let mut cache = RouterCache::default();
    let mut ask = |slot: usize, name: &str, args: Value| {
        let req = json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":name,"arguments":args,"_meta":{"io.github.kimjooyoon/session":slot}}});
        reply(&mut market, None, false, &mut sessions, &mut cache, req).unwrap()
    };
    let args = json!({"who":"m","summary":true,"revision":"latest","watch":true,
        "ids":{"prefix":"j","first":"000","count":256},"cost":[{"count":128,"cost":7},{"count":128,"cost":3}]});
    let a = ask(0, "earnings", args)["result"]["structuredContent"]["watch"].take();
    let fork = json!({"watch":a,"targets":[{"slot":1,"rotate":1},{"slot":2}]});
    let copies = ask(0, "earnings_fork", fork.clone())["result"]["structuredContent"]["watches"].take();
    std::fs::write(&path, format!("{text}offer j001 p 10\n")).unwrap();
    let bad = json!({"watches":[copies[1],{"slot":1,"watch":a}],"release":true});
    assert_eq!(ask(0, "earnings_group", bad)["result"]["isError"], true);
    let group = json!({"watches":[copies[1],copies[0]],"release":true});
    let last = ask(2, "earnings_group", group.clone())["result"]["structuredContent"].take();
    assert_eq!(last["slots"], json!([[2, null, "0"], [1, null, "1"]]));
    assert_eq!(last["rows"][0][6]["offered"], 1);
    assert_eq!(ask(2, "earnings_group", group)["result"]["isError"], true);
    let alerts = json!({"with_earnings":true});
    assert_eq!(
        ask(1, "phase_alerts", alerts)["result"]["structuredContent"]["earnings"],
        json!({"pending":[0],"inactive":[1,2]})
    );
    let fresh = ask(0, "earnings_fork", fork)["result"]["structuredContent"]["watches"].take();
    assert_ne!(fresh, copies);
    assert_eq!(
        ask(0, "earnings_group", json!({"watches":fresh,"release":true}))["result"]["structuredContent"]["slots"][0][1],
        Value::Null
    );
    let last = ask(0, "earnings_changes", json!({"watch":a,"release":true}))["result"]["structuredContent"].take();
    assert_eq!(last.get("watch"), Some(&Value::Null));
    assert_eq!(last["changes"][0][1][5], 7);
    assert!(cache.receipt.is_none());
    assert!(sessions.iter().all(|s| s.ready && !s.reset_watches));
    std::fs::remove_dir_all(dir).unwrap();
}
