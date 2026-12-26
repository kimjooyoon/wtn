use super::*;

#[test]
fn earnings_bundle_slot_ranges_are_bounded_and_distinct() {
    for bad in [
        "", "0-255", "1-0", "1-3 3", "2 1", "1 1", "256", "0-256", "-1", "1-", " 1", "1 ", "01", "0-01", "1  2", "+1",
        "１", "1-2-3",
    ] {
        assert!(bundle_slots(bad).is_none(), "{bad}");
    }
    assert_eq!(
        members(bundle_slots("0 62-65 127 128 255").unwrap()).collect::<Vec<_>>(),
        [0, 62, 63, 64, 65, 127, 128, 255]
    );
    for omitted in 0..=255 {
        let text = (0..=255).filter(|&i| i != omitted).map(|i| i.to_string()).collect::<Vec<_>>().join(" ");
        assert!(members(bundle_slots(&text).unwrap()).eq((0..=255).filter(|&i| i != omitted)));
    }
}

#[test]
fn earnings_bundle_selection_checks_colliding_tokens_and_duplicate_consumption() {
    let groups = (0..256)
        .map(|i| EarningsBundle { slots: [0; 4], dirty: [0; 4], token: format!("{i:064x}") })
        .collect::<Vec<_>>();
    let order = (0..256).map(|i| i * 73 % 256).collect::<Vec<_>>();
    let keys = order.iter().map(|&i| groups[i].token.as_str()).collect::<Vec<_>>().join(" ");
    let mut selected = [0; 256];
    EarningsBundle::select(&groups, &keys, &mut selected).unwrap();
    assert_eq!(selected.as_slice(), order);
    for last in [groups[0].token.clone(), format!("{:064x}", 256)] {
        let bad = format!("{} {last}", groups[0].token);
        assert!(EarningsBundle::select(&groups, &bad, &mut selected[..2]).is_none());
    }
}

#[test]
fn earnings_bundle_advance_reuses_token_storage_and_matches_legacy_bytes() {
    let mut group = EarningsBundle { slots: [1; 4], dirty: [1; 4], token: "f".repeat(64) };
    let buffer = group.token.as_ptr();
    for revision in ["0", "123:456", &"a".repeat(64), &"b".repeat(128)] {
        let expected = deals::hash(format!("bundle:{}:{revision}", group.token).as_bytes());
        group.advance(revision);
        assert_eq!(group.token, expected);
        assert_eq!(group.token.as_ptr(), buffer);
        assert_eq!(group.dirty, [0; 4]);
    }
}

#[test]
fn earnings_shared_cursors_validate_before_draining_and_keep_independent_order() {
    let dir = std::env::temp_dir().join(format!("wtn-earnings-multi-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let text = "deposit p 200\n";
    std::fs::write(&path, text).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut sessions = [0, 1, 2, 3].map(|slot| Session { slot: Some(slot), ready: true, ..Session::default() });
    let mut cache = RouterCache::default();
    let mut ask = |slot: usize, name: &str, args: Value| {
        let req = json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":name,"arguments":args,"_meta":{"io.github.kimjooyoon/session":slot}}});
        reply(&mut market, None, false, &mut sessions, &mut cache, req).unwrap()
    };
    let args = json!({"who":"m","summary":true,"revision":"latest","watch":true,
        "ids":{"ranges":[{"prefix":"j","first":"001","count":128,"step":2},{"prefix":"j","first":"000","count":128,"step":2}]},
        "cost":[{"count":128,"cost":7},{"count":128,"cost":3}]});
    let source = ask(0, "earnings", args)["result"]["structuredContent"]["watch"].take();
    let [a, b, c] = ["1", "2", "3"].map(|t| {
        ask(0, "earnings_fork", json!({"watch":source,"targets":t}))["result"]["structuredContent"]["watches"]
            .as_str()
            .unwrap()
            .to_owned()
    });
    let mut poll =
        |keys: &str, release: bool| ask(0, "earnings_group", json!({"keyed":true,"watches":keys,"release":release}));
    std::fs::write(&path, format!("{text}offer j001 p 10\n")).unwrap();
    let new_a = poll(&a, false)["result"]["structuredContent"]["watches"].as_str().unwrap().to_owned();
    std::fs::write(&path, format!("{text}offer j001 p 10\noffer j000 p 10\n")).unwrap();
    for bad in [format!("{c} {c}"), format!("{c} {a}")] {
        assert_eq!(poll(&bad, true)["result"]["isError"], true);
    }
    let both = poll(&format!("{c} {new_a}"), false)["result"]["structuredContent"].take();
    assert_eq!(both["rows"].as_array().unwrap().len(), 2);
    let mut next = both["watches"].as_str().unwrap().split(' ');
    let (new_c, again_a) = (next.next().unwrap(), next.next().unwrap());
    assert!(next.next().is_none());
    for (old, new) in [(c.as_str(), new_c), (new_a.as_str(), again_a)] {
        assert_eq!(deals::hash(format!("bundle:{old}:{}", both["revision"].as_str().unwrap()).as_bytes()), new);
    }
    assert_eq!(poll(&format!("{again_a} {new_c}"), true)["result"]["structuredContent"]["rows"], json!([]));
    assert_eq!(poll(&b, true)["result"]["structuredContent"]["rows"].as_array().unwrap().len(), 2);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn earnings_shared_cursor_list_requires_exact_separators_and_bounds() {
    let tool = TOOLS.iter().find(|t| t.0 == "earnings_group").unwrap();
    let valid = |w: &str| tool.accepts(&mut json!({"watches":w,"keyed":true}));
    let t = "a".repeat(64);
    for bad in [format!(" {t}"), format!("{t} "), format!("{t}  {t}"), format!("{t}\t{t}"), format!("{t} A")] {
        assert!(!valid(&bad));
    }
    let keys = (0..257).map(|i| format!("{i:064x}")).collect::<Vec<_>>();
    assert!(valid(&keys[..256].join(" ")));
    assert!(!valid(&keys.join(" ")));
}

#[test]
fn earnings_shared_cursor_rejects_stale_tokens_and_survives_source_release() {
    let dir = std::env::temp_dir().join(format!("wtn-earnings-bundle-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let text = "deposit p 200\n";
    std::fs::write(&path, text).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut sessions = [0, 1, 2, 3].map(|slot| Session { slot: Some(slot), ready: slot != 3, ..Session::default() });
    let mut cache = RouterCache::default();
    let mut ask = |slot: usize, name: &str, args: Value| {
        let req = json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":name,"arguments":args,"_meta":{"io.github.kimjooyoon/session":slot}}});
        reply(&mut market, None, false, &mut sessions, &mut cache, req).unwrap()
    };
    let args = json!({"who":"m","summary":true,"revision":"latest","watch":true,
        "ids":{"ranges":[{"prefix":"j","first":"001","count":128,"step":2},{"prefix":"j","first":"000","count":128,"step":2}]},
        "cost":[{"count":128,"cost":7},{"count":128,"cost":3}]});
    let source = ask(0, "earnings", args)["result"]["structuredContent"]["watch"].take();
    std::fs::write(&path, format!("{text}offer j001 p 10\n")).unwrap();
    let fork = |targets: Value| json!({"watch":source,"targets":targets});
    assert_eq!(ask(0, "earnings_fork", fork(json!("1-3")))["result"]["isError"], true);
    let key = ask(0, "earnings_fork", fork(json!("1-2")))["result"]["structuredContent"]["watches"].take();
    assert!(key.is_string());
    assert_eq!(ask(0, "earnings_fork", fork(json!([{"slot":2}])))["result"]["isError"], true);
    assert_eq!(ask(1, "earnings_changes", json!({"watch":key}))["result"]["isError"], true);
    assert_eq!(ask(0, "earnings_group", json!({"watches":key}))["error"]["code"], -32602);
    let release = ask(0, "earnings_changes", json!({"watch":source,"release":true}));
    assert_eq!(release["result"]["structuredContent"]["changes"][0][1][5], 7);
    let alerts = json!({"with_earnings":true});
    assert_eq!(
        ask(0, "phase_alerts", alerts.clone())["result"]["structuredContent"]["earnings"]["pending"],
        json!([1, 2])
    );
    let poll = |key: &Value, release: bool| json!({"watches":key,"keyed":true,"release":release});
    let first = ask(0, "earnings_group", poll(&key, false))["result"]["structuredContent"].take();
    assert_eq!(first["batch_ends"], json!([255]));
    assert_eq!(first["rows"].as_array().unwrap().len(), 1);
    assert!(first.get("slots").is_none());
    assert_ne!(first["watches"], key);
    assert_eq!(ask(0, "earnings_group", poll(&key, true))["result"]["isError"], true);
    let last = ask(0, "earnings_group", poll(&first["watches"], true))["result"]["structuredContent"].take();
    assert_eq!(last["rows"], json!([]));
    assert_eq!(last["watches"], Value::Null);
    assert_eq!(ask(0, "earnings_group", poll(&first["watches"], false))["result"]["isError"], true);
    assert!(cache.receipt.is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn earnings_fork_preserves_pending_changes_and_rejects_partial_registration() {
    let dir = std::env::temp_dir().join(format!("wtn-earnings-fork-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let text = "deposit p 200\n";
    std::fs::write(&path, text).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut sessions = [0, 1, 2, 3].map(|slot| Session { slot: Some(slot), ready: slot != 3, ..Session::default() });
    let mut cache = RouterCache::default();
    let mut ask = |slot: usize, name: &str, args: Value| {
        let req = json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":name,"arguments":args,"_meta":{"io.github.kimjooyoon/session":slot}}});
        reply(&mut market, None, false, &mut sessions, &mut cache, req).unwrap()
    };
    let args = json!({"who":"m","summary":true,"revision":"latest","watch":true,
        "ids":{"ranges":[{"prefix":"j","first":"001","count":128,"step":2},{"prefix":"j","first":"000","count":128,"step":2}]},
        "cost":[{"count":128,"cost":7},{"count":128,"cost":3}]});
    let a = ask(0, "earnings", args)["result"]["structuredContent"]["watch"].take();
    std::fs::write(&path, format!("{text}offer j001 p 10\n")).unwrap();
    let alerts = json!({"with_earnings":true});
    assert_eq!(
        ask(0, "phase_alerts", alerts.clone())["result"]["structuredContent"]["earnings"]["pending"],
        json!([0])
    );
    let fork = |targets: Value| json!({"watch":a,"targets":targets});
    for bad in [
        json!({"slot":1}),
        json!({"slot":2,"rotate":-1}),
        json!({"slot":2,"costs":[0,null]}),
        json!({"slot":2,"extra":0}),
    ] {
        assert_eq!(ask(0, "earnings_fork", fork(json!([{"slot":1},bad])))["error"]["code"], -32602);
    }
    for bad in [
        json!({"slot":0}),
        json!({"slot":3}),
        json!({"slot":255}),
        json!({"slot":2,"rotate":2}),
        json!({"slot":2,"costs":[1]}),
        json!({"slot":2,"costs":"0 1 2"}),
        json!({"slot":2,"costs":{"patch":[[2,9]]}}),
        json!({"slot":2,"costs":{"first":MAX_BATCH_COST,"step":1}}),
    ] {
        assert_eq!(ask(0, "earnings_fork", fork(json!([{"slot":1},bad])))["result"]["isError"], true);
    }
    let targets =
        fork(json!([{"slot":2,"rotate":1,"costs":{"first":MAX_BATCH_COST-1,"step":1}},{"slot":1,"costs":"19 2"}]));
    assert_eq!(ask(1, "earnings_fork", targets.clone())["result"]["isError"], true);
    let out = ask(0, "earnings_fork", targets.clone())["result"]["structuredContent"]["watches"].take();
    assert_eq!(out[0]["slot"], 2);
    assert_eq!(out[1]["slot"], 1);
    assert_eq!(ask(0, "earnings_fork", targets.clone())["result"]["isError"], true);
    let poll = |watch: &Value| json!({"watch":watch});
    assert_eq!(ask(0, "earnings_changes", poll(&a))["result"]["structuredContent"]["changes"][0][1][5], 7);
    assert_eq!(ask(0, "earnings_fork", targets)["result"]["isError"], true);
    assert_eq!(ask(0, "phase_alerts", alerts)["result"]["structuredContent"]["earnings"]["pending"], json!([1, 2]));
    let rotated = ask(2, "earnings_changes", poll(&out[0]["watch"]))["result"]["structuredContent"]["changes"].take();
    assert_eq!(rotated[0][0], 1);
    assert_eq!(rotated[0][1][5], MAX_BATCH_COST);
    assert_eq!(
        ask(1, "earnings_changes", poll(&out[1]["watch"]))["result"]["structuredContent"]["changes"][0][1][5],
        19
    );
    std::fs::remove_dir_all(dir).unwrap();
}
