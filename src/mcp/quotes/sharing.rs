use super::*;

#[test]
fn quote_rows_count_wire_bytes_and_evaluate_each_id_once() {
    let ids = vec![json!("a"); 64];
    for compact in [false, true] {
        let mut count = 0;
        let payload = quote_rows(&ids, compact, Value::Null, |_| {
            count += 1;
            Ok(json!("x".repeat(16381)))
        })
        .unwrap();
        assert_eq!(count, 1);
        let body = serde_json::to_value(payload).unwrap();
        assert_eq!(body["items"].as_array().unwrap().len(), if compact { 1 } else { 64 });
        assert_eq!(body.get("positions").is_some(), compact);
    }
    assert!(quote_rows(&ids, false, Value::Null, |_| Ok(json!("x".repeat(16382)))).is_err());
    assert!(quote_rows(&ids, true, Value::Null, |_| Ok(json!("x".repeat(LIMIT)))).is_err());
}

#[test]
fn quote_polls_bind_inputs_and_budget_and_preserve_links() {
    let dir = std::env::temp_dir().join(format!("wtn-quote-poll-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let catalog = dir.join("market.needs");
    let ledger = dir.join("market.deals");
    let products = "product p by bob gives x cost=3\nneed n by ann wants x\n";
    let money = "deposit bob 200\ndeposit ann 100\n";
    std::fs::write(&catalog, products).unwrap();
    std::fs::write(&ledger, money).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut sessions: [Session; 2] =
        std::array::from_fn(|i| Session { ready: true, slot: Some(i as u8), ..Session::default() });
    let mut cache = RouterCache::default();
    let mut run = |who: &str, left: u64, params: &Value| {
        cache.buyer_remaining = Some(left);
        let request = json!({"jsonrpc":"2.0","method":"tools/call","id":2,"params":params});
        let mut response = reply(&mut market, Some(who), false, &mut sessions, &mut cache, request).unwrap();
        let result = &mut response["result"];
        let poll = result["_meta"][navigation::KEY]["_links"]["poll"]["params"].take();
        let page = result["structuredContent"].take();
        assert_eq!(poll["_meta"]["io.github.kimjooyoon/session"], 1, "{response}");
        assert_eq!(poll["_meta"][navigation::STRUCTURED], true);
        assert!(page["revision"].is_string());
        assert_eq!(poll["arguments"]["since"], page["revision"]);
        (page, poll)
    };
    let params = json!({"name":"quotes","arguments":{"needs":["n","missing","n"],"compact":true,"since":"start"},"_meta":{"io.github.kimjooyoon/session":1,(navigation::KEY):true,(navigation::STRUCTURED):true}});
    let (first, poll) = run("ann", 6, &params);
    assert_eq!(first["positions"], json!([0, 1, 0]));
    assert!(first["items"][0]["quote_id"].is_string());
    assert!(first["items"][1]["error"].is_string());
    assert_eq!(run("ann", 6, &poll), (json!({"unchanged":true,"revision":first["revision"]}), poll.clone()));
    assert_eq!(run("ann", 5, &poll).0["items"][0]["refused"], "buyer budget exceeded");
    assert_eq!(run("bob", 6, &poll).0["items"][0]["error"], "different buyer");
    let mut other = poll.clone();
    other["arguments"]["compact"] = false.into();
    assert_eq!(run("ann", 6, &other).0["items"].as_array().unwrap().len(), 3);
    other = poll.clone();
    other["arguments"]["needs"] = json!(["missing", "n", "n"]);
    assert_eq!(run("ann", 6, &other).0["positions"], json!([0, 1, 1]));
    std::fs::write(&ledger, format!("{money}deposit ann 1\n")).unwrap();
    let (updated, next) = run("ann", 6, &poll);
    assert_eq!(updated["items"][0]["balance"], 101);
    std::fs::write(&catalog, format!("{products}product q by bob gives x cost=2\n")).unwrap();
    assert_eq!(run("ann", 6, &next).0["items"][0]["cost"], 2);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn shared_quote_check_spans_slots_but_expires_on_budget_or_market_changes() {
    let dir = std::env::temp_dir().join(format!("wtn-check-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let needs = dir.join("market.needs");
    let deals = dir.join("market.deals");
    let products = "product p by bob gives x cost=3\nneed n by ann wants x\nneed m by ann wants x\n";
    let money = "deposit ann 100\ndeposit bob 100\n";
    std::fs::write(&needs, products).unwrap();
    std::fs::write(&deals, money).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut sessions: [Session; 2] =
        std::array::from_fn(|i| Session { ready: true, slot: Some(i as u8), ..Session::default() });
    let mut cache = RouterCache::default();
    let mut send = |who: &str, left: u64, params: &Value| {
        cache.buyer_remaining = Some(left);
        let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":params});
        reply(&mut market, Some(who), false, &mut sessions, &mut cache, request).unwrap()
    };
    let query = |slot: usize, args: Value| json!({"name":"quotes","arguments":args,"_meta":{"io.github.kimjooyoon/session":slot,(navigation::KEY):true,(navigation::STRUCTURED):true}});
    let first = query(0, json!({"needs":["n","n","missing"],"compact":true,"since":"start","shared":true}));
    let second = query(1, json!({"needs":["m"],"shared":true}));
    let a = send("ann", 6, &first);
    let b = send("ann", 6, &second);
    let page = &a["result"]["structuredContent"];
    let snapshot = &page["snapshot"];
    assert!(snapshot.is_string(), "{a}");
    assert_eq!(*snapshot, b["result"]["structuredContent"]["snapshot"]);
    assert_ne!(page["items"][0]["quote_id"], b["result"]["structuredContent"]["items"][0]["quote_id"]);
    let links = &a["result"]["_meta"][navigation::KEY]["_links"];
    let check = &links["check"]["params"];
    assert_eq!(*check, query(0, json!({"needs":{"check":snapshot}})));
    let fresh = send("ann", 6, check);
    assert_eq!(fresh["result"]["structuredContent"], json!({"valid":true,"snapshot":snapshot}));
    assert_eq!(fresh["result"]["_meta"][navigation::KEY]["_links"]["check"]["params"], *check);
    let unchanged = send("ann", 6, &links["poll"]["params"]);
    assert_eq!(
        unchanged["result"]["structuredContent"],
        json!({"unchanged":true,"revision":page["revision"],"snapshot":snapshot})
    );
    for args in [
        json!({"needs":{"check":snapshot},"since":"start"}),
        json!({"needs":{"check":snapshot,"n":1}}),
        json!({"needs":{"check":"bad"}}),
        json!({"needs":{"check":snapshot},"compact":false}),
        json!({"needs":{"check":snapshot},"shared":true}),
    ] {
        assert_eq!(send("ann", 6, &query(0, args))["error"]["code"], -32602);
    }
    let expired = |r: Value| {
        assert_eq!(r["result"]["structuredContent"], json!({"valid":false}));
        assert!(r["result"]["_meta"][navigation::KEY]["_links"].get("check").is_none());
    };
    expired(send("ann", 5, check));
    expired(send("bob", 6, check));
    std::fs::write(&deals, format!("{money}deposit ann 1\n")).unwrap();
    expired(send("ann", 6, check));
    let updated = send("ann", 6, &second);
    std::fs::write(&needs, format!("{products}product q by bob gives x cost=2\n")).unwrap();
    expired(send("ann", 6, &updated["result"]["_meta"][navigation::KEY]["_links"]["check"]["params"]));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn cold_quote_templates_share_only_fresh_compatible_offers() {
    let path = std::env::temp_dir().join(format!("wtn-cold-template-{}", std::process::id()));
    std::fs::create_dir(&path).unwrap();
    let long = "긴".repeat(33);
    let ids = ["source", "next", "next", "한글", &long, "used", "old", "limited", "source"];
    let mut text = String::from("product p by bob gives x cost=3\nproduct q by cy gives y cost=2\n");
    for id in ["source", "next", "한글", &long, "used", "old"] {
        text += &format!("need {id} by ann wants x y\n");
    }
    text += "need limited by ann wants x y cost<=4\n";
    std::fs::write(path.join("market.needs"), text).unwrap();
    std::fs::write(path.join("market.deals"),"deposit ann 100\ndeposit bob 50\ndeposit cy 50\noffer used.p ann 3 bob\noffer old.p ann 3 bob\ncancel old.p ann\n").unwrap();
    let mut m = Market::connect(path.to_str().unwrap());
    let mut cache = Quotes::default();
    let page = cache.payload(&mut m, &json!({"needs":ids}), 1, None).unwrap();
    let Payload::Quotes { items: OrderedQuotes(rows, _), .. } = &page else { panic!() };
    let shared = rows[1].1.as_ref().unwrap();
    for row in &rows[2..4] {
        assert!(Rc::ptr_eq(shared, row.1.as_ref().unwrap()));
    }
    for id in ["used", "old", "limited"] {
        assert!(cache.alias(id).is_none());
    }
    let page = serde_json::to_value(page).unwrap();
    for (i, id) in ids.into_iter().enumerate() {
        let expected = market::Quote::plan(m.needs.read().unwrap(), m.deals.read().unwrap(), id)
            .map(|q| q.response(id))
            .unwrap_or_else(|error| json!({"id":id,"error":error}));
        assert_eq!(page["items"][i], expected, "{id}");
    }
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn shared_quote_bytes_match_json_escapes_duplicates_and_limit() {
    let mut sizes = QuoteSize::default();
    let a = Rc::new(vec!["offer .x ann 7 bob".to_string(), "offer .한글 ann 3 jay".to_string()]);
    let b = Rc::new(vec!["offer .y a 7 b\\\"\t".to_string()]);
    for offers in [&a, &b, &a] {
        for id in ["n", "한글", "odd\"name", "a\\b", "a\nb", "\u{0000}"] {
            let row = QuoteRow(json!({"need":id,"offers":[],"warnings":["escaped\t"]}), Some(offers.clone()));
            assert_eq!(sizes.bytes(&row), serde_json::to_vec(&row).unwrap().len());
        }
    }
    let ids = vec![json!("n"); 64];
    let row = |pad: usize| QuoteRow(json!({"need":"n","offers":[],"data":"x".repeat(pad)}), Some(a.clone()));
    let exact = LIMIT / 64 - 1 - json_bytes(&row(0));
    let page = quote_rows(&ids, false, Value::Null, |_| Ok(row(exact))).unwrap();
    assert_eq!(json_bytes(&serde_json::to_value(page).unwrap()["items"]), LIMIT + 1);
    assert!(quote_rows(&ids, false, Value::Null, |_| Ok(row(exact + 1))).is_err());
    assert!(quote_rows(&ids, true, Value::Null, |_| Ok(row(exact + 1))).is_ok());
}

#[test]
fn factored_quotes_expand_to_original_pages_and_bind_revision() {
    let dir = std::env::temp_dir().join(format!("wtn-factor-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("market.needs"),"product p by bob gives x cost=3\nproduct q by cy gives y cost=2\nneed n by ann wants x y\nneed m by ann wants y\nneed 가.나 by ann wants x y\nneed b by ann wants y\nneed c by ann wants x y\n").unwrap();
    std::fs::write(dir.join("market.deals"), "deposit ann 100\ndeposit bob 100\ndeposit cy 100\n").unwrap();
    let mut m = Market::connect(dir.to_str().unwrap());
    let mut cache = Quotes::default();
    let tool = TOOLS.iter().find(|t| t.0 == "quotes").unwrap();
    let mut args =
        json!({"needs":["n","m","missing","가.나","n","b","c"],"compact":true,"since":"start","factor":true});
    assert!(tool.accepts(&mut args));
    assert!(!tool.accepts(&mut json!({"needs":["n"],"factor":true})));
    let mut page = cache.answer(&mut m, &args, 1).unwrap();
    assert_eq!(cache.answer(&mut m, &args, 1).unwrap(), page);
    args["since"] = page["revision"].clone();
    assert_eq!(cache.answer(&mut m, &args, 1).unwrap()["unchanged"], true);
    args["factor"] = false.into();
    let full = cache.answer(&mut m, &args, 1).unwrap();
    assert_ne!(full["revision"], page["revision"]);
    assert_eq!(page["positions"], full["positions"]);
    for (i, source) in [(3, 0), (4, 1), (5, 0)] {
        assert_eq!(page["items"][i]["offer_source"], source);
        assert!(page["items"][i].get("offers").is_none());
        let from = page["items"][source]["need"].as_str().unwrap();
        let to = page["items"][i]["need"].as_str().unwrap();
        let offers = page["items"][source]["offers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().replacen(&format!("offer {from}."), &format!("offer {to}."), 1))
            .collect::<Vec<_>>();
        page["items"][i].as_object_mut().unwrap().remove("offer_source");
        page["items"][i]["offers"] = offers.into();
    }
    assert_eq!(page["items"], full["items"]);
    std::fs::remove_dir_all(dir).unwrap();
}
