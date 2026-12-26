use super::*;

#[test]
fn earnings_batches_preserve_input_order_costs_and_one_revision() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-batch-earnings-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let hash = deals::hash(b"x");
    let data = format!(
        "deposit p 1000\noffer j01 p 20 sha256-{hash}\nprove j01 m 78\noffer j02 p 30 sha256-{hash}\nprove j02 rival 78\noffer j03 p 5\n"
    );
    fs::write(&path, &data).unwrap();
    let cost = json!([{"count":2,"cost":7},{"count":2,"cost":19}]);
    let call = |ids: Value, cost: Value, summary: bool| {
        ("earnings", json!({"who":"m","ids":ids,"cost":cost,"revision":"latest","summary":summary}))
    };
    let mut calls = vec![
        call(json!("j03 j02"), json!(7), true),
        call(json!("j01 j04"), json!(19), true),
        call(json!(["j03", "j02", "j01", "j04"]), cost.clone(), true),
        call(json!("j03 j02 j01 j04"), cost.clone(), true),
        call(json!({"prefix":"j","suffixes":"03 02 01 04"}), cost.clone(), true),
        call(json!({"prefix":"j","first":"01","count":4}), cost.clone(), false),
        call(json!("j01 j02 j03 j01"), cost.clone(), false),
        call(json!("j01 j02 j03"), cost.clone(), true),
        call(json!("j01 j02 j03 j04 j05"), cost.clone(), false),
    ];
    for invalid in [
        json!([]),
        json!([{"count":0,"cost":1}]),
        json!([{"count":1,"cost":-1}]),
        json!([{"count":1,"cost":0,"x":1}]),
        json!(vec![json!({"count":1,"cost":0}); 257]),
    ] {
        calls.push(call(json!("j01"), invalid, true));
    }
    let r = session(&dir.0, &[], calls);
    let answer = |i: usize| &r[i]["result"]["structuredContent"];
    let unpack = |i: usize, j: usize| {
        let mut full = json!({});
        let row = answer(i)["rows"][j].as_array().unwrap();
        let columns = answer(i)["columns"].as_array().unwrap();
        assert_eq!(columns.len(), row.len());
        for (key, value) in columns.iter().zip(row) {
            full[key.as_str().unwrap()] = value.clone();
        }
        for key in ["who", "day", "revision"] {
            full[key] = answer(i)[key].clone();
        }
        full
    };
    for i in 2..=4 {
        assert_eq!(answer(i)["rows"].as_array().unwrap().len(), 2);
        for j in 0..2 {
            assert_eq!(&unpack(i, j), answer(j));
        }
    }
    assert_eq!(unpack(5, 0)["legend"], json!({"A":"paid","B":"other_maker"}));
    assert_eq!(unpack(5, 1)["legend"], json!({"A":"offered","B":"missing"}));
    assert_eq!(unpack(5, 1)["margin"], -19);
    for reply in &r[6..9] {
        assert_eq!(reply["result"]["isError"], true);
    }
    for reply in &r[9..] {
        assert_eq!(reply["error"]["code"], -32602);
    }
    assert_eq!(fs::read_to_string(path).unwrap(), data);
}

#[test]
fn earnings_partitions_follow_edits_boundaries_new_costs_and_replacements() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-range-parts-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let base = "deposit p 100000\ndeposit m 1000\n";
    fs::write(&path, base).unwrap();
    let range = json!({"prefix":"거래","first":"099","count":512,"step":2,"grow":true});
    let ids = (99..1123).step_by(2).map(|n| format!("거래{n:03}")).collect::<Vec<_>>().join(" ");
    let mut calls = Vec::new();
    for i in 0..10 {
        let split = if i < 5 { 128 } else { 129 };
        let who = if i == 7 { "other" } else { "m" };
        let costs = json!([{"count":split,"cost":i},{"count":512-split,"cost":10-i}]);
        for input in [range.clone(), json!(ids)] {
            calls.push(("earnings", json!({"who":who,"ids":input,"cost":costs,"summary":true,"revision":"latest"})));
        }
    }
    let replies = session_after(&dir.0, &[], calls, |i| {
        if i == 17 {
            fs::write(&path, format!("{base}offer 거래099 p 20\n")).unwrap();
            return;
        }
        let mut f = fs::OpenOptions::new().append(true).open(&path).unwrap();
        match i {
            1 => writeln!(
                f,
                "offer 거래353 p 20\nclaim 거래353 m\noffer 거래355 p 10\nclaim 거래355 m\noffer 거래354 p 25"
            )
            .unwrap(),
            3 => writeln!(f, "accept 거래353 p\naccept 거래355 p\noffer 거래1121 p 11 other").unwrap(),
            5 => writeln!(f, "day").unwrap(),
            11 => {
                for j in (401..531).step_by(2) {
                    writeln!(f, "offer 거래{j} p 8").unwrap();
                }
            }
            _ => {}
        }
    });
    let page = |i: usize| &replies[2 * i]["result"]["structuredContent"];
    for i in 0..10 {
        assert!(page(i).is_object(), "{:?}", replies[2 * i]);
        assert_eq!(page(i), &replies[2 * i + 1]["result"]["structuredContent"]);
    }
    assert_eq!(page(2)["rows"][0][8]["paid"], 1);
    assert_eq!(page(2)["rows"][1][8]["paid"], 1);
    assert_eq!(page(3)["day"], 1);
    assert_eq!(page(5)["rows"][0][8]["paid"], 2);
    assert_eq!(page(9)["rows"][0][8]["offered"], 1);
}

#[test]
fn earnings_count_a_full_range_and_remove_the_last_empty_bucket() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-count-limit-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    fs::write(&path, "deposit p 100\n").unwrap();
    let ids = json!({"prefix":"j","first":"00000","count":32768});
    let cost = json!([{"count":1,"cost":0},{"count":32767,"cost":1}]);
    let calls = [json!(0), cost.clone(), cost, json!(0)]
        .into_iter()
        .map(|cost| ("earnings", json!({"who":"m","ids":ids,"cost":cost,"summary":true,"revision":"latest"})))
        .collect();
    let replies = session_after(&dir.0, &[], calls, |i| {
        if i == 1 {
            let mut f = fs::OpenOptions::new().append(true).open(&path).unwrap();
            writeln!(f, "offer j00000 p 10\noffer j32767 p 12").unwrap();
        }
    });
    let row = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(row(0)["counts"], json!({"missing":32768}));
    assert_eq!(row(1)["rows"][0][8], json!({"missing":1}));
    assert_eq!(row(2)["rows"][0][8], json!({"offered":1}));
    assert_eq!(row(2)["rows"][1][8], json!({"missing":32766,"offered":1}));
    assert_eq!(row(3)["counts"], json!({"missing":32766,"offered":2}));
}

#[test]
fn earnings_split_and_merge_reconcile_changed_jobs_with_fresh_reads() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-reshuffle-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let mut data = String::from("deposit p 100000\ndeposit m 100000\n");
    let ids: Vec<_> = (0..512).map(|i| format!("주문{:03}", 99 + 3 * i)).collect();
    for (i, id) in ids.iter().enumerate() {
        if i % 5 == 0 {
            continue;
        }
        data += &format!("offer {id} p {}\n", 10 + i % 13);
        if i % 5 == 1 {
            data += &format!("claim {id} m\naccept {id} p\n");
        }
    }
    fs::write(&path, &data).unwrap();
    let range = json!({"prefix":"주문","first":"099","count":512,"step":3,"grow":true});
    let text = json!(ids.join(" "));
    let mut calls = Vec::new();
    for sizes in [&[512][..], &[1, 510, 1], &[300, 1, 1, 1, 209], &[1, 1, 1, 509], &[256, 256], &[255, 257], &[512]] {
        let cost: Vec<_> = sizes.iter().enumerate().map(|(i, count)| json!({"count":count,"cost":i+3})).collect();
        for input in [&range, &text] {
            calls.push(("earnings", json!({"who":"m","ids":input,"summary":true,"cost":cost,"revision":"latest"})));
        }
    }
    let replies = session_after(&dir.0, &[], calls, |i| {
        if i == 3 || i == 9 {
            let id = &ids[if i == 3 { 302 } else { 255 }];
            let mut f = fs::OpenOptions::new().append(true).open(&path).unwrap();
            if i == 9 {
                writeln!(f, "offer {id} p 18").unwrap();
            }
            writeln!(f, "claim {id} m\naccept {id} p").unwrap();
        }
    });
    for pair in replies.as_chunks::<2>().0 {
        let result = &pair[0]["result"]["structuredContent"];
        assert!(result["rows"].is_array(), "{:?}", pair[0]);
        assert_eq!(result, &pair[1]["result"]["structuredContent"]);
    }
}
