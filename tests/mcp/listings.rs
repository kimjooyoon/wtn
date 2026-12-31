use super::*;

#[test]
fn agent_listings_move_gaps_without_spending() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-listings-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let funds = dir.0.join("market.deals");
    fs::write(&funds, "deposit ann 10\ndeposit bob 10\n").unwrap();
    let need = ("publish_need", json!({"id":"n","has":["raw"],"wants":["report"],"budget":4}));
    let product = ("publish_product", json!({"id":"p","takes":["raw"],"gives":["report"],"cost":5}));
    for opts in [&[][..], &["--sponsor", "pool"][..]] {
        for reply in session(&dir.0, opts, vec![need.clone(), product.clone()]) {
            assert_eq!(reply["error"]["code"], -32602);
        }
    }
    let gaps = ("gaps", json!({"top":10}));
    let r = session(&dir.0, &["--as", "ann"], vec![need.clone(), gaps.clone(), need]);
    assert_eq!(r[0]["result"]["structuredContent"]["next"]["arguments"]["need"], "n");
    assert_eq!(r[1]["result"]["structuredContent"]["missing"], json!([["report", 1]]));
    assert_eq!(r[2]["result"]["isError"], true);
    let r = session(
        &dir.0,
        &["--as", "bob"],
        vec![product, gaps.clone(), ("publish_product", json!({"id":"q","gives":["report"],"cost":4})), gaps],
    );
    assert_eq!(r[1]["result"]["structuredContent"]["too_dear"], json!([["n", 5, 4]]));
    assert_eq!(r[3]["result"]["structuredContent"]["too_dear_count"], 0);
    assert_eq!(r[3]["result"]["structuredContent"]["missing_count"], 0);
    let q = session(&dir.0, &["--as", "ann"], vec![("quote", json!({"need":"n"}))]);
    assert_eq!(q[0]["result"]["isError"], true);
    assert_eq!(fs::read_to_string(&funds).unwrap(), "deposit ann 10\ndeposit bob 10\n");
    fs::write(&funds, "deposit ann 10\ndeposit bob 16\n").unwrap();
    let q = session(&dir.0, &["--as", "ann"], vec![("quote", json!({"need":"n"}))]);
    assert_eq!(q[0]["result"]["structuredContent"]["cost"], 4);
    assert!(q[0]["result"]["structuredContent"]["quote_id"].is_string());
    let path = dir.0.join("market.needs");
    let before = fs::read(&path).unwrap();
    for wants in [
        json!([]),
        json!(["by"]),
        json!([""]),
        json!(["a", "a"]),
        json!(["wants"]),
        json!(["cost=0"]),
        json!(["a\nneed b"]),
        json!(vec!["x"; 65]),
    ] {
        let r = session(&dir.0, &["--as", "ann"], vec![("publish_need", json!({"id":"bad","wants":wants,"budget":0}))]);
        assert_eq!(r[0]["error"]["code"], -32602);
    }
    assert_eq!(fs::read(path).unwrap(), before);
    assert_eq!(fs::read_to_string(funds).unwrap(), "deposit ann 10\ndeposit bob 16\n");
}

#[test]
fn release_rejects_writes_even_with_the_matching_archive_key() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-pq-hold-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let keys = dir.0.join("keys");
    let needs = dir.0.join("market.needs");
    let deals = dir.0.join("market.deals");
    lines::Store::<needs::Document>::with_fixture_keys(needs.to_str().unwrap(), keys.clone()).key("buyer").unwrap();
    lines::Store::<deals::Ledger>::with_fixture_keys(deals.to_str().unwrap(), keys.clone()).key("buyer").unwrap();
    let read = || [fs::read(&needs).unwrap(), fs::read(&deals).unwrap()];
    let before = read();
    let requests = vec![("publish_need", json!({"id":"hold","wants":["task"],"budget":5}))];
    let result = session(&dir.0, &["--as", "buyer"], requests);
    assert_eq!(result[0]["result"]["isError"], true, "{result:?}");
    assert!(result[0].to_string().contains("pqc_activation_required"), "{result:?}");
    let attempt = Command::new(env!("CARGO_BIN_EXE_wtn"))
        .arg(&dir.0)
        .args(["add", "deposit buyer 100"])
        .env("LINES_KEYS", keys)
        .env("LINES_CACHE", dir.0.join("cache"))
        .output()
        .unwrap();
    assert!(!attempt.status.success());
    assert_eq!(before, read());
}

#[test]
fn signed_listings_guard_the_whole_batch() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-batch-listings-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let out = Command::new(crate::archive::artifact("archive_market"))
        .arg(&dir.0)
        .args(["key", "agent"])
        .env("LINES_KEYS", dir.0.join("keys"))
        .env("LINES_CACHE", dir.0.join("cache"))
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let path = dir.0.join("market.needs");
    let before = fs::read(&path).unwrap();
    let item = |i| json!({"id":format!("n{i}"),"wants":["api"],"budget":4});
    let mut items = (0..511).map(item).collect::<Vec<_>>();
    items.push(json!({"id":"api1","gives":["api"],"cost":5}));
    let call = |opts: &[&str], args| crate::historical_session(&dir.0, opts, vec![("publish_many", args)]).remove(0);
    let actor = &["--as", "agent"][..];
    let request = json!({"items":items});
    for opts in [&[][..], &["--sponsor", "pool"][..]] {
        assert_eq!(call(opts, request.clone())["error"]["code"], -32602);
    }
    for bad in [
        json!([]),
        json!([item(0),{"id":"b","gives":["has"],"cost":1}]),
        json!([{"id":"x","gives":["y"],"budget":3,"wants":["q"]}]),
        json!((0..513).map(item).collect::<Vec<_>>()),
    ] {
        assert_eq!(call(actor, json!({"items":bad}))["error"]["code"], -32602);
    }
    let preview = call(actor, request.clone());
    let rev = &preview["result"]["structuredContent"]["commit_revision"];
    assert!(rev.is_string(), "{preview}");
    assert_eq!(fs::read(&path).unwrap(), before);
    let submit = json!({"items":items,"commit_revision":rev});
    assert_eq!(call(actor, json!({"items":[item(0),item(0)],"commit_revision":rev}))["result"]["isError"], true);
    assert_eq!(call(&["--as", "other"], submit.clone())["result"]["isError"], true);
    assert_eq!(fs::read(&path).unwrap(), before);
    let replies = std::thread::scope(|scope| {
        let a = scope.spawn(|| call(actor, submit.clone()));
        let b = call(actor, submit.clone());
        [a.join().unwrap(), b]
    });
    assert_eq!(replies.iter().filter(|r| r["result"]["isError"] == true).count(), 1);
    let done = replies.iter().find(|r| r["result"]["structuredContent"]["count"] == 512).unwrap();
    let after = fs::read(&path).unwrap();
    let next = &done["result"]["structuredContent"]["commit_revision"];
    assert_ne!(next, rev);
    assert_eq!(call(actor, json!({"items":[item(700)],"commit_revision":rev}))["result"]["isError"], true);
    assert_eq!(call(actor, json!({"items":[item(700),item(0)],"commit_revision":next}))["result"]["isError"], true);
    assert_eq!(call(actor, request)["result"]["isError"], true);
    assert_eq!(fs::read(&path).unwrap(), after);
    let gaps = crate::historical_session(&dir.0, &[], vec![("gaps", json!({"top":0}))]);
    assert_eq!(gaps[0]["result"]["structuredContent"]["too_dear_count"], 511);
}

#[test]
fn compact_listings_are_exact_and_cannot_change_actor() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-compact-listings-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let actor = &["--as", "agent"][..];
    let call = |args| session(&dir.0, actor, vec![("publish_many", args)]).remove(0);
    let items = json!(["n wants 보고서 0 raw","p gives 보고서 1000000000 raw",{"id":"n2","wants":["vpn"],"budget":4},"v gives vpn 3"]);
    let preview = call(json!({"items":items}));
    let rev = &preview["result"]["structuredContent"]["commit_revision"];
    assert!(rev.is_string(), "{preview}");
    for row in [
        "",
        "x wants api 01",
        "x wants api -1",
        "x wants api +2",
        "x wants api 1000000001",
        "x gives by 3",
        "x gives api 4 takes",
        "x wants api 3 by mal",
        "x gives api 5\nneed z",
        "x wants  api 0",
        "x wants api 4 ",
        "x gives api 3 #",
        "x gives api 3 a b",
        "x sells api 4",
        "x wants api 4.0",
        " wants api 1",
    ] {
        let r = call(json!({"items":[items[0],row],"commit_revision":rev}));
        assert_eq!(r["error"]["code"], -32602, "{row:?}");
    }
    let conflict = call(json!({"items":[items[2],"n2 gives other 1"],"commit_revision":rev}));
    assert_eq!(conflict["result"]["isError"], true);
    let path = dir.0.join("market.needs");
    assert_eq!(fs::read(&path).unwrap(), b"");
    let result = call(json!({"items":items,"commit_revision":rev}));
    assert_eq!(result["result"]["structuredContent"]["count"], 4);
    assert_eq!(
        fs::read_to_string(path).unwrap(),
        "need n by agent has raw wants 보고서 cost<=0\nproduct p by agent takes raw gives 보고서 cost=1000000000\nneed n2 by agent wants vpn cost<=4\nproduct v by agent gives vpn cost=3\n"
    );
}
