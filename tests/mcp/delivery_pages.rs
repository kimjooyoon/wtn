use super::*;

#[test]
fn reads_share_only_the_original_line_in_this_response() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-reads-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let rule = format!("check-{}", deals::hash(b"has x"));
    let bytes = deals::hash(&[255, 254]);
    let data = format!(
        "check 6861732078\ndeposit p 500\noffer a p 10 {rule}\nprove a maker 78\noffer b p 10 {rule}\nprove b maker 7878\noffer copy p 10 {rule}\nreuse copy maker a\noffer again p 10 {rule}\nreuse again maker copy\noffer c p 10 sha256-{bytes}\nprove c maker fffe\noffer open p 10 {rule}\n"
    );
    fs::write(&path, &data).unwrap();
    let read = |ids| ("reads", json!({"ids":ids}));
    let replies = session(
        &dir.0,
        &["--as", "p"],
        vec![
            read(vec!["missing", "copy", "a", "open", "b", "again", "c", "b"]),
            read(vec!["a"; 256]),
            read(vec!["a"; 257]),
            read(vec![]),
            read(vec!["bad id"]),
            read(vec!["again", "a"]),
            ("read", json!({"id":"c"})),
        ],
    );
    let items = |i: usize| &replies[i]["result"]["structuredContent"]["items"];
    let first = items(0);
    assert_eq!(first.as_array().unwrap().len(), 8);
    assert!(first[0]["error"].is_string() && first[3]["error"].is_string());
    assert_eq!(first[1], "x");
    assert_eq!(first[2], 1);
    assert_eq!(first[4], "xx");
    assert_eq!(first[5], 1);
    assert_eq!(first[6], "fffe");
    assert_eq!(first[6], replies[6]["result"]["structuredContent"]["value"]);
    assert_eq!(first[7], 4);
    assert_eq!(items(1)[0], "x");
    assert_eq!(items(1)[255], 0);
    for reply in &replies[2..5] {
        assert_eq!(reply["error"]["code"], -32602);
    }
    assert_eq!(items(5), &json!(["x", 0]));
    assert_eq!(fs::read_to_string(path).unwrap(), data);
}

#[test]
fn reads_limit_counts_escaped_text_and_recovers_without_partial_results() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-read-limit-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let proof = deals::hash(&[0; 4096]);
    let digits = "00".repeat(4096);
    let ids = (0..43).map(|i| format!("j{i}")).collect::<Vec<_>>();
    let mut data = String::from("deposit p 500\n");
    for id in &ids {
        data += &format!("offer {id} p 10 sha256-{proof}\nprove {id} maker {digits}\n");
    }
    data += "offer zero p 10 sha256-";
    data += &deals::hash(b"0");
    data += "\nprove zero maker 30\n";
    fs::write(dir.0.join("market.deals"), data).unwrap();
    let replies = session(
        &dir.0,
        &["--as", "p"],
        vec![
            ("reads", json!({"ids":ids})),
            ("reads", json!({"ids":["zero","zero","j0","j1"]})),
            ("reads", json!({"ids":ids,"max_bytes":1048576})),
            ("reads", json!({"ids":["j42"],"max_bytes":24580})),
            ("reads", json!({"ids":["j42"],"max_bytes":24579})),
        ],
    );
    let page = &replies[2]["result"]["structuredContent"];
    assert_eq!(page["next_index"], 42);
    assert_eq!(page["items"].as_array().unwrap().len(), 42);
    assert!(page["items"].to_string().len() <= 1048576);
    let last = &replies[3]["result"]["structuredContent"];
    assert_eq!(last, &json!({"items":["\0".repeat(4096)],"next_index":null}));
    assert_eq!(last["items"].to_string().len(), 24580);
    assert_eq!(replies[4]["result"]["isError"], true);
    assert!(replies[4]["result"]["content"][0]["text"].as_str().unwrap().contains("24580"));
    let failed = &replies[0]["result"];
    assert_eq!(failed["isError"], true);
    assert!(failed.get("structuredContent").is_none());
    assert!(failed["content"][0]["text"].as_str().unwrap().contains("1 MiB"));
    let result = &replies[1]["result"];
    let items = &result["structuredContent"]["items"];
    assert_eq!(items, &json!(["0", 0, "\0".repeat(4096), "\0".repeat(4096)]));
    assert_eq!(
        serde_json::from_str::<Value>(result["content"][0]["text"].as_str().unwrap()).unwrap(),
        result["structuredContent"]
    );
}

#[test]
fn reads_page_by_utf8_bytes_and_reset_indexes_for_each_suffix() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-read-page-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let proof = deals::hash("가".as_bytes());
    fs::write(dir.0.join("market.deals"),format!(
        "deposit p 50\noffer a p 10 sha256-{proof}\nprove a maker eab080\noffer b p 10 sha256-{proof}\nreuse b maker a\n"
    )).unwrap();
    let ids = ["a", "b", "b", "a"];
    let page = |ids: &[&str], budget: Value| ("reads", json!({"ids":ids,"max_bytes":budget}));
    let replies = session(
        &dir.0,
        &["--as", "p"],
        vec![
            page(&ids, json!(9)),
            page(&ids[2..], json!(9)),
            page(&ids, json!(8)),
            page(&ids, json!(0)),
            page(&ids, json!(1048577)),
            page(&ids, json!(null)),
            page(&ids, json!(1.5)),
            page(&["missing", "a", "b"], json!(1024)),
            ("reads", json!({"ids":ids})),
        ],
    );
    let result = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(result(0), &json!({"items":["가",0],"next_index":2}));
    assert_eq!(result(1), &json!({"items":["가",0],"next_index":null}));
    assert_eq!(result(2), &json!({"items":["가"],"next_index":1}));
    for reply in &replies[3..7] {
        assert_eq!(reply["error"]["code"], -32602);
    }
    assert!(result(7)["items"][0]["error"].is_string());
    assert_eq!(result(7)["items"][2], 1);
    assert_eq!(result(8), &json!({"items":["가",0,0,0]}));
}

#[test]
fn same_text_indexes_only_visible_literals_on_each_page() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-visible-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let mut data = String::from("deposit p 100\ndeposit x 100\n");
    let proof = deals::hash("가".as_bytes());
    for (id, payer, price) in [("first", "p", 10), ("other", "x", 10), ("own", "p", 20)] {
        data += &format!("offer {id} {payer} {price} sha256-{proof}\nprove {id} maker eab080\n");
    }
    data += &format!(
        "offer copy p 10 sha256-{proof}\nreuse copy maker own\noffer diff p 10 sha256-{}\nprove diff maker 30\n",
        deals::hash(b"0")
    );
    let path = dir.0.join("market.deals");
    fs::write(&path, &data).unwrap();
    let ids = ["missing", "first", "other", "own", "diff", "copy", "other", "first"];
    let calls = vec![
        ("reads", json!({"ids": ids})),
        ("reads", json!({"ids": ids, "same_text":false})),
        ("reads", json!({"ids": ids, "same_text":true})),
        ("claims", json!({"ids": ids, "include_text":true})),
        ("claims", json!({"ids": ids, "include_text":true, "same_text":true})),
        ("reads", json!({"ids":["first","own","copy"],"same_text":true,"max_bytes":9})),
        ("reads", json!({"ids":["copy","own"],"same_text":true,"max_bytes":9})),
        ("reads", json!({"ids":["first"],"same_text":1})),
        ("claims", json!({"ids":ids,"same_text":true})),
    ];
    let replies = session(&dir.0, &["--as", "p"], calls);
    let result = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(result(0), result(1));
    assert_eq!(result(0)["items"][3], "가");
    assert_eq!(result(0)["items"][5], 3);
    let mut expected = result(0).clone();
    expected["items"][3] = json!(1);
    expected["items"][5] = json!(1);
    assert_eq!(result(2), &expected);
    assert_eq!(result(2)["items"][2]["withheld"], "not_paid");
    assert_eq!(result(2)["items"][6]["withheld"], "not_paid");
    assert_eq!(result(2)["items"][4], "0");
    let mut claims = result(3).clone();
    claims["items"][3]["text"] = json!(1);
    claims["items"][5]["text"] = json!(1);
    assert_eq!(result(4), &claims);
    assert_eq!(result(4)["items"][3]["paid"]["gross"], 20);
    assert_eq!(result(5), &json!({"items":["가",0],"next_index":2}));
    assert_eq!(result(6), &json!({"items":["가",0],"next_index":null}));
    assert_eq!(replies[7]["error"]["code"], -32602);
    assert!(result(8)["items"].as_array().unwrap().iter().all(|row| row.get("text").is_none()));
    let other = session(&dir.0, &["--as", "x"], vec![("reads", json!({"ids":ids,"same_text":true}))]);
    let items = &other[0]["result"]["structuredContent"]["items"];
    assert_eq!(items[1]["withheld"], "not_paid");
    assert_eq!(items[2], "가");
    assert_eq!(items[3]["withheld"], "not_paid");
    assert_eq!(items[6], 2);
    assert_eq!(fs::read_to_string(path).unwrap(), data);
}

#[test]
fn claims_can_pair_status_and_delivery_on_one_page() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-claim-text-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let proof = deals::hash(b"0");
    let path = dir.0.join("market.deals");
    let data = format!(
        "deposit p 500\ndeposit maker 500\noffer first p 10 sha256-{proof}\nprove first maker 30\noffer copy p 20 sha256-{proof}\nreuse copy maker first\noffer own p 10 sha256-{proof}\nprove own maker 30\noffer pending p 10\nclaim pending maker 78\noffer open p 10\n"
    );
    fs::write(&path, &data).unwrap();
    let ids = ["unknown", "copy", "first", "own", "pending", "open", "copy"];
    let replies = session(
        &dir.0,
        &["--as", "p"],
        vec![
            ("claims", json!({"ids":ids})),
            ("claims", json!({"ids":ids,"include_text":false})),
            ("claims", json!({"ids":ids,"include_text":true})),
            ("claims", json!({"ids":ids,"include_text":1})),
            ("claim", json!({"id":"copy"})),
            ("claims", json!({"ids":ids,"max_bytes":1048576})),
        ],
    );
    let content = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(content(0), content(1));
    assert_eq!(content(0)["items"], content(5)["items"]);
    assert_eq!(content(0)["items"][1], *content(4));
    assert_eq!(replies[3]["error"]["code"], -32602);
    let rows = &content(2)["items"];
    assert!(rows[0]["error"].is_string());
    assert_eq!(rows[1]["text"], "0");
    assert_eq!(rows[1]["paid"]["net"], 19);
    assert_eq!(rows[2]["text"], 1);
    assert_eq!(rows[3]["text"], "0");
    assert_eq!(rows[4]["phase"], "open");
    assert_eq!(rows[4]["text"], "x");
    assert_eq!(rows[5].get("text"), Some(&Value::Null));
    assert_eq!(rows[6]["text"], 1);
    let mut stripped = content(2).clone();
    for row in stripped["items"].as_array_mut().unwrap() {
        row.as_object_mut().unwrap().remove("text");
    }
    assert_eq!(stripped, *content(0));
    let bound = serde_json::to_vec(&rows.as_array().unwrap()[..2]).unwrap().len();
    let pages = session(
        &dir.0,
        &["--as", "p"],
        vec![
            ("claims", json!({"ids":ids,"include_text":true,"max_bytes":bound})),
            ("claims", json!({"ids":&ids[2..],"include_text":true,"max_bytes":4096})),
        ],
    );
    let page = |i: usize| &pages[i]["result"]["structuredContent"];
    assert_eq!(page(0)["next_index"], 2);
    assert_eq!(page(0)["items"].to_string().len(), bound);
    assert_eq!(page(1)["items"][0]["text"], "0");
    assert_eq!(page(1)["items"][4]["text"], 0);
    assert_eq!(page(1)["next_index"], Value::Null);
    assert_eq!(fs::read_to_string(path).unwrap(), data);
}

#[test]
fn ledger_pages_share_a_revision_and_refuse_stale_continuations() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-revision-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = deals::hash(b"x");
    let data = format!(
        "deposit p 100\noffer a p 10 sha256-{proof}\nprove a maker 78\noffer b p 10 sha256-{proof}\noffer c p 10 sha256-{proof}\n"
    );
    fs::write(&path, &data).unwrap();
    let queries = |revision: &str| {
        vec![
            ("claims", json!({"ids":["a"],"include_text":true,"revision":revision})),
            ("reads", json!({"ids":["a","a"],"max_bytes":5,"revision":revision})),
            ("balance", json!({"who":"p","revision":revision})),
            ("offers", json!({"revision":revision})),
            ("plan_work", json!({"who":"maker","cost":0,"scan":1,"revision":revision})),
            ("reuse_plan", json!({"who":"maker","revision":revision})),
            ("match_work", json!({"who":"maker","text":"x","limit":1,"revision":revision})),
            ("match_paid", json!({"who":"maker","source":"a","limit":1,"revision":revision})),
        ]
    };
    let payer = &["--as", "p"][..];
    let first = session(&dir.0, payer, queries("latest"));
    let rev = first[0]["result"]["structuredContent"]["revision"].as_str().unwrap();
    assert_eq!(rev.len(), 64);
    for r in &first {
        assert_eq!(r["result"]["structuredContent"]["revision"], rev);
    }
    assert_eq!(first[1]["result"]["structuredContent"]["next_index"], 1);
    assert_eq!(session(&dir.0, payer, queries(rev)), first);
    let cursor = &first[7]["result"]["structuredContent"]["next_cursor"];
    assert!(cursor.is_string());
    let next = ("match_paid", json!({"who":"maker","source":"a","limit":1,"cursor":cursor,"revision":rev}));
    let second = session(&dir.0, &[], vec![next.clone()]);
    assert_eq!(second[0]["result"]["structuredContent"]["revision"], rev);
    fs::write(&path, format!("{data}day\n")).unwrap();
    let mut calls = queries(rev);
    calls.extend([
        next,
        ("offers", json!({"revision":"latest"})),
        ("offers", json!({})),
        ("offers", json!({"revision":"bad"})),
        ("offers", json!({"revision":null})),
    ]);
    let changed = session(&dir.0, &[], calls);
    for r in &changed[..9] {
        let result = &r["result"];
        assert_eq!(result["isError"], true);
        assert!(result.get("structuredContent").is_none());
        assert!(result["content"][0]["text"].as_str().unwrap().starts_with("ledger_changed"));
    }
    let latest = &changed[9]["result"]["structuredContent"]["revision"];
    assert!(latest.is_string() && latest != rev);
    assert!(changed[10]["result"]["structuredContent"].get("revision").is_none());
    for r in &changed[11..] {
        assert_eq!(r["error"]["code"], -32602);
    }
}

#[test]
fn snapshot_pages_stay_on_the_original_delivery_state_until_refresh() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-retain-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let proof = deals::hash(b"x");
    let data = format!(
        "deposit p 100\noffer a p 10 sha256-{proof}\nprove a maker 78\noffer b p 10 sha256-{proof}\noffer c p 10 sha256-{proof}\n"
    );
    fs::write(&path, &data).unwrap();
    let start = ("reads", json!({"ids":["a","b"],"max_bytes":5,"revision":"snapshot"}));
    let r = session(&dir.0, &["--as", "p"], vec![start.clone()]);
    let initial = &r[0]["result"]["structuredContent"];
    assert_eq!(initial["next_index"], 1);
    let token = initial["revision"].as_str().unwrap();
    assert!(token.starts_with("snapshot-"));
    let claims = |rev: &str| ("claims", json!({"ids":["a","b"],"include_text":true,"revision":rev}));
    let r = session_after(
        &dir.0,
        &["--as", "p"],
        vec![
            claims(token),
            start,
            claims(token),
            ("reads", json!({"ids":["b"],"revision":token})),
            ("match_paid", json!({"source":"a","who":"maker","revision":token,"ids_only":true})),
            claims("latest"),
            claims(token),
            claims("snapshot"),
            claims("snapshot-bad"),
        ],
        |id| {
            if id == 1 {
                writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "reuse b maker a").unwrap();
            }
        },
    );
    for i in [0, 6] {
        let fail = &r[i]["result"];
        assert_eq!(fail["isError"], true);
        assert!(fail["content"][0]["text"].as_str().unwrap().starts_with("snapshot_expired"));
        assert!(fail.get("structuredContent").is_none());
    }
    let page = |i: usize| &r[i]["result"]["structuredContent"];
    assert_eq!(page(1), initial);
    assert_eq!(page(2)["revision"], token);
    assert_eq!(page(2)["items"][0]["text"], "x");
    assert_eq!(page(2)["items"][1]["phase"], "offered");
    assert_eq!(page(2)["items"][1]["text"], Value::Null);
    assert!(page(3)["items"][0]["error"].is_string());
    assert_eq!(page(4)["ids"], json!(["b", "c"]));
    assert_eq!(page(5)["items"][1]["phase"], "paid");
    assert_eq!(page(5)["items"][1]["text"], 0);
    assert_ne!(page(7)["revision"], token);
    assert_eq!(page(7)["items"], page(5)["items"]);
    assert_eq!(r[8]["error"]["code"], -32602);
}
