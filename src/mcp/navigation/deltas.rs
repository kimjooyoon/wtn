use super::*;
use crate::market::Market;

#[test]
fn window_delta_links_bind_rows_to_a_single_base() {
    let dir = std::env::temp_dir().join(format!("wtn-window-delta-{}", std::process::id()));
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
    let start = |i| {
        read_link(
            Some(i),
            "phases",
            json!({"ids":{"prefix":"j","first":"000","count":256},"windows":[[5,4,2],[30,4],[0,2],[50,1],[1,6,2],[255,1]],"repeat":2,"retain":true,"delta":true}),
            true,
        )
    };
    let next = |r: &Value| r["result"]["_meta"][KEY]["_links"]["poll"].clone();
    let page = |r: &Value| r["result"]["structuredContent"].clone();
    let initial = call(&start(0));
    let first = next(&initial);
    assert_eq!(first["params"]["arguments"]["delta"], true);
    for fields in [json!({"delta":1}), json!({"delta":true,"repeat":1}), json!({"foo":true})] {
        let mut bad = first.clone();
        bad["params"]["arguments"].as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
        assert_eq!(call(&bad)["error"]["code"], -32602);
    }
    let mut bad = start(0);
    bad["params"]["arguments"]["retain"] = false.into();
    assert_eq!(call(&bad)["error"]["code"], -32602);
    append("offer j007 p 10\n");
    let changed = call(&first);
    assert_eq!(page(&changed)["base"], page(&initial)["revision"]);
    assert_eq!(page(&changed)["patch"], json!([[0, [2, 6]], [4, [2, 10]]]));
    assert!(page(&changed).get("rows").is_none());
    assert_eq!(call(&first)["result"]["isError"], true);
    append("offer j008 p 10\n");
    let idle = call(&next(&changed));
    assert_eq!(page(&idle)["unchanged"], true);
    assert_ne!(page(&idle)["poll"], page(&changed)["poll"]);
    let group = |a: &Value, b: &Value| {
        read_link(
            Some(1),
            "window_group",
            json!({"polls":[page(a)["poll"],page(b)["poll"]],"delta":true,"compact":true}),
            true,
        )
    };
    let peer = call(&start(1));
    append("offer j255 p 10\n");
    let routed = call(&group(&idle, &peer));
    assert_eq!(page(&routed)["patch"], json!([[5, [2, 0]]]));
    assert_eq!(page(&routed)["base"], page(&idle)["revision"]);
    assert_eq!(next(&routed)["params"]["arguments"]["delta"], true);
    append("cancel j007 p\n");
    let expanded = call(&next(&routed));
    assert_eq!(page(&expanded)["columns"].as_array().unwrap().len(), 3);
    assert_eq!(page(&expanded)["rows"].as_array().unwrap().len(), 6);
    assert!(page(&expanded).get("patch").is_none());
    let old = call(&start(0));
    append("offer j031 p 10\n");
    let new = call(&start(1));
    append("offer j032 p 10\n");
    let mixed = call(&group(&old, &new));
    assert_eq!(page(&mixed)["rows"][1], json!([4, 4, 0]));
    assert!(page(&mixed).get("patch").is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn window_group_is_atomic_and_preserves_current_members() {
    let dir = std::env::temp_dir().join(format!("wtn-window-group-{}", std::process::id()));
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

    let tokens = [(0, "j", 1), (1, "j", 1), (2, "j", 2), (3, "k", 1)]
        .map(|(i, p, r)| call(&mut slots, &start(i, p, r))["result"]["structuredContent"]["poll"].clone());
    let group = |polls: Value| read_link(Some(0), "window_group", json!({"polls":polls}), true);
    let single = |i, token: &Value| read_link(Some(i), "phases", json!({"ids":{"poll":token}}), true);
    let original = group(json!([tokens[1], tokens[0]]));
    let idle = call(&mut slots, &original);
    assert_eq!(idle["result"]["structuredContent"]["unchanged"], true);
    assert_eq!(idle["result"]["_meta"][KEY]["_links"]["poll"], original);
    std::fs::write(&path, format!("{initial}offer j001 p 10\n")).unwrap();
    let alerts = read_link(Some(0), "phase_alerts", json!({"with_windows":true}), true);
    let pending = call(&mut slots, &alerts);
    assert_eq!(pending["result"]["_meta"][KEY]["_links"]["window_group"], catalog(Some(0), &["window_group"]));
    for bad in [json!([]), json!([tokens[1], tokens[1]]), json!(["bad"]), json!(vec!["0".repeat(64); 257])] {
        assert_eq!(call(&mut slots, &group(bad))["error"]["code"], -32602);
    }
    for other in [tokens[2].clone(), tokens[3].clone(), json!("0".repeat(64))] {
        assert_eq!(call(&mut slots, &group(json!([tokens[1], other])))["result"]["isError"], true);
        assert_eq!(call(&mut slots, &alerts), pending);
    }
    let current = call(&mut slots, &single(0, &tokens[0]));
    let page = &current["result"]["structuredContent"];
    assert_eq!(call(&mut slots, &original)["result"]["isError"], true);
    let result = call(&mut slots, &group(json!([tokens[1], page["poll"]])));
    let shared = &result["result"]["structuredContent"];
    for key in ["columns", "rows", "day", "revision"] {
        assert_eq!(shared[key], page[key]);
    }
    assert_eq!(shared["polls"][1], page["poll"]);
    assert_ne!(shared["polls"][0], tokens[1]);
    assert_eq!(call(&mut slots, &single(1, &shared["polls"][0]))["result"]["structuredContent"]["unchanged"], true);
    assert_eq!(
        call(&mut slots, &result["result"]["_meta"][KEY]["_links"]["poll"])["result"]["structuredContent"]["unchanged"],
        true
    );
    assert_eq!(call(&mut slots, &alerts)["result"]["structuredContent"]["windows"]["pending"], json!([2, 3]));
    let mut compact = group(shared["polls"].clone());
    compact["params"]["arguments"]["compact"] = true.into();
    let packed = call(&mut slots, &compact);
    let link = &packed["result"]["_meta"][KEY]["_links"]["poll"];
    let key = packed["result"]["structuredContent"]["polls"].as_str().unwrap();
    assert_eq!(key.len(), 68);
    assert_eq!(call(&mut slots, link), packed);
    std::fs::write(&path, format!("{initial}offer j001 p 10\noffer j002 p 10\n")).unwrap();
    let pending = call(&mut slots, &alerts);
    for bad in ["0".repeat(64), "0".repeat(67), "0".repeat(578), "한".repeat(24), "G".repeat(68)] {
        assert_eq!(call(&mut slots, &group(json!(bad)))["error"]["code"], -32602);
    }
    for suffix in ["0001", "0101", "01ff", "0104", "0102"] {
        let changed = format!("{}{suffix}", &key[..64]);
        assert_eq!(call(&mut slots, &group(json!(changed)))["result"]["isError"], true);
        assert_eq!(call(&mut slots, &alerts), pending);
    }
    let updated = call(&mut slots, link);
    let fresh = &updated["result"]["structuredContent"];
    assert_ne!(fresh["polls"], key);
    assert!(fresh["rows"].is_array());
    assert_eq!(call(&mut slots, link)["result"]["isError"], true);
    let mut expand = group(fresh["polls"].clone());
    expand["params"]["arguments"]["compact"] = false.into();
    let restored = call(&mut slots, &expand);
    let array = &restored["result"]["structuredContent"]["polls"];
    for (i, slot) in [1, 0].into_iter().enumerate() {
        assert_eq!(call(&mut slots, &single(slot, &array[i]))["result"]["structuredContent"]["unchanged"], true);
    }
    std::fs::write(&path, format!("{initial}offer j001 p 10\noffer j002 p 10\noffer j003 p 10\n")).unwrap();
    call(&mut slots, &single(0, &array[1]));
    assert_eq!(call(&mut slots, &expand)["result"]["isError"], true);
    assert_eq!(call(&mut slots, &alerts)["result"]["structuredContent"]["windows"]["pending"], json!([1, 2, 3]));
    std::fs::remove_dir_all(dir).unwrap();
}
