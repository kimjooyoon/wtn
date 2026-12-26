use super::*;

#[test]
fn usage_counts_only_settled_jobs() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-usage-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    fs::write(dir.0.join("market.deals"), "deposit ann 100\npay ann bob 10 transfer\n").unwrap();
    let usage = ("usage", json!({"payer":"ann"}));
    let initial = session(
        &dir.0,
        &["--as", "ann"],
        vec![("want", json!({"id":"job","reward":7,"rules":"starts hello"})), usage.clone()],
    );
    let before = &initial[1]["result"]["structuredContent"];
    assert_eq!(before["paid_jobs"], 0);
    assert!(before["last_paid_day"].is_null());
    let reply = session(&dir.0, &["--as", "bob"], vec![("give", json!({"id":"job","text":"hello"}))]);
    assert!(reply[0]["result"]["structuredContent"]["receipt"].is_string());
    let r = session(&dir.0, &[], vec![usage, ("usage", json!({"payer":"bob"}))]);
    assert_eq!(
        r[0]["result"]["structuredContent"],
        json!({"payer":"ann","day":0,"gross_rewards":7,"last_paid_day":0,"paid_jobs":1})
    );
    assert_eq!(r[1]["result"]["structuredContent"]["paid_jobs"], 0);
}

#[test]
fn bulk_reads_match_individual_results_including_duplicates_and_errors() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-bulk-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    fs::write(
        dir.0.join("market.needs"),
        "product p by bob gives x cost=5\nneed n by ann wants x\nneed poor by cy wants x\n",
    )
    .unwrap();
    let initial = "deposit ann 100\ndeposit bob 100\noffer a ann 5 bob\npay ann bob 10 transfer\n";
    let file = dir.0.join("market.deals");
    fs::write(&file, initial).unwrap();
    let calls = vec![
        ("claims", json!({"ids":["a","bad","a","transfer"]})),
        ("claim", json!({"id":"a"})),
        ("claim", json!({"id":"bad"})),
        ("claim", json!({"id":"transfer"})),
        ("quotes", json!({"needs":["n","bad","n","poor"]})),
        ("quote", json!({"need":"n"})),
        ("quote", json!({"need":"bad"})),
        ("quote", json!({"need":"poor"})),
        ("activity", json!({"payers":["ann","bob","ann"]})),
        ("usage", json!({"payer":"ann"})),
        ("usage", json!({"payer":"bob"})),
        ("quotes", json!({"needs":vec!["n";65]})),
        ("claims", json!({"ids":["a","a bob"]})),
        ("activity", json!({"payers":[]})),
    ];
    let replies = session(&dir.0, &[], calls);
    let result = |i: usize| &replies[i]["result"]["structuredContent"];
    for i in [0, 4] {
        let items = &result(i)["items"];
        assert_eq!(items[0], *result(i + 1));
        assert_eq!(items[1]["error"], replies[i + 2]["result"]["content"][0]["text"]);
        assert_eq!(items[2], items[0]);
        assert_eq!(items[3], *result(i + 3));
        assert_eq!(
            serde_json::from_str::<Value>(replies[i]["result"]["content"][0]["text"].as_str().unwrap()).unwrap(),
            *result(i)
        );
    }
    assert_eq!(result(0)["items"][0]["if_paid"]["net"], 4);
    assert!(result(4)["items"][0]["quote_id"].is_string());
    assert!(result(4)["items"][3]["refused"].is_string());
    assert_eq!(result(8)["items"], json!([result(9), result(10), result(9)]));
    for r in &replies[11..] {
        assert_eq!(r["error"]["code"], -32602);
    }
    assert_eq!(fs::read_to_string(file).unwrap(), initial);
}

#[test]
fn activity_joins_balances_in_input_order_at_one_revision() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-activity-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let initial = "deposit p 500\ndeposit m 100\noffer job p 20 m\nclaim job m\n".to_owned() + &"day\n".repeat(7);
    fs::write(&path, &initial).unwrap();
    let payers = ["p", "missing", "m", "p"];
    let r = session(
        &dir.0,
        &[],
        vec![
            ("activity", json!({"payers":payers,"with_balances":true,"revision":"latest"})),
            ("activity", json!({"payers":payers,"with_balances":false})),
            ("balances", json!({"people":payers})),
            ("activity", json!({"payers":vec!["p";1000],"with_balances":true})),
            ("activity", json!({"payers":vec!["p";1001],"with_balances":true})),
            ("activity", json!({"payers":["p"],"with_balances":1})),
        ],
    );
    let result = |i: usize| &r[i]["result"]["structuredContent"];
    let joined = result(0);
    assert!(joined["revision"].is_string(), "{r:?}");
    assert_eq!(joined["columns"], json!(["paid_jobs", "gross_rewards", "last_paid_day", "free", "earned"]));
    assert_eq!(joined["day"], result(2)["day"]);
    assert_eq!(joined["rows"].as_array().unwrap().len(), payers.len());
    assert_eq!(joined["rows"][0][0], 1);
    for (i, payer) in payers.iter().enumerate() {
        let u = &result(1)["items"][i];
        let b = &result(2)["accounts"][*payer];
        assert_eq!(
            joined["rows"][i],
            json!([u["paid_jobs"], u["gross_rewards"], u["last_paid_day"], b["free"], b["earned"]])
        );
    }
    assert_eq!(result(3)["rows"].as_array().unwrap().len(), 1000);
    for reply in &r[4..] {
        assert_eq!(reply["error"]["code"], -32602);
    }
    assert_eq!(fs::read_to_string(path).unwrap(), initial);
}

#[test]
fn activity_watch_preserves_unread_rows_on_bad_requests() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-activity-watch-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    fs::write(&path, "deposit p 500\n").unwrap();
    let start = ("watch_activity", json!({"payers":["p","unknown","p"]}));
    let first = session(&dir.0, &[], vec![start.clone()]);
    let baseline = &first[0]["result"]["structuredContent"];
    let poll = ("activity_changes", json!({"watch":baseline["watch"]}));
    let r = session_after(
        &dir.0,
        &[],
        vec![
            poll.clone(),
            start,
            poll.clone(),
            ("watch_activity", json!({"payers":[]})),
            ("watch_activity", json!({"payers":vec!["p";1001]})),
            ("activity_changes", json!({"watch":"wrong"})),
            ("watch_phases", json!({"ids":["job"]})),
            poll.clone(),
            poll,
        ],
        |i| {
            if i == 2 {
                writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "deposit p 1\nday").unwrap();
            }
        },
    );
    let page = |i: usize| &r[i]["result"]["structuredContent"];
    assert_eq!(page(1), baseline);
    assert_eq!(page(2)["changes"], json!([]));
    assert_eq!(page(2)["watch"], baseline["watch"]);
    for i in [3, 4] {
        assert_eq!(r[i]["error"]["code"], -32602);
    }
    for i in [0, 5, 8] {
        assert!(r[i]["result"]["content"][0]["text"].as_str().unwrap().contains("activity_watch_expired"));
    }
    assert_eq!(page(7)["day"], 1);
    assert_ne!(page(7)["revision"], baseline["revision"]);
    assert_ne!(page(7)["watch"], baseline["watch"]);
    assert_eq!(page(7)["changes"], json!([[0, [0, 0, null, 0, 501]], [2, [0, 0, null, 0, 501]]]));
}
