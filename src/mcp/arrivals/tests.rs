use super::*;

#[test]
fn retained_rank_shares_only_current_unpaid_orders_and_never_tickets() {
    let dir = std::env::temp_dir().join(format!("wtn-shared-retained-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let h = format!("sha256-{}", deals::hash(b"x"));
    let text = format!(
        "deposit p 5000\noffer src p 10 {h}\nprove src m 78\noffer a p 30 {h}\noffer b p 60 {h}\noffer c p 40 {h}\n"
    );
    std::fs::write(&path, &text).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut slots = [0, 1, 2].map(|i| Session { ready: true, slot: Some(i), ..Session::default() });
    let mut cache = RouterCache::default();
    let mut ask = |slots: &mut [Session], i: usize, name: &str, args: Value| {
        let request = json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":name,"arguments":args,"_meta":{"io.github.kimjooyoon/session":i}}});
        reply(&mut market, Some("m"), false, slots, &mut cache, request).unwrap()["result"].take()
    };
    let plan = |limit| json!({"candidates":["a","b","c"],"prepare":true,"retain":true,"unit_cost":1,"min_margin":1,"limit":limit});
    let first = ask(&mut slots, 0, "reuse_exact", plan(1))["structuredContent"].take();
    let second = ask(&mut slots, 1, "reuse_exact", plan(3))["structuredContent"].take();
    assert_eq!(second["ids"], json!(["b", "c", "a"]));
    let original = slots[0].retained.as_ref().unwrap();
    let peer = slots[1].retained.as_ref().unwrap();
    assert!(Rc::ptr_eq(&original.ids, &peer.ids));
    assert!(Rc::ptr_eq(&original.ranked, &peer.ranked));
    let old = original.ranked.clone();
    let pay = json!({"ticket":first["ticket"]});
    assert_eq!(ask(&mut slots, 1, "commit_exact", pay.clone())["isError"], true);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    assert_eq!(ask(&mut slots, 0, "commit_exact", pay)["structuredContent"]["status"], "paid");
    assert_eq!(slots[0].retained.as_ref().unwrap().paid, 1);
    assert_eq!(slots[1].retained.as_ref().unwrap().paid, 0);
    let resume = json!({"resume":second["resume"],"prepare":true,"unit_cost":1,"min_margin":1});
    let next = ask(&mut slots, 1, "reuse_exact", resume.clone())["structuredContent"].take();
    assert_eq!(next["ids"], json!(["c", "a"]));
    assert!(!Rc::ptr_eq(&old, &slots[1].retained.as_ref().unwrap().ranked));
    assert_eq!(ask(&mut slots, 0, "reuse_exact", resume)["structuredContent"]["ids"], next["ids"]);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), format!("{text}reuse b m src\n"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn retained_rank_keeps_the_last_position_and_rebuilds_after_cancellation() {
    let mut ledger = deals::Ledger::default();
    let proof = format!("sha256-{}", deals::hash(b"x"));
    for event in ["deposit p 1000000000", &format!("offer src p 10 {proof}"), "prove src m 78"] {
        ledger.add(0, event).unwrap();
    }
    let mut arrivals = Arrivals::default();
    for i in 0..1024 {
        let id = format!("j{i:04}");
        let amount = if i == 1023 { 999_000_000 } else { 20 };
        ledger.add(0, &format!("offer {id} p {amount} {proof}")).unwrap();
        let RetainedIds::Names(ids) = Rc::get_mut(&mut arrivals.ids).unwrap() else { unreachable!() };
        ids.push(id.into());
    }
    let names = arrivals
        .rank(&ledger, "one", "m")
        .map(|id| id.resolve(&mut lines::Name::default()).to_string())
        .collect::<Vec<_>>();
    assert_eq!(names.len(), 1024);
    assert_eq!(&names[..3], &["j1023", "j0000", "j0001"]);
    assert_eq!(std::mem::size_of_val(&*arrivals.ranked), 2048);
    arrivals.paid = 1023;
    assert_eq!(
        arrivals.rank(&ledger, "one", "m").next().unwrap().resolve(&mut lines::Name::default()).as_str(),
        "j1022"
    );
    ledger.add(0, "cancel j1023 p").unwrap();
    let mut ranked = arrivals.rank(&ledger, "two", "m");
    assert_eq!(ranked.next().unwrap().resolve(&mut lines::Name::default()).as_str(), "j0000");
    assert_eq!(ranked.count(), 1022);
}

#[test]
fn retained_numeric_storage_preserves_padding_and_lexical_ties() {
    for (first, step, ranks) in [
        ("0", 1, vec![0]),
        ("9", 1, vec![1, 13, 15]),
        ("00001", 2, vec![0, 7, 14, 21]),
        ("00001", 7, vec![0, 7, 14, 30]),
        ("098", 1, vec![1, 2, 7, 9999]),
        ("000", 1, vec![0, 1, 10, 100, 101, 999, 1000, 1001, 10000, 100000000, 999999999]),
        ("0", 1, (0..32768).collect()),
        ("999999999", 1, vec![0]),
        ("0", 1, vec![1, 9, 10, 11]),
        ("000000000", 1, vec![0, 4, 999999999]),
    ] {
        let mut expected = ranks
            .iter()
            .map(|&rank| {
                format!("고객-{:0width$}", first.parse::<i64>().unwrap() + rank as i64 * step, width = first.len())
            })
            .collect::<Vec<_>>();
        expected.sort();
        let ids = RetainedIds::numbers(first, step, ranks);
        assert!(!matches!(ids, RetainedIds::Names(_)));
        let mut buffer = lines::Name::default();
        let actual = (0..ids.len()).map(|i| ids.get("고객-", i).resolve(&mut buffer).to_string()).collect::<Vec<_>>();
        for (i, id) in expected.iter().enumerate() {
            let suffix = id.strip_prefix("고객-").unwrap();
            assert_eq!(ids.position(suffix), Some(i));
            assert_eq!(ids.position(&format!("0{suffix}")), None);
            assert_eq!(ids.position(&format!("+{suffix}")), None);
        }
        assert_eq!(actual, expected);
    }
}

#[test]
fn sparse_retained_positions_match_direct_scan_after_cancellation() {
    let mut ledger = deals::Ledger::default();
    let proof = format!("sha256-{}", deals::hash(b"x"));
    for line in ["deposit p 10000", &format!("offer src p 10 {proof}"), "prove src m 78"] {
        ledger.add(0, line).unwrap();
    }
    for (id, by) in [
        ("한001", ""),
        ("한003", " m"),
        ("한005", " n"),
        ("한007", ""),
        ("한0001", ""),
        ("한01", ""),
        ("한002", ""),
        ("다003", ""),
        ("한8191", ""),
    ] {
        ledger.add(0, &format!("offer {id} p 30{by} {proof}")).unwrap();
    }
    ledger.add(0, "cancel 한001 p").unwrap();
    let mut names: Vec<_> = (0..4096).map(|i| lines::name!("{:03}", 2 * i + 1)).collect();
    names.sort_unstable();
    let sets = [
        RetainedIds::Names(names),
        RetainedIds::numbers("001", 2, (0..4096).collect()),
        RetainedIds::numbers("0001", 2, (0..4096).collect()),
    ]
    .map(Rc::new);
    let read = |ledger: &deals::Ledger| {
        sets.each_ref().map(|ids| {
            let mut set = Arrivals { prefix: "한".into(), ids: ids.clone(), ..Default::default() };
            set.rank(ledger, "v", "m").map(|id| id.resolve(&mut lines::Name::default()).to_string()).collect::<Vec<_>>()
        })
    };
    assert!(ledger.proof_ids_below("m", 512).is_none());
    let direct = read(&ledger);
    assert_eq!(direct[0], ["한003", "한007", "한8191"]);
    assert_eq!(direct[1], direct[0]);
    assert_eq!(direct[2], ["한0001", "한8191"]);
    ledger.settle();
    assert!(ledger.proof_ids_below("m", 512).is_some());
    assert_eq!(read(&ledger), direct);
}

#[test]
fn retained_rank_skips_only_disjoint_edits_with_complete_history() {
    let mut ledger = deals::Ledger::default();
    let proof = |text| format!("sha256-{}", deals::hash(text));
    let x = proof(b"x");
    let y = proof(b"y");
    for line in [
        "deposit p 1000000",
        &format!("offer src p 10 {x}"),
        "prove src m 78",
        &format!("offer 한003 p 30 {x}"),
        &format!("offer 한005 p 50 {y}"),
        &format!("offer 한999 p 70 {x}"),
    ] {
        ledger.add(0, line).unwrap();
    }
    let mut set = Arrivals::watched(
        deals::PhaseIds::Numbers { prefix: "한".into(), first: "001".into(), step: 2, ranks: (0..4096).collect() },
        String::new(),
    );
    let read = |set: &mut Arrivals, l: &deals::Ledger, rev: &str| {
        set.rank(l, rev, "m").map(|id| id.resolve(&mut lines::Name::default()).to_string()).collect::<Vec<_>>()
    };
    assert_eq!(read(&mut set, &ledger, "a"), ["한999", "한003"]);
    let prior = set.ranked.clone();
    for id in ["한0003", "한004", "한8193", "한-03", "다003"] {
        ledger.add(0, &format!("offer {id} p 99 {x}")).unwrap();
        assert_eq!(read(&mut set, &ledger, id), ["한999", "한003"]);
        assert!(Rc::ptr_eq(&prior, &set.ranked));
    }
    ledger.add(0, &format!("offer src2 p 10 {y}")).unwrap();
    ledger.add(0, "prove src2 m 79").unwrap();
    assert_eq!(read(&mut set, &ledger, "b"), ["한999", "한005", "한003"]);
    ledger.add(0, "cancel 한999 p").unwrap();
    assert_eq!(read(&mut set, &ledger, "c"), ["한005", "한003"]);
    ledger.add(0, &format!("offer 한8191 p 100 {x}")).unwrap();
    for i in 0..256 {
        ledger.add(0, &format!("offer outside{i} p 10 {x}")).unwrap();
    }
    assert_eq!(read(&mut set, &ledger, "d"), ["한8191", "한005", "한003"]);
}

#[test]
fn retained_rank_matches_full_sort_and_preserves_deep_pages() {
    let mut ledger = deals::Ledger::default();
    let proof = format!("sha256-{}", deals::hash(b"x"));
    for line in ["deposit p 1000000000", &format!("offer src p 10 {proof}"), "prove src m 78"] {
        ledger.add(0, line).unwrap();
    }
    let mut set = Arrivals::watched(
        deals::PhaseIds::Numbers { prefix: "j".into(), first: "0000".into(), step: 1, ranks: (0..4097).collect() },
        String::new(),
    );
    let mut expected = Vec::new();
    for i in 0..4097usize {
        let value = match i {
            4096 => 800000000,
            511 | 512 => 255,
            513 => 254,
            514 => 256,
            _ => 10 + (i * 7919) % 97,
        };
        if i == 514 {
            ledger.add(0, "grant p 250").unwrap();
        }
        ledger.add(0, &format!("offer j{i:04} p {value} {proof}")).unwrap();
        let c = ledger.active_claim(&format!("j{i:04}")).unwrap();
        expected.push((std::cmp::Reverse(c.reward.split_fee().1.earned), std::cmp::Reverse(c.amount), i as u16));
    }
    expected.sort_unstable();
    let mut expected: Vec<_> = expected.into_iter().map(|x| x.2).collect();
    assert_eq!(set.rank(&ledger, "a", "m").count(), expected.len());
    assert_eq!(&*set.ranked, expected);
    ledger.add(0, "cancel j4096 p").unwrap();
    expected.remove(0);
    assert_eq!(set.rank(&ledger, "b", "m").count(), expected.len());
    assert_eq!(&*set.ranked, expected);
    for &i in &expected[..10] {
        ledger.add(0, &format!("reuse j{i:04} m src")).unwrap();
    }
    set.paid = 10;
    set.revision = "c".into();
    assert_eq!(set.rank(&ledger, "c", "m").count(), expected.len() - 10);
    assert_eq!(&*set.ranked, expected);
    assert_eq!(set.paid, 10);
}

#[test]
fn overlapping_slot_watches_match_independent_ranked_proofs() {
    let dir = std::env::temp_dir().join(format!("wtn-overlap-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let x = format!("sha256-{}", deals::hash(b"x"));
    let y = format!("sha256-{}", deals::hash(b"y"));
    let delta = format!(
        "offer j01 p 50 {x}\noffer j02 p 800 {x}\noffer j03 p 90 m {y}\noffer j05 p 120 n {x}\noffer j07 p 50 {y}\n"
    );
    let sets = [
        (json!({"prefix":"j","first":"01","gaps":"2 2 4"}), json!(["j01", "j03", "j05"])),
        (json!({"prefix":"j","first":"03","gaps":"2 2"}), json!(["j03", "j05", "j07"])),
        (json!(["j08", "j10"]), json!([])),
    ];
    let mut previous = None;
    for actor in ["m", "n"] {
        let base = format!(
            "deposit p 5000\noffer sx p 20 {x}\nprove sx {actor} 78\noffer sy p 20 {y}\nprove sy {actor} 79\noffer outside p 900 {x}\n"
        );
        std::fs::write(&path, &base).unwrap();
        let mut market = Market::connect(dir.to_str().unwrap());
        let mut cache = RouterCache::default();
        let mut slots =
            [0, 1, 2].map(|i| Session { slot: Some(i), ready: true, reset_watches: true, ..Session::default() });
        let mut calls = 0;
        let mut bytes = 0;
        let mut send = |i: usize, name: &str, args: Value| {
            let mut req = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args,"_meta":{"io.github.kimjooyoon/session":i,"io.github.kimjooyoon/structuredOnly":true}}});
            if name == "initialize" {
                req["method"] = json!(name);
                req["params"] = json!({"_meta":{"io.github.kimjooyoon/session":i}});
            }
            calls += 1;
            bytes += json_bytes(&req) + 1;
            let mut out = reply(&mut market, Some(actor), false, &mut slots, &mut cache, req).unwrap();
            bytes += json_bytes(&out) + 1;
            assert!(out["result"].is_object(), "{out}");
            out["result"].take()
        };
        if let Some(token) = previous {
            let stale = send(0, "reuse_exact", json!({"unit_cost":1,"min_margin":1,"prepare":true,"watch":token}));
            assert!(stale["content"][0]["text"].as_str().is_some_and(|s| s.starts_with("watch_expired")), "{stale}");
        }
        let watches = [0, 1, 2].map(|i| {
            send(i, "watch_phases", json!({"ids":sets[i].0,"counts_only":true}))["structuredContent"]["watch"].take()
        });
        previous = Some(watches[0].clone());
        std::fs::write(&path, format!("{base}{delta}")).unwrap();
        let alerts = send(0, "phase_alerts", json!({}));
        assert_eq!(alerts["structuredContent"]["pending"], json!([0, 1]), "{alerts}");
        let mut independent = Market::connect(dir.to_str().unwrap());
        for i in [1, 2, 0] {
            let mut args = json!({"unit_cost":1,"min_margin":1,"prepare":true,"limit":10,"watch":watches[i]});
            let mut actual = send(i, "reuse_exact", args.clone());
            let a = &mut actual["structuredContent"];
            assert!(a["watch"].is_string(), "{a}");
            args.as_object_mut().unwrap().remove("watch");
            args["candidates"] = sets[i].1.clone();
            let req =
                json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"reuse_exact","arguments":args}});
            let single = Session { ready: true, ..Session::default() };
            let expected =
                reply(&mut independent, Some(actor), false, &mut [single], &mut RouterCache::default(), req).unwrap();
            let b = &expected["result"]["structuredContent"];
            assert!(b["ids"].is_array(), "{expected}");
            for field in ["revision", "ids", "sources", "earned", "margin", "eligible"] {
                assert_eq!(a[field], b[field], "{field} {actor} {i} {a} {b}");
            }
            if i == 2 {
                assert_eq!(a["ids"], json!([]));
            } else {
                let (first, source) = if actor == "m" { ("j03", "sy") } else { ("j05", "sx") };
                assert_eq!(a["ids"], json!([first, if i == 0 { "j01" } else { "j07" }]));
                assert_eq!(a["sources"], json!([source, if i == 0 { "sx" } else { "sy" }]));
            }
            send(i, "initialize", json!({}));
            let expired =
                send(i, "reuse_exact", json!({"unit_cost":1,"min_margin":1,"prepare":true,"watch":a["watch"]}));
            assert!(
                expired["content"][0]["text"].as_str().is_some_and(|s| s.starts_with("watch_expired")),
                "{expired}"
            );
        }
        println!("actor={actor} calls={calls} bytes={bytes}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}
