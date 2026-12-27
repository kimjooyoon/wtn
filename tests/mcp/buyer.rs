use super::*;

#[test]
fn guarded_buy_rechecks_reserve_and_terms_at_commit() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-guard-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    fs::write(dir.0.join("market.needs"), "product p by bob gives x cost=5\nneed n by ann wants x\n").unwrap();
    let ledger = dir.0.join("market.deals");
    let initial = "deposit ann 100\ndeposit bob 100\n";
    fs::write(&ledger, initial).unwrap();
    let run = |calls| session(&dir.0, &["--as", "ann"], calls);
    let quote = run(vec![("quote", json!({"need":"n"}))]);
    assert!(quote[0]["result"]["_meta"].get("io.github.kimjooyoon/buyerRemaining").is_none());
    let hash = &quote[0]["result"]["structuredContent"]["quote_id"];
    let args = json!({"need":"n","quote_id":hash,"guard":{"cost":5,"stake":5,"reserve":90,"sellers":["bob"]}});
    for (key, value) in [("cost", json!(4)), ("stake", json!(0)), ("sellers", json!(["eve"])), ("reserve", json!(91))] {
        let mut bad = args.clone();
        bad["guard"][key] = value;
        assert_eq!(run(vec![("buy", bad)])[0]["result"]["isError"], true);
    }
    let mut missing = args.clone();
    missing["guard"].as_object_mut().unwrap().remove("stake");
    assert_eq!(run(vec![("buy", missing)])[0]["error"]["code"], -32602);
    assert_eq!(fs::read_to_string(&ledger).unwrap(), initial);
    let changed = format!("{initial}withdraw ann 1\n");
    fs::write(&ledger, &changed).unwrap();
    let result = run(vec![("quote", json!({"need":"n"})), ("buy", args.clone())]);
    assert_eq!(result[0]["result"]["structuredContent"]["quote_id"], *hash);
    assert_eq!(result[1]["result"]["isError"], true);
    assert_eq!(fs::read_to_string(&ledger).unwrap(), changed);
    let mut valid = args;
    valid["guard"]["reserve"] = 89.into();
    assert!(run(vec![("buy", valid)])[0]["result"]["structuredContent"]["receipt"].is_string());
}

#[test]
fn buyer_limit_is_shared_across_slots_and_checked_again_on_append() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-limit-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let mut doc = String::from("product p by bob gives x cost=5\nproduct q by bob gives y cost=2\n");
    doc += "need n by ann wants x\nneed m by ann wants x\nneed k by ann wants y\nneed other by eve wants y\n";
    fs::write(dir.0.join("market.needs"), doc).unwrap();
    let ledger = dir.0.join("market.deals");
    fs::write(&ledger, "deposit ann 100\ndeposit bob 100\ndeposit eve 100\n").unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_wtn"))
        .arg(&dir.0)
        .args(["mcp", "--sessions", "2", "--buyer", "ann", "14"])
        .env("LINES_CACHE", dir.0.join("cache"))
        .env("LINES_KEYS", dir.0.join("keys"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut request = |slot: u8, op: &str, args: Value, linked: bool| {
        let (method, mut params) = match op {
            "initialize" | "tools/list" | "ping" => (op, json!({})),
            _ => ("tools/call", json!({"name":op,"arguments":args})),
        };
        params["_meta"] = json!({"io.github.kimjooyoon/session":slot,"io.github.kimjooyoon/structuredOnly":true});
        if linked {
            params["_meta"]["io.github.kimjooyoon/links"] = true.into();
        }
        writeln!(input, "{}", json!({"jsonrpc":"2.0","id":1,"method":method,"params":params})).unwrap();
        serde_json::from_str::<Value>(&output.next().unwrap().unwrap()).unwrap()
    };
    let mut send = |slot, op: &str, args| request(slot, op, args, true);
    let remaining =
        |response: Value| response["result"]["_meta"]["io.github.kimjooyoon/buyerRemaining"].as_u64().unwrap();
    for slot in [0, 1] {
        assert_eq!(remaining(send(slot, "initialize", json!({}))), 14);
    }
    let list = send(0, "tools/list", json!({}));
    let tools = list["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 12);
    let reads = tools.iter().find(|t| t["name"] == "reads").unwrap();
    assert!(reads["inputSchema"]["properties"].get("revision").is_none());
    assert!(tools.iter().any(|t| t["name"] == "buy"));
    for op in ["want_many", "publish", "reward_demand", "give", "prepare_group", "commit_group", "reuse_exact"] {
        assert_eq!(send(0, op, json!({}))["error"]["message"], "Tool unavailable in this session. Use tools/list");
    }
    let query = json!({"needs":["n","m","k","other","m"],"compact":true});
    let quotes = send(1, "quotes", query.clone());
    let page = &quotes["result"]["structuredContent"];
    assert_eq!(page["positions"], json!([0, 1, 2, 3, 1]));
    assert_eq!(page["items"][3]["error"], "different buyer");
    let buy = |i: usize| json!({"need":page["items"][i]["need"],"quote_id":page["items"][i]["quote_id"]});
    let mut invalid = buy(0);
    invalid["guard"] = json!({"cost":5,"stake":5,"reserve":91,"sellers":["bob"]});
    assert!(send(1, "buy", invalid)["result"]["isError"] == true);
    assert_eq!(remaining(send(0, "ping", json!({}))), 14);
    let bought = send(0, "buy", buy(0));
    assert_eq!(bought["result"]["structuredContent"]["buyer_remaining"], 4, "{bought}");
    assert_eq!(remaining(send(1, "initialize", json!({}))), 4);
    let before = fs::read(&ledger).unwrap();
    let rejected = send(1, "buy", buy(1));
    assert_eq!(rejected["result"]["isError"], true);
    assert_eq!(remaining(rejected), 4);
    assert_eq!(fs::read(&ledger).unwrap(), before);
    let now = send(0, "quote", json!({"need":"m"}));
    assert_eq!(now["result"]["structuredContent"]["refused"], "buyer budget exceeded");
    assert!(now["result"]["structuredContent"]["quote_id"].is_null());
    assert!(now["result"]["_meta"]["io.github.kimjooyoon/links"]["_links"].get("review").is_none());
    let last = send(1, "buy", buy(2));
    assert_eq!(last["result"]["structuredContent"]["buyer_remaining"], 0, "{last}");
    let exhausted = send(0, "quotes", query.clone());
    assert_eq!(exhausted["result"]["structuredContent"]["positions"], page["positions"]);
    assert_eq!(remaining(send(0, "initialize", json!({}))), 0);
    let plain = request(0, "quotes", query, false);
    assert_eq!(plain["result"], json!({"content":[],"structuredContent":exhausted["result"]["structuredContent"]}));
    assert_eq!([remaining(quotes), remaining(now), remaining(exhausted)], [14, 4, 0]);
    drop(input);
    assert!(child.wait().unwrap().success());
}

#[test]
fn ledger_buyers_serialize_across_workers_and_restarts() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-ledger-cap-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    fs::write(
        dir.0.join("market.needs"),
        "product p by bob gives x cost=5\nneed n by ann wants x\nneed m by ann wants x\n",
    )
    .unwrap();
    let ledger = dir.0.join("market.deals");
    fs::write(&ledger, "deposit ann 100\ndeposit bob 100\noffer old ann 3\ncancel old ann\npay ann bob 2 gift\n")
        .unwrap();
    let run = |need: &str, barrier: Option<&std::sync::Barrier>| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_wtn"))
            .arg(&dir.0)
            .args(["mcp", "--ledger-buyer", "ann", "16"])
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
            let response: Value = serde_json::from_str(&output.next().unwrap().unwrap()).unwrap();
            response["result"].clone()
        };
        let init = send("initialize", json!({}));
        let left = "io.github.kimjooyoon/buyerRemaining";
        let q = send("tools/call", json!({"name":"quote","arguments":{"need":need}}));
        let id = &q["structuredContent"]["quote_id"];
        let won = if let Some(sync) = barrier {
            sync.wait();
            assert_eq!(init["_meta"][left], 10);
            assert!(id.is_string(), "{q}");
            let buy = send("tools/call", json!({"name":"buy","arguments":{"need":need,"quote_id":id}}));
            assert_eq!(send("ping", json!({}))["_meta"][left], 0);
            if buy["isError"] == true {
                assert!(buy.to_string().contains("buyer budget exceeded"), "{buy}");
                false
            } else {
                assert_eq!(buy["structuredContent"]["buyer_remaining"], 0);
                true
            }
        } else {
            assert_eq!(init["_meta"][left], 0);
            assert!(id.is_null());
            assert_eq!(q["structuredContent"]["refused"], "buyer budget exceeded");
            false
        };
        drop(input);
        assert!(child.wait().unwrap().success());
        won
    };
    let sync = std::sync::Barrier::new(2);
    let first = std::thread::scope(|scope| {
        let worker = scope.spawn(|| run("n", Some(&sync)));
        let second = run("m", Some(&sync));
        let first = worker.join().unwrap();
        assert_ne!(first, second);
        first
    });
    run(if first { "m" } else { "n" }, None);
    assert_eq!(fs::read_to_string(ledger).unwrap().lines().filter(|l| l.starts_with("offer ")).count(), 2);
}
