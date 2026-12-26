use super::*;

#[test]
fn repeated_quotes_follow_both_documents_and_preserve_request_order() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-price-view-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let needs = dir.0.join("market.needs");
    let deals = dir.0.join("market.deals");
    let initial = "product a by bob gives x cost=1\nproduct b by bob gives y cost=1\nneed n by ann wants x y cost<=3\n";
    let money = "deposit ann 100\ndeposit bob 100\n";
    fs::write(&needs, initial).unwrap();
    fs::write(&deals, money).unwrap();
    let q = ("quote", json!({"need":"n"}));
    let batch = ("quotes", json!({"needs":["n","missing"]}));
    let replies = session_after(
        &dir.0,
        &[],
        vec![
            q.clone(),
            q.clone(),
            q.clone(),
            q.clone(),
            q.clone(),
            batch.clone(),
            batch,
            ("quotes", json!({"needs":["missing","n"]})),
            q,
        ],
        |i| match i {
            1 => fs::write(&needs, format!("{initial}product pair by bob gives x y cost=3\n")).unwrap(),
            3 => fs::write(&deals, format!("{money}deposit ann 10\n")).unwrap(),
            7 => fs::write(&needs, format!("{initial}product pair by bob gives x y cost=3\nretract pair by bob\n"))
                .unwrap(),
            _ => {}
        },
    );
    let result = |i: usize| &replies[i]["result"];
    assert_eq!(result(0)["isError"], true);
    assert_eq!(result(0), result(1));
    assert_eq!(result(2)["structuredContent"]["cost"], 3);
    assert_eq!(result(2), result(3));
    assert_eq!(result(4)["structuredContent"]["balance"], 110);
    assert_eq!(result(5), result(6));
    assert_eq!(result(5)["structuredContent"]["items"][0], result(4)["structuredContent"]);
    assert_eq!(result(7)["structuredContent"]["items"][1], result(4)["structuredContent"]);
    assert_eq!(result(8)["isError"], true);
}

#[test]
fn a_quote_dies_with_its_sellers_or_funding_and_the_last_one_buys_once() {
    for order in [[1, 2, 3], [3, 2, 1]] {
        let [a, b] = if order[0] == 1 { ["1", "2"] } else { ["2", "1"] };
        let retract = |i: &str| format!("retract x{i} by s{i}\n");
        let grant = |n: u64| format!("grant ann {n}\n");
        let steps = [
            ([String::new(), String::new()], (a, 2, 0)),
            ([retract(a), String::new()], (b, 2, 0)),
            ([String::new(), grant(1)], (b, 2, 1)),
            ([retract(b), grant(1)], ("3", 3, 2)),
            ([String::new(), grant(9)], ("3", 3, 3)),
            ([String::new(), grant(9)], ("3", 3, 3)),
        ];
        let dir = Sandbox(std::env::temp_dir().join(format!("wtn-old-quotes-{}-{}", order[0], std::process::id())));
        fs::create_dir(&dir.0).unwrap();
        let paths = ["market.needs", "market.deals"].map(|name| dir.0.join(name));
        let products = order.map(|i| format!("product x{i} by s{i} gives x cost={}\n", 2 + i / 3)).concat();
        fs::write(&paths[0], format!("{products}need n by ann wants x\n")).unwrap();
        fs::write(&paths[1], "deposit ann 100\ndeposit s1 100\ndeposit s2 100\ndeposit s3 100\n").unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_wtn"))
            .arg(&dir.0)
            .args(["mcp", "--as", "ann"])
            .env("LINES_CACHE", dir.0.join("cache"))
            .env("LINES_KEYS", dir.0.join("keys"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
        let mut send = |method: &str, params: Value| {
            writeln!(input, "{}", json!({"jsonrpc":"2.0","id":1,"method":method,"params":params})).unwrap();
            serde_json::from_str::<Value>(&output.next().unwrap().unwrap()).unwrap()["result"].take()
        };
        send("initialize", json!({}));
        let mut call = |name: &str, args: Value| send("tools/call", json!({"name":name,"arguments":args}));
        let bytes = || paths.each_ref().map(|path| fs::read(path).unwrap());
        let mut ids: Vec<Value> = Vec::new();
        for (lines, (seller, cost, free)) in steps {
            for (path, line) in paths.iter().zip(lines) {
                fs::OpenOptions::new().append(true).open(path).unwrap().write_all(line.as_bytes()).unwrap();
            }
            let quote = call("quote", json!({"need":"n"}))["structuredContent"].take();
            assert_eq!(call("quotes", json!({"needs":["n"]}))["structuredContent"]["items"][0], quote);
            assert_eq!(quote["cost"], cost, "{quote}");
            assert_eq!(quote["spend"], json!({"free":free,"earned":cost - free}), "{quote}");
            assert_eq!(quote["offers"], json!([format!("offer n.x{seller} ann {cost} s{seller}")]));
            let before = bytes();
            for old in ids.iter().filter(|old| **old != quote["quote_id"]) {
                assert_eq!(call("buy", json!({"need":"n","quote_id":old}))["isError"], true);
            }
            assert_eq!(bytes(), before);
            ids.push(quote["quote_id"].clone());
        }
        assert_eq!(ids[4], ids[5], "more free points than the cost change nothing");
        ids.dedup();
        assert_eq!(ids.iter().map(Value::to_string).collect::<std::collections::BTreeSet<_>>().len(), 5);
        let before = bytes();
        let buy = json!({"need":"n","quote_id":ids[4]});
        assert_ne!(call("buy", buy.clone())["isError"], true);
        assert_eq!(call("buy", buy)["isError"], true);
        let after = bytes();
        assert_eq!(after[0], before[0]);
        assert_eq!(after[1].strip_prefix(&before[1][..]).unwrap(), b"offer n.x3 ann 3 s3\n");
        let left = call("balances", json!({"people":["ann"]}))["structuredContent"]["accounts"]["ann"].take();
        assert_eq!((&left["free"], &left["earned"]), (&json!(17), &json!(100)));
        drop(input);
        assert!(child.wait().unwrap().success());
    }
}

#[test]
fn compact_quotes_preserve_order_errors_refusals_and_revisions() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-positions-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    fs::write(
        dir.0.join("market.needs"),
        "product p by bob gives x cost=5\nneed n by ann wants x\nneed poor by cy wants x\n",
    )
    .unwrap();
    let file = dir.0.join("market.deals");
    let initial = "deposit ann 100\ndeposit bob 100\n";
    fs::write(&file, initial).unwrap();
    let ids = ["bad", "n", "bad", "poor", "n"];
    let compact = ("quotes", json!({"needs":ids,"compact":true}));
    let replies = session(
        &dir.0,
        &[],
        vec![("quotes", json!({"needs":ids})), compact.clone(), ("quotes", json!({"needs":ids,"compact":"true"}))],
    );
    let page = &replies[1]["result"]["structuredContent"];
    assert_eq!(page["positions"], json!([0, 1, 0, 2, 1]));
    assert_eq!(page["items"].as_array().unwrap().len(), 3);
    for (i, index) in page["positions"].as_array().unwrap().iter().enumerate() {
        assert_eq!(
            page["items"][index.as_u64().unwrap() as usize],
            replies[0]["result"]["structuredContent"]["items"][i]
        );
    }
    assert!(page["items"][0]["error"].is_string());
    assert!(page["items"][2]["refused"].is_string());
    assert_eq!(
        serde_json::from_str::<Value>(replies[1]["result"]["content"][0]["text"].as_str().unwrap()).unwrap(),
        *page
    );
    assert_eq!(replies[2]["error"]["code"], -32602);
    assert_eq!(fs::read_to_string(&file).unwrap(), initial);
    let refreshed = session_after(&dir.0, &[], vec![compact.clone(), compact], |i| {
        if i == 0 {
            fs::write(&file, format!("{initial}deposit ann 1\n")).unwrap();
        }
    });
    for (i, reply) in refreshed.iter().enumerate() {
        assert_eq!(reply["result"]["structuredContent"]["items"][1]["balance"], 100 + i);
    }
}
