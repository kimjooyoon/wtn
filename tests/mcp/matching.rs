use super::*;

#[test]
fn work_is_affordable_ranked_and_read_only() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-work-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    fs::write(&path, "deposit p 500\ndeposit a 44\noffer own a 20\ncancel own a\noffer high p 12 a\noffer exact p 11 a\noffer other p 50 b\noffer low p 6\noffer gone p 40\ncancel gone p\n").unwrap();
    let want = |id, reward| ("want", json!({"id":id,"reward":reward,"rules":"starts hello"}));
    let r = session(&dir.0, &["--as", "p"], vec![want("check1", 20), want("check2", 9)]);
    assert!(r.iter().all(|x| x["result"]["structuredContent"].is_object()), "{r:?}");
    let before = fs::read(&path).unwrap();
    let query = ("work", json!({"who":"a"}));
    let r = session(
        &dir.0,
        &[],
        vec![
            query.clone(),
            ("work", json!({"who":"a","limit":1})),
            ("work", json!({"who":"p"})),
            ("work", json!({"who":"poor"})),
            ("work", json!({"who":"a","limit":0})),
            ("work", json!({"who":"a","limit":51})),
        ],
    );
    let page = |i: usize| &r[i]["result"]["structuredContent"];
    let ids = |i| page(i)["items"].as_array().unwrap().iter().map(|v| v["id"].as_str().unwrap()).collect::<Vec<_>>();
    assert_eq!(ids(0), ["check1", "exact", "check2", "low"]);
    assert_eq!(ids(1), ["check1"]);
    assert!(ids(2).is_empty());
    assert_eq!(ids(3), ["check1", "check2"]);
    assert_eq!(page(0)["more"], false);
    assert_eq!(page(1)["more"], true);
    assert_eq!(page(0)["rules"].as_object().unwrap().len(), 1);
    let rows = &page(0)["items"];
    assert_eq!(page(0)["rules"][rows[0]["proof"].as_str().unwrap()], "starts hello");
    assert_eq!(rows[0]["bond"], 0);
    assert_eq!(rows[1]["bond"], 44);
    assert_eq!(rows[1]["assigned"], true);
    assert_eq!(rows[1]["net"], 10);
    for reply in &r[4..] {
        assert_eq!(reply["error"]["code"], -32602);
    }
    assert_eq!(before, fs::read(&path).unwrap());
    let preview = |id, who, text| ("preview", json!({"id":id,"who":who,"text":text}));
    let yes = preview("check1", "poor", "hello");
    let r = session(
        &dir.0,
        &[],
        vec![
            yes.clone(),
            preview("check1", "poor", "bye"),
            preview("check1", "p", "hello"),
            preview("exact", "a", "hello"),
            preview("other", "a", "hello"),
        ],
    );
    assert_eq!(r[0]["result"]["structuredContent"]["matches"], true);
    assert_eq!(r[1]["result"]["structuredContent"]["matches"], false);
    assert!(r[2..].iter().all(|v| v["result"]["isError"] == true));
    assert_eq!(before, fs::read(&path).unwrap());
    let r = session(&dir.0, &["--as", "poor"], vec![("give", json!({"id":"check1","text":"hello"})), query, yes]);
    assert_eq!(r[2]["result"]["isError"], true);
    assert_eq!(r[1]["result"]["structuredContent"]["items"][0]["id"], "exact");
}

#[test]
fn draft_market_scan_pages_past_misses_and_estimates_real_settlement() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-match-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let text = "공개 보고서";
    let yes = format!("sha256-{}", deals::hash(text.as_bytes()));
    let no = format!("sha256-{}", deals::hash(b"other"));
    let mut initial = "deposit p 100000\ndeposit maker 100\ngrant m 8\ndeposit m 20\ngrant f 30\n".to_string();
    initial += &format!("offer own maker 90 {yes}\noffer other p 80 rival {yes}\noffer bond p 60 maker\n");
    for i in 0..255 {
        initial += &format!("offer miss{i} p 50 {no}\n");
    }
    initial += &format!("offer free f 30 maker {yes}\noffer mixed m 21 {yes}\noffer fixed p 11 maker {yes}\n");
    fs::write(&path, &initial).unwrap();
    let run = |calls| session(&dir.0, &[], calls);
    let query = |limit, min| ("match_work", json!({"who":"maker","text":text,"limit":limit,"min_earned":min}));
    let first = run(vec![
        query(10, 0),
        query(0, 0),
        query(1, -1),
        query(1, 1000000001),
        ("match_work", json!({"who":"maker","text":"x".repeat(4097)})),
    ]);
    let page = &first[0]["result"]["structuredContent"];
    assert_eq!(page["scanned"], 256);
    assert_eq!(page["items"], json!([]));
    assert!(page["next_cursor"].is_string() && page.get("revision").is_none());
    let linked = reward_path::linked_draft(&dir.0, query(10, 0).1);
    assert!(first[1..4].iter().all(|r| r["error"]["code"] == -32602));
    assert_eq!(first[4]["result"]["isError"], true);
    let next = |cursor: &Value, limit, min| {
        let mut q = query(limit, min);
        q.1["cursor"] = cursor.clone();
        q
    };
    let after = |limit, min| next(&page["next_cursor"], limit, min);
    let r = run(vec![after(1, 0), after(10, 0), after(10, 11), after(10, 14)]);
    let get = |i: usize| &r[i]["result"]["structuredContent"];
    assert_eq!(get(0)["items"][0]["id"], "free");
    assert_eq!(get(0)["earned"], 0);
    let rest = run(vec![next(&get(0)["next_cursor"], 10, 0)]);
    assert_eq!(rest[0]["result"]["structuredContent"]["items"][0]["id"], "mixed");
    assert_eq!(get(1)["items"].as_array().unwrap().len(), 3);
    assert_eq!(linked["items"], get(1)["items"]);
    assert!(get(1)["next_cursor"].is_null());
    assert_eq!(get(1)["net"], 57);
    assert_eq!(get(1)["earned"], 23);
    assert_eq!(get(2)["items"].as_array().unwrap().len(), 1);
    assert_eq!(get(2)["items"][0]["id"], "mixed");
    assert_eq!(get(2)["earned"], 13);
    assert_eq!(get(3)["items"], json!([]));
    assert_eq!(fs::read_to_string(&path).unwrap(), initial);
    let paid = session(
        &dir.0,
        &["--as", "maker"],
        vec![
            ("give_many", json!({"ids":["free","mixed","fixed"],"text":text})),
            ("balances", json!({"people":["maker"]})),
            after(10, 0),
        ],
    );
    for field in ["gross", "fee", "net"] {
        assert_eq!(paid[0]["result"]["structuredContent"][field], get(1)[field]);
    }
    assert_eq!(paid[1]["result"]["structuredContent"]["accounts"]["maker"], json!({"free":34,"earned":33}));
    assert_eq!(paid[2]["result"]["structuredContent"]["items"], json!([]));
}

#[test]
fn wrapped_matches_preserve_exact_bytes_and_original_indices() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-wrap-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let prefix = "시작 한";
    let suffix = "서 끝";
    let full = format!("{prefix}글 보고{suffix}");
    let rule = "has 한글 보고서".as_bytes();
    fs::write(
        &path,
        format!(
            "deposit p 1000\ncheck {}\noffer a p 80 check-{}\noffer b p 70 maker sha256-{}\n",
            lines::to_hex(rule),
            deals::hash(rule),
            deals::hash(full.as_bytes())
        ),
    )
    .unwrap();
    let query = |text: Value| ("match_work", json!({"who":"maker","text":text,"revision":"latest"}));
    let mut wrapped = json!({"wrap":[prefix,suffix],"texts":["no","no","글 보고","글 보고"]});
    let mut calls = vec![
        query(json!([format!("{prefix}no{suffix}"), format!("{prefix}no{suffix}"), full, full])),
        query(wrapped.clone()),
        query(json!({"wrap":["a".repeat(4092),"!"],"texts":["한"]})),
        query(json!({"wrap":["a".repeat(4092),"!"],"texts":["한","한","한!"]})),
    ];
    for value in [json!([""]), json!(null), json!(["", 2]), json!(["", "", ""])] {
        wrapped["wrap"] = value;
        calls.push(query(wrapped.clone()));
    }
    calls.push(query(json!({"wrap":["",""],"texts":["x"],"extra":1})));
    calls.push(query(json!({"wrap":["",""],"texts":[]})));
    calls.push(query(json!({"texts":["x"]})));
    let replies = session(&dir.0, &[], calls);
    let page = &replies[1]["result"]["structuredContent"];
    assert_eq!(page, &replies[0]["result"]["structuredContent"]);
    assert_eq!(page["items"].as_array().unwrap().len(), 2);
    assert!(page["items"].as_array().unwrap().iter().all(|item| item["text_index"] == 2));
    assert!(!page.to_string().contains(prefix));
    assert_eq!(replies[2]["result"]["structuredContent"]["scanned"], 2);
    assert!(replies[3]["result"]["content"][0]["text"].as_str().unwrap().contains("text.texts[2]"));
    assert!(replies[4..].iter().all(|r| r["error"]["code"] == -32602));
}

#[test]
fn match_variants_keep_first_text_once_and_resume_before_unchecked_rules() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-variants-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let mut data = String::from("deposit p 1000\n");
    for (id, price, rule) in [("a", 80, "has miss"), ("b", 70, "has skip"), ("c", 60, "has 한"), ("d", 50, "has 한")]
    {
        if id != "d" {
            data += &format!("check {}\n", lines::to_hex(rule.as_bytes()));
        }
        data += &format!("offer {id} p {price} maker check-{}\n", deals::hash(rule.as_bytes()));
    }
    data += &format!("offer e p 40 sha256-{}\n", deals::hash(b"same"));
    fs::write(&path, &data).unwrap();
    let mut texts: Vec<_> = (0..128).map(|i| format!("no{i}")).collect();
    texts[3] = "same".into();
    texts[127] = "same".into();
    texts[5] = "한글".into();
    texts[6] = "한".into();
    let request = |text: Value| ("match_work", json!({"who":"maker","text":text,"revision":"latest"}));
    let run = |calls| session(&dir.0, &[], calls);
    let mut bad = json!(texts);
    bad[127] = json!("한".repeat(1366));
    let first = run(vec![
        request(json!(texts)),
        request(json!([])),
        request(json!(vec!["x"; 129])),
        request(json!(["x", ""])),
        request(json!(["x", null])),
        request(bad),
    ]);
    let page = &first[0]["result"]["structuredContent"];
    assert_eq!(page["scanned"], 2);
    assert_eq!(page["items"], json!([]));
    assert!(page["next_cursor"].is_string());
    assert!(first[1..5].iter().all(|r| r["error"]["code"] == -32602));
    assert!(first[5]["result"]["content"][0]["text"].as_str().unwrap().contains("text[127]"));
    let mut duplicates = json!(vec!["no"; 128]);
    duplicates[101] = json!("한");
    duplicates[127] = json!("한");
    let dup = run(vec![request(duplicates)]);
    let all = &dup[0]["result"]["structuredContent"];
    assert_eq!(all["scanned"], 5);
    assert_eq!(all["items"][0]["text_index"], 101);
    assert!(all["next_cursor"].is_null());
    let mut next = request(json!(texts));
    next.1["cursor"] = page["next_cursor"].clone();
    next.1["revision"] = page["revision"].clone();
    let rows = run(vec![next, request(json!("한글")), request(json!("same"))]);
    let page = |i: usize| &rows[i]["result"]["structuredContent"];
    assert_eq!(page(0)["scanned"], 3);
    assert!(page(0)["next_cursor"].is_null());
    assert_eq!(page(0)["gross"], 150);
    assert_eq!(page(0)["items"].as_array().unwrap().len(), 3);
    for (j, (r, k, index)) in [(1, 0, 5), (1, 1, 5), (2, 0, 3)].into_iter().enumerate() {
        let mut expected = page(r)["items"][k].clone();
        expected["text_index"] = json!(index);
        assert_eq!(page(0)["items"][j], expected);
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), data);
}
