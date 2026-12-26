use super::*;

#[test]
fn demand_poll_tracks_needs_across_sessions_and_external_changes() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-demand-poll-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.needs");
    let base = "need one by a wants x\nneed two by b wants x\n";
    fs::write(&path, base).unwrap();
    let poll = |r: &str| ("gaps", json!({"needs_revision":r}));
    let get = |value: &Value| value["result"]["structuredContent"].clone();
    let first = session(&dir.0, &[], vec![("gaps", json!({})), poll("latest")]);
    assert!(get(&first[0])["text"].as_str().unwrap().contains("people 2"));
    let snapshot = get(&first[1]);
    assert_eq!(snapshot["missing"][0]["people"], 2);
    assert_eq!(snapshot["missing"][0]["needs"], json!(["one", "two"]));
    let revision = snapshot["needs_revision"].as_str().unwrap();
    assert_eq!(revision.len(), 64);
    let r = session_after(
        &dir.0,
        &[],
        vec![poll(revision), poll(revision), poll(revision), poll(revision), poll("latest")],
        |i| match i {
            0 => fs::write(dir.0.join("market.deals"), "deposit a 42\n").unwrap(),
            1 => writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "retract one by a").unwrap(),
            2 => writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "product p by c gives x cost=1")
                .unwrap(),
            _ => {}
        },
    );
    assert_eq!(get(&r[0]), json!({"unchanged":true}));
    assert_eq!(get(&r[1]), get(&r[0]));
    let changed = get(&r[2]);
    assert_ne!(changed["needs_revision"], revision);
    assert_eq!(changed["missing"][0]["people"], 1);
    assert_eq!(changed["missing"][0]["needs"], json!(["two"]));
    let solved = get(&r[3]);
    assert_eq!(solved["missing_count"], 0);
    assert_eq!(solved, get(&r[4]));
    assert_ne!(solved["needs_revision"], changed["needs_revision"]);
    let invalid = session(
        &dir.0,
        &[],
        vec![
            poll("snapshot"),
            poll(""),
            poll(&"A".repeat(64)),
            poll(&"a".repeat(63)),
            ("gaps", json!({"needs_revision":null})),
        ],
    );
    assert!(invalid.iter().all(|v| v["error"]["code"] == -32602));
    assert!(!dir.0.join("keys").exists());
}

#[test]
fn compact_gaps_keep_exact_counts_and_bind_poll_shape() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-gap-shape-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.needs");
    let mut text = String::from(
        "product p by seller gives api cost=7\nneed pricey by a wants api cost<=2\nneed other by b wants api cost<=3\n",
    );
    for i in 0..12 {
        text += &format!("need n{i} by a{} wants x y\n", i % 3);
    }
    text += "need last by c wants z\nretract n2 by a2\n";
    fs::write(&path, &text).unwrap();
    let run = |args: Vec<Value>| session(&dir.0, &[], args.into_iter().map(|arg| ("gaps", arg)).collect());
    let replies = run(vec![
        json!({"needs_revision":"latest"}),
        json!({"top":0}),
        json!({"top":1}),
        json!({"samples":10}),
        json!({"samples":1,"top":2}),
    ]);
    let get = |i: usize| &replies[i]["result"]["structuredContent"];
    for (i, reply) in replies.iter().enumerate() {
        assert_eq!(get(i)["missing_count"], 3, "{:?}", reply);
        assert_eq!(get(i)["too_dear_count"], 2);
        assert_eq!(get(i)["needs_revision"].as_str().unwrap().len(), 64);
    }
    assert_eq!(get(1).as_object().unwrap().len(), 3);
    assert_eq!(get(2)["missing"], json!([["x", 3]]));
    assert_eq!(get(2)["too_dear"], json!([["pricey", 7, 2]]));
    assert!(get(2).get("samples").is_none());
    assert_eq!(get(3)["missing"], json!([["x", 3, 0], ["y", 3, 0], ["z", 1, 1]]));
    assert_eq!(get(3)["samples"].as_array().unwrap().len(), 2);
    for (row, full) in get(3)["missing"].as_array().unwrap().iter().zip(get(0)["missing"].as_array().unwrap()) {
        assert_eq!(row[0], full["nobody_makes"]);
        assert_eq!(row[1], full["people"]);
        assert_eq!(get(3)["samples"][row[2].as_u64().unwrap() as usize], full["needs"]);
    }
    assert_eq!(get(4)["samples"], json!([["n0"]]));
    let r = &get(4)["needs_revision"];
    let polls = run(vec![
        json!({"needs_revision":r,"top":2,"samples":1}),
        json!({"needs_revision":r,"top":2,"samples":2}),
        json!({"needs_revision":r,"top":1,"samples":1}),
        json!({"needs_revision":r}),
    ]);
    assert_eq!(polls[0]["result"]["structuredContent"], json!({"unchanged":true}));
    for row in &polls[1..] {
        assert_ne!(row["result"]["structuredContent"]["needs_revision"], *r);
        assert_eq!(row["result"]["structuredContent"]["missing_count"], 3);
    }
    let bad = run(vec![
        json!({"top":51}),
        json!({"top":-1}),
        json!({"samples":11}),
        json!({"samples":0.5}),
        json!({"samples":null}),
    ]);
    assert!(bad.iter().all(|row| row["error"]["code"] == -32602));
    assert_eq!(fs::read_to_string(&path).unwrap(), text);
}
