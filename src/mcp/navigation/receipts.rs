use super::*;
use crate::market::Market;

#[test]
fn receipt_links_bound_pages_and_preserve_pinned_positions() {
    let dir = std::env::temp_dir().join(format!("wtn-receipt-links-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let mut text = String::from("deposit p 100000\ndeposit m 100000\n");
    for i in 0..60 {
        text.push_str(&format!("offer j{i:02} p {} m\nclaim j{i:02} m\n", i % 15 + 2));
    }
    text.push_str(&"day\n".repeat(10));
    text.push_str("offer j60 p 2\n");
    std::fs::write(&path, &text).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut slots = [Session::default(), Session::default()];
    let mut cache = Default::default();
    let mut follow = |link: &Value| {
        let req = json!({"jsonrpc":"2.0","id":1,"method":link["method"],"params":link["params"]});
        super::super::reply(&mut market, None, false, &mut slots, &mut cache, req).unwrap()
    };
    follow(&json!({"method":"initialize","params":{"_meta":{(SLOT):1}}}));
    let call = |args| read_link(Some(1), "receipts", args, true);
    let suffixes = (0..64).map(|i| format!("{i:02}")).collect::<Vec<_>>();
    let names = suffixes.iter().map(|s| format!("j{s}")).collect::<Vec<_>>();
    let expand = |page: &Value| {
        page["positions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_u64().map_or_else(|| v.clone(), |i| page["rows"][i as usize].clone()))
            .collect::<Vec<_>>()
    };
    let source = follow(&call(json!({"ids":names,"revision":"snapshot"})));
    let whole = &source["result"]["structuredContent"];
    let expected = expand(whole);
    let repeated = [0, 15, 60, 61, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14]
        .into_iter()
        .flat_map(|i| std::iter::repeat_n(i, 101))
        .collect::<Vec<_>>();
    let input = repeated.iter().map(|&i| &names[i]).collect::<Vec<_>>();
    for limit in [None, Some(350), Some(512)] {
        let mut args = json!({"ids":input,"runs":true});
        if let Some(n) = limit {
            args["max_bytes"] = n.into();
            args["retain"] = true.into();
        }
        let mut link = call(args);
        let mut seen = 0;
        loop {
            let result = follow(&link);
            let page = &result["result"]["structuredContent"];
            assert!(limit.is_none_or(|n| serde_json::to_vec(page).unwrap().len() <= n));
            for item in page["positions"].as_array().unwrap() {
                let (value, n) = if let Some(run) = item.as_array() {
                    (&run[0], run[1].as_u64().unwrap() as usize)
                } else {
                    (item, 1)
                };
                let actual = value.as_u64().map_or(value, |i| &page["rows"][i as usize]);
                for _ in 0..n {
                    assert_eq!(actual, &expected[repeated[seen]]);
                    seen += 1;
                }
            }
            if page["next_cursor"].is_null() {
                break;
            }
            assert_eq!(page["next_cursor"], seen.to_string());
            link = result["result"]["_meta"][KEY]["_links"]["next"].clone();
            assert_eq!(link["params"]["arguments"]["runs"], true);
        }
        assert_eq!(seen, input.len());
    }
    let version = &whole["revision"];
    let mut full = whole.clone();
    full["next_cursor"] = Value::Null;
    let exact = serde_json::to_vec(&full).unwrap().len();
    for (limit, n) in [(exact, 64), (exact - 1, 63)] {
        let reply = follow(&call(json!({"ids":names,"max_bytes":limit})));
        let page = &reply["result"]["structuredContent"];
        assert_eq!(expand(page), expected[..n]);
        assert_eq!(page["next_cursor"].is_null(), n == 64);
    }
    std::fs::write(&path, format!("{text}day\n")).unwrap();
    for ids in [
        json!(names),
        json!(names.join(" ")),
        json!({"prefix":"j","suffixes":suffixes.join(" ")}),
        json!({"prefix":"j","first":"00","count":64}),
        json!({"prefix":"j","first":"00","gaps":vec!["1";63].join(" ")}),
    ] {
        let mut link = call(json!({"ids":ids,"max_bytes":300,"revision":version}));
        let mut seen = Vec::new();
        loop {
            let result = follow(&link);
            let page = &result["result"]["structuredContent"];
            assert_eq!(page["revision"], *version, "{result}");
            assert!(serde_json::to_vec(page).unwrap().len() <= 300);
            assert!(!page["positions"].as_array().unwrap().is_empty());
            let positions = page["positions"].as_array().unwrap();
            for i in 0..page["rows"].as_array().unwrap().len() {
                assert!(positions.contains(&json!(i)));
            }
            seen.extend(expand(page));
            let next = &result["result"]["_meta"][KEY]["_links"]["next"];
            if page["next_cursor"].is_null() {
                assert!(next.is_null());
                break;
            }
            assert_eq!(page["next_cursor"], seen.len().to_string());
            assert_eq!(next["params"]["_meta"][SLOT], 1);
            assert_eq!(next["params"]["_meta"][STRUCTURED], true);
            link = next.clone();
        }
        assert_eq!(seen, expected);
    }
    for args in [
        json!({"ids":["j00"],"max_bytes":300,"cursor":"0","revision":version}),
        json!({"ids":["j00"],"max_bytes":300,"cursor":"1","revision":"latest"}),
        json!({"ids":["j00"],"cursor":"1","revision":version}),
        json!({"ids":["j00"],"max_bytes":0}),
    ] {
        assert_eq!(follow(&call(args))["error"]["code"], -32602);
    }
    for args in
        [json!({"ids":["j00"],"max_bytes":1}), json!({"ids":["j00"],"max_bytes":300,"cursor":"1","revision":version})]
    {
        assert_eq!(follow(&call(args))["result"]["isError"], true);
    }
    assert!(next(None, "receipts", &json!({"ids":vec!["j00";300]}), &json!({"next_cursor":"5"}), true).is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn receipt_resume_scopes_links_and_replaces_only_on_success() {
    let dir = std::env::temp_dir().join(format!("wtn-resume-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let text = "deposit p 10000\noffer j00 p 2\n";
    std::fs::write(&path, text).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut slots = [0, 1].map(|slot| Session { slot: Some(slot), ready: true, ..Default::default() });
    let mut cache = Default::default();
    let mut follow = |link: &Value| {
        super::super::reply(
            &mut market,
            None,
            false,
            &mut slots,
            &mut cache,
            json!({"jsonrpc":"2.0","id":1,"method":link["method"],"params":link["params"]}),
        )
        .unwrap()
    };
    let call = |args| read_link(Some(1), "receipts", args, true);
    let ids = ["j00", "한글", "j00", "x"].repeat(8192);
    let initial = call(json!({"ids":ids,"max_bytes":512,"retain":true}));
    let first = follow(&initial);
    let page = &first["result"]["structuredContent"];
    let link = &first["result"]["_meta"][KEY]["_links"]["next"];
    assert_eq!(link["params"]["arguments"]["ids"], json!({"resume":page["resume"]}));
    assert!(serde_json::to_vec(link).unwrap().len() < 512);
    let mut other = link.clone();
    other["params"]["_meta"][SLOT] = 0.into();
    assert_eq!(follow(&other)["result"]["isError"], true);
    let mut args = link["params"]["arguments"].clone();
    args["revision"] = page["revision"].as_str().unwrap().trim_start_matches("snapshot-").into();
    assert_eq!(follow(&call(args))["result"]["isError"], true);
    for bad in [
        json!({"ids":"j00","retain":true}),
        json!({"ids":{"resume":page["resume"]},"max_bytes":512}),
        json!({"ids":{"resume":page["resume"]},"max_bytes":512,"retain":true,"cursor":"1","revision":page["revision"]}),
    ] {
        assert_eq!(follow(&call(bad))["error"]["code"], -32602);
    }
    assert_eq!(follow(&call(json!({"ids":"x","max_bytes":1,"retain":true})))["result"]["isError"], true);
    std::fs::write(&path, format!("{text}day\n")).unwrap();
    let second = follow(link);
    let next = &second["result"]["structuredContent"];
    assert_eq!(next["revision"], page["revision"]);
    assert_eq!(next["resume"], page["resume"]);
    assert!(serde_json::to_vec(next).unwrap().len() <= 512);
    let mut last = link.clone();
    last["params"]["arguments"]["cursor"] = "32764".into();
    let end = follow(&last);
    let end = &end["result"]["structuredContent"];
    assert_eq!(end["positions"].as_array().unwrap(), &page["positions"].as_array().unwrap()[..4]);
    assert!(end["positions"][0].is_string() && end["positions"][1].is_null());
    assert_eq!(end["next_cursor"], Value::Null);
    follow(&call(json!({"ids":"x","max_bytes":512,"retain":true})));
    assert_eq!(follow(link)["result"]["isError"], true);
    let renewed = follow(&initial);
    let fresh = &renewed["result"]["_meta"][KEY]["_links"]["next"];
    assert!(follow(fresh)["result"]["structuredContent"].is_object());
    follow(&json!({"method":"initialize","params":{"_meta":{(SLOT):1}}}));
    assert_eq!(follow(fresh)["result"]["isError"], true);
    std::fs::remove_dir_all(dir).unwrap();
}
