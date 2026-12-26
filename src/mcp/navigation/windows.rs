use super::*;
use crate::market::Market;

#[test]
fn retained_windows_recheck_revisions_and_isolate_slot_links() {
    let dir = std::env::temp_dir().join(format!("wtn-window-poll-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let initial = "deposit ann 100\noffer j001 ann 10\n";
    std::fs::write(&path, initial).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut slots = [0, 1].map(|i| Session { slot: Some(i), ready: true, reset_watches: true, ..Session::default() });
    let mut cache = Default::default();
    let mut call = |link: &Value| {
        let request = json!({"jsonrpc":"2.0","id":1,"method":link["method"],"params":link["params"]});
        super::super::reply(&mut market, None, false, &mut slots, &mut cache, request).unwrap()
    };
    let start = read_link(
        Some(1),
        "phases",
        json!({"ids":{"prefix":"j","first":"000","count":512},"windows":[[0,512],[1,256,2],[0,256,2]],"repeat":2,"retain":true}),
        true,
    );
    let baseline = call(&start);
    let poll = &baseline["result"]["_meta"][KEY]["_links"]["poll"];
    let token = &baseline["result"]["structuredContent"]["poll"];
    assert_eq!(baseline["result"]["structuredContent"]["rows"], json!([[1022, 2], [510, 2], [512, 0]]));
    assert_eq!(poll, &read_link(Some(1), "phases", json!({"ids":{"poll":token}}), true));
    let idle = call(poll);
    assert_eq!(idle["result"]["structuredContent"]["unchanged"], true);
    assert!(idle["result"]["structuredContent"].get("rows").is_none());
    assert_eq!(&idle["result"]["_meta"][KEY]["_links"]["poll"], poll);
    let mut other = start.clone();
    other["params"]["_meta"][SLOT] = 0.into();
    assert_ne!(&call(&other)["result"]["structuredContent"]["poll"], token);
    let mut wrong = poll.clone();
    wrong["params"]["_meta"][SLOT] = 0.into();
    assert_eq!(call(&wrong)["result"]["isError"], true);
    for args in [
        json!({"ids":{"poll":token},"repeat":1}),
        json!({"ids":{"poll":token,"count":1}}),
        json!({"ids":{"poll":"bad"}}),
        json!({"ids":["a"],"retain":true}),
        json!({"ids":{"prefix":"j","first":"000","count":5},"windows":[[0,1]],"retain":true,"revision":"snapshot"}),
    ] {
        assert_eq!(call(&read_link(Some(1), "phases", args, true))["error"]["code"], -32602);
    }
    std::fs::write(&path, format!("{initial}cancel j001 ann\noffer j002 ann 10\n")).unwrap();
    let changed = call(poll);
    let page = &changed["result"]["structuredContent"];
    assert_eq!(page["columns"], json!(["missing", "cancelled", "offered"]));
    assert_eq!(page["rows"], json!([[1020, 2, 2], [510, 2, 0], [510, 0, 2]]));
    let next = &changed["result"]["_meta"][KEY]["_links"]["poll"];
    assert_ne!(next, poll);
    assert_eq!(call(poll)["result"]["isError"], true);
    assert_eq!(call(next)["result"]["structuredContent"]["unchanged"], true);
    let mut overwrite = start;
    overwrite["params"]["arguments"]["windows"] = json!([[2, 1]]);
    let replacement = call(&overwrite);
    assert_eq!(call(next)["result"]["isError"], true);
    let latest = &replacement["result"]["_meta"][KEY]["_links"]["poll"];
    assert_eq!(call(latest)["result"]["structuredContent"]["unchanged"], true);
    let init = json!({"method":"initialize","params":{"_meta":metadata(Some(1))}});
    assert!(call(&init).get("result").is_some());
    assert_eq!(call(latest)["result"]["isError"], true);
    std::fs::remove_dir_all(dir).unwrap();
}
#[test]
fn window_alerts_follow_slot_revisions_without_consuming_polls() {
    let dir = std::env::temp_dir().join(format!("wtn-window-alerts-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let initial = "deposit p 100\noffer j000 p 10\n";
    std::fs::write(&path, initial).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut slots =
        [0, 1, 2, 3, 4].map(|i| Session { slot: Some(i), ready: i != 4, reset_watches: true, ..Session::default() });
    let mut cache = Default::default();
    let mut call = |slots: &mut [Session], link: &Value| {
        let req = json!({"jsonrpc":"2.0","id":1,"method":link["method"],"params":link["params"]});
        super::super::reply(&mut market, None, false, slots, &mut cache, req).unwrap()
    };
    let start = |slot, prefix, repeat| {
        read_link(
            Some(slot),
            "phases",
            json!({"ids":{"prefix":prefix,"first":"000","count":256},"windows":[[0,256],[1,128,2]],"retain":true,"repeat":repeat}),
            true,
        )
    };
    let a = call(&mut slots, &start(0, "j", 1));
    let b = call(&mut slots, &start(1, "j", 2));
    let c = call(&mut slots, &start(3, "k", 1));
    let plan = |i: usize| &slots[i].window_poll.as_ref().unwrap().plan;
    assert!(std::rc::Rc::ptr_eq(plan(0), plan(1)));
    assert!(!std::rc::Rc::ptr_eq(plan(0), plan(3)));
    let links = &a["result"]["_meta"][KEY]["_links"];
    let init = entry(Some(0), json!({}), true, None, None);
    let alerts = &init["_links"]["phase_alerts"];
    assert!(links.get("alerts").is_none());
    assert_eq!(alerts, &read_link(Some(0), "phase_alerts", json!({"with_windows":true,"affected_only":true}), true));
    let all = read_link(Some(0), "phase_alerts", json!({"with_windows":true}), true);
    assert_eq!(
        call(&mut slots, &read_link(Some(0), "phase_alerts", json!({"affected_only":true}), true))["error"]["code"],
        -32602
    );
    let idle = call(&mut slots, alerts);
    assert_eq!(idle["result"]["structuredContent"]["windows"], json!({"pending":[],"inactive":[2]}));
    assert_eq!(&idle["result"]["_meta"][KEY]["_links"]["poll"], alerts);
    assert!(
        call(&mut slots, &read_link(Some(1), "phase_alerts", json!({}), true))["result"]["structuredContent"]
            .get("windows")
            .is_none()
    );
    assert_eq!(
        call(&mut slots, &read_link(Some(1), "phase_alerts", json!({"with_windows":1}), true))["error"]["code"],
        -32602
    );
    std::fs::write(&path, format!("{initial}offer j001 p 10\n")).unwrap();
    let changed = call(&mut slots, alerts);
    assert_eq!(changed, call(&mut slots, alerts));
    assert_eq!(
        call(&mut slots, &all)["result"]["structuredContent"]["windows"],
        json!({"pending":[0,1,3],"inactive":[2]})
    );
    assert_eq!(changed["result"]["structuredContent"]["windows"], json!({"pending":[0,1],"inactive":[2]}));
    assert_eq!(call(&mut slots, &links["poll"])["result"]["structuredContent"]["rows"][0], json!([2, 254]));
    assert_eq!(call(&mut slots, alerts)["result"]["structuredContent"]["windows"]["pending"], json!([1]));
    let other = call(&mut slots, &b["result"]["_meta"][KEY]["_links"]["poll"]);
    assert_eq!(other["result"]["structuredContent"]["rows"][0], json!([4, 508]));
    assert_eq!(other["result"]["structuredContent"]["revision"], changed["result"]["structuredContent"]["revision"]);
    let unrelated = call(&mut slots, &c["result"]["_meta"][KEY]["_links"]["poll"]);
    assert_eq!(unrelated["result"]["structuredContent"]["rows"], c["result"]["structuredContent"]["rows"]);
    call(&mut slots, &json!({"method":"initialize","params":{"_meta":metadata(Some(1))}}));
    assert_eq!(
        call(&mut slots, alerts)["result"]["structuredContent"]["windows"],
        json!({"pending":[],"inactive":[1,2]})
    );
    let mut text = format!("{initial}offer j001 p 10\ndeposit p 10000\n");
    for i in 0..257 {
        text.push_str(&format!("offer other{i} p 10\n"));
    }
    std::fs::write(&path, text).unwrap();
    assert_eq!(
        call(&mut slots, alerts)["result"]["structuredContent"]["windows"],
        json!({"pending":[0,3],"inactive":[1,2]})
    );
    std::fs::remove_dir_all(dir).unwrap();
}
#[test]
fn window_runs_preserve_gaps_and_exclusive_ends() {
    let dir = std::env::temp_dir().join(format!("wtn-window-runs-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let mut log = "deposit p 1000\noffer j000 p 10\n".to_owned();
    std::fs::write(&path, &log).unwrap();
    let mut append = |event: &str| {
        log.push_str(event);
        std::fs::write(&path, &log).unwrap();
    };
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut slots = [0, 1].map(|i| Session { slot: Some(i), ready: true, reset_watches: true, ..Session::default() });
    let mut cache = Default::default();
    let mut call = |link: &Value| {
        let req = json!({"jsonrpc":"2.0","id":1,"method":link["method"],"params":link["params"]});
        super::super::reply(&mut market, None, false, &mut slots, &mut cache, req).unwrap()
    };
    let start = |slot, windows: &Value| {
        read_link(
            Some(slot),
            "phases",
            json!({"ids":{"prefix":"j","first":"000","count":256},"windows":windows,"repeat":2,"retain":true,"delta":"runs"}),
            true,
        )
    };
    let page = |r: &Value| r["result"]["structuredContent"].clone();
    let next = |r: &Value| r["result"]["_meta"][KEY]["_links"]["poll"].clone();
    let mut windows = json!(vec![[0, 256]; 256]);
    windows[1] = json!([1, 255]);
    windows[2] = json!([1, 255]);
    windows[3] = json!([50, 2]);
    let initial = call(&start(0, &windows));
    let link = next(&initial);
    assert_eq!(link["params"]["arguments"]["delta"], "runs");
    let mut invalid = link.clone();
    invalid["params"]["arguments"]["delta"] = "bad".into();
    assert_eq!(call(&invalid)["error"]["code"], -32602);
    append("offer j001 p 10\n");
    let changed = call(&link);
    assert_eq!(page(&changed)["base"], page(&initial)["revision"]);
    assert_eq!(page(&changed)["runs"], json!([[0, 1, [4, 508]], [1, 3, [2, 508]], [4, 256, [4, 508]]]));
    assert_eq!(call(&link)["result"]["isError"], true);
    let peer = call(&start(1, &windows));
    let group = read_link(
        Some(0),
        "window_group",
        json!({"polls":[page(&changed)["poll"],page(&peer)["poll"]],"delta":"runs","compact":true}),
        true,
    );
    append("offer j002 p 10\n");
    let grouped = call(&group);
    assert_eq!(page(&grouped)["runs"], json!([[0, 1, [6, 506]], [1, 3, [4, 506]], [4, 256, [6, 506]]]));
    assert_eq!(next(&grouped)["params"]["arguments"]["delta"], "runs");
    append("cancel j002 p\n");
    let full = page(&call(&next(&grouped)));
    assert_eq!(full["columns"].as_array().unwrap().len(), 3);
    assert_eq!(full["rows"].as_array().unwrap().len(), 256);
    let varied = json!((1..=256).map(|n| [0, n]).collect::<Vec<_>>());
    let init = call(&start(0, &varied));
    append("offer j003 p 10\n");
    let full = page(&call(&next(&init)));
    assert_eq!(full["rows"].as_array().unwrap().len(), 256);
    std::fs::remove_dir_all(dir).unwrap();
}
