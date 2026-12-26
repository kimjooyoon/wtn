use super::*;

#[test]
fn range_tickets_bind_reviewed_order_and_keep_repricing_local() {
    let dir = std::env::temp_dir().join(format!("wtn-range-review-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let h = format!("sha256-{}", deals::hash(b"x"));
    let mut text = format!("deposit p 50000\noffer src p 10 {h}\nprove src m 78\n");
    let mut expected = String::new();
    for i in 0..512 {
        text.push_str(&format!("offer j{i:04} p 20 {h}\n"));
        expected.push_str(&format!("reuse j{i:04} m src\n"));
    }
    std::fs::write(&path, &text).unwrap();
    let mut m = Market::connect(dir.to_str().unwrap());
    let mut sessions: [Session; 2] =
        std::array::from_fn(|i| Session { ready: true, slot: Some(i as u8), ..Session::default() });
    let mut ask = |sessions: &mut [Session], slot: usize, name: &str, args: Value| {
        let request = json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":name,"arguments":args,"_meta":{"io.github.kimjooyoon/session":slot}}});
        reply(&mut m, Some("m"), false, sessions, &mut RouterCache::default(), request).unwrap()["result"].take()
    };
    let mut args = json!({"prepare":true,"range_ids":true,"unit_cost":2,"min_margin":1,"limit":512});
    let a = ask(&mut sessions, 0, "reuse_exact", args.clone());
    let b = ask(&mut sessions, 1, "reuse_exact", args.clone());
    assert_ne!(a["structuredContent"]["ticket"], b["structuredContent"]["ticket"]);
    let batch = sessions[0].pending.as_ref().unwrap();
    let peer = sessions[1].pending.as_ref().unwrap();
    assert!(Rc::ptr_eq(&batch.events, &peer.events));
    assert!(Rc::ptr_eq(batch.summary.as_ref().unwrap(), peer.summary.as_ref().unwrap()));
    assert_eq!(batch.events.text.capacity(), 0);
    assert_eq!(batch.events.materialize(batch.end, "m").unwrap(), expected);
    assert!(batch.events.materialize(batch.end, "x").is_err());
    assert!(batch.events.materialize(batch.end - 1, "m").is_err());
    args["min_margin"] = json!(99999);
    let declined = ask(&mut sessions, 1, "reuse_exact", args);
    assert_eq!(declined["structuredContent"]["eligible"], false);
    assert!(sessions[1].pending.is_none());
    let batch = sessions[0].pending.as_mut().unwrap();
    let events = Rc::get_mut(&mut batch.events).unwrap();
    events.range.as_mut().unwrap().ids["first"] = json!("0001");
    let err = ask(&mut sessions, 0, "commit_exact", json!({"ticket":a["structuredContent"]["ticket"]}));
    assert_eq!(err["isError"], true);
    assert_eq!(std::fs::read_to_string(path).unwrap(), text);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn shared_summary_keeps_ticket_terms_and_revision_local() {
    let dir = std::env::temp_dir().join(format!("wtn-shared-summary-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let h = format!("sha256-{}", deals::hash(b"x"));
    let text = format!("deposit p 5000\noffer src p 10 {h}\nprove src m 78\noffer a p 30 {h}\n");
    std::fs::write(&path, &text).unwrap();
    let mut m = Market::connect(dir.to_str().unwrap());
    let mut sessions: [Session; 3] =
        std::array::from_fn(|i| Session { ready: true, slot: Some(i as u8), ..Session::default() });
    let mut ask = |sessions: &mut [Session], i: usize, args: Value| {
        let request = json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":"reuse_exact","arguments":args,"_meta":{"io.github.kimjooyoon/session":i}}});
        let mut response = reply(&mut m, Some("m"), false, sessions, &mut RouterCache::default(), request).unwrap();
        response["result"].take()
    };
    let args = json!({"prepare":true,"summary":true,"unit_cost":1,"min_margin":1});
    let a = ask(&mut sessions, 0, args.clone());
    let b = ask(&mut sessions, 1, args.clone());
    assert_ne!(a["structuredContent"]["ticket"], b["structuredContent"]["ticket"]);
    let first = sessions[0].pending.as_ref().unwrap();
    let second = sessions[1].pending.as_ref().unwrap();
    assert!(Rc::ptr_eq(&first.events, &second.events));
    assert!(Rc::ptr_eq(first.summary.as_ref().unwrap(), second.summary.as_ref().unwrap()));
    let mut larger = args.clone();
    larger["limit"] = json!(256);
    let same = ask(&mut sessions, 1, larger);
    assert_eq!(same, b);
    assert!(Rc::ptr_eq(
        sessions[0].pending.as_ref().unwrap().summary.as_ref().unwrap(),
        sessions[1].pending.as_ref().unwrap().summary.as_ref().unwrap()
    ));
    let mut other = args.clone();
    other["unit_cost"] = json!(2);
    let c = ask(&mut sessions, 2, other);
    assert_eq!(c["structuredContent"]["margin"], 26);
    let third = sessions[2].pending.as_ref().unwrap();
    assert!(Rc::ptr_eq(&sessions[0].pending.as_ref().unwrap().events, &third.events));
    assert_eq!(third.cost, 2);
    let mut repriced = args.clone();
    repriced["min_margin"] = json!(28);
    let rejected = ask(&mut sessions, 2, repriced.clone());
    assert_eq!(rejected["structuredContent"]["eligible"], false);
    assert!(rejected["structuredContent"].get("ticket").is_none());
    assert!(sessions[2].pending.is_none());
    repriced["min_margin"] = json!(27);
    let accepted = ask(&mut sessions, 2, repriced);
    assert_eq!(accepted["structuredContent"]["margin"], 27);
    assert_ne!(accepted["structuredContent"]["ticket"], a["structuredContent"]["ticket"]);
    assert!(Rc::ptr_eq(
        sessions[0].pending.as_ref().unwrap().summary.as_ref().unwrap(),
        sessions[2].pending.as_ref().unwrap().summary.as_ref().unwrap()
    ));
    let mut file = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
    writeln!(file, "offer b p 20 {h}").unwrap();
    let fresh = ask(&mut sessions, 1, args.clone());
    assert_eq!(fresh["structuredContent"]["count"], 2);
    assert_eq!(fresh["structuredContent"]["margin"], 45);
    assert!(!Rc::ptr_eq(&sessions[0].pending.as_ref().unwrap().events, &sessions[1].pending.as_ref().unwrap().events));
    let mut stale = args.clone();
    stale["if_revision"] = a["structuredContent"]["revision"].clone();
    assert_eq!(ask(&mut sessions, 0, stale)["isError"], true);
    assert!(sessions[0].pending.is_none());
    let mut full = args.clone();
    full["limit"] = json!(2);
    ask(&mut sessions, 0, full.clone());
    full["unit_cost"] = json!(18);
    let changed = ask(&mut sessions, 2, full.clone());
    assert_eq!(changed["structuredContent"]["margin"], 11);
    assert_eq!(sessions[2].pending.as_ref().unwrap().cost, 36);
    assert!(Rc::ptr_eq(
        sessions[0].pending.as_ref().unwrap().summary.as_ref().unwrap(),
        sessions[2].pending.as_ref().unwrap().summary.as_ref().unwrap()
    ));
    full["unit_cost"] = json!(19);
    let cut = ask(&mut sessions, 2, full);
    assert_eq!(cut["structuredContent"]["count"], 1);
    assert_eq!(cut["structuredContent"]["margin"], 9);
    let mut scoped = args;
    scoped["candidates"] = json!(["a"]);
    let scoped = ask(&mut sessions, 0, scoped);
    assert_eq!(scoped["structuredContent"]["count"], 1);
    assert!(sessions[0].pending.as_ref().unwrap().summary.is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn shared_summary_declined_previews_never_authorize_a_payment() {
    let dir = std::env::temp_dir().join(format!("wtn-declined-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let h = format!("sha256-{}", deals::hash(b"x"));
    std::fs::write(&path, format!("deposit p 5000\noffer src p 10 {h}\nprove src m 78\n")).unwrap();
    let mut m = Market::connect(dir.to_str().unwrap());
    let mut sessions: [Session; 2] =
        std::array::from_fn(|i| Session { ready: true, slot: Some(i as u8), ..Session::default() });
    let mut ask = |sessions: &mut [Session], slot: usize, unit: u64, minimum: u64| {
        let args = json!({"prepare":true,"summary":true,"limit":1,"unit_cost":unit,"min_margin":minimum});
        let request = json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":"reuse_exact","arguments":args,"_meta":{"io.github.kimjooyoon/session":slot}}});
        reply(&mut m, Some("m"), false, sessions, &mut RouterCache::default(), request).unwrap()["result"]["structuredContent"].take()
    };
    let empty = ask(&mut sessions, 0, 0, 1);
    let zero = ask(&mut sessions, 1, 0, 0);
    assert_eq!(zero, empty);
    assert_eq!(zero["eligible"], false);
    assert!(Rc::ptr_eq(sessions[0].declined.as_ref().unwrap(), sessions[1].declined.as_ref().unwrap()));
    let mut file = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
    writeln!(file, "offer a p 30 {h}").unwrap();
    let low = ask(&mut sessions, 0, 0, 29);
    assert_eq!(low["margin"], 28);
    let lower = ask(&mut sessions, 1, 9, 20);
    assert_eq!(lower["margin"], 19);
    assert!(lower.get("ticket").is_none());
    assert!(sessions.iter().all(|s| s.pending.is_none()));
    assert!(Rc::ptr_eq(sessions[0].declined.as_ref().unwrap(), sessions[1].declined.as_ref().unwrap()));
    let hit = ask(&mut sessions, 1, 9, 19);
    assert!(hit["ticket"].is_string());
    assert!(sessions[1].declined.is_none());
    let events = Rc::downgrade(&sessions[1].pending.as_ref().unwrap().events);
    assert_eq!(ask(&mut sessions, 1, 9, 20)["eligible"], false);
    assert!(events.upgrade().is_none());
    assert!(sessions[1].pending.is_none());
    writeln!(file, "offer b p 50 {h}").unwrap();
    let fresh = ask(&mut sessions, 0, 0, 29);
    assert_eq!(fresh["eligible"], true);
    assert_ne!(fresh["revision"], low["revision"]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn shared_summary_limit_changes_require_a_proven_end_of_scan() {
    let mut summary = BatchSummary {
        totals: BatchTotals {
            count: 2,
            scanned: 5,
            gross: 50,
            fee: 3,
            earned: 47,
            event_bytes: Some(28),
            next_event_bytes: None,
        },
        revision: "r".into(),
        limit: 4,
        budget: Some(100),
        policy: None,
        unit: 0,
        minimum: 0,
        last_reward: 19,
    };
    assert!(summary.covers(3, Some(100)));
    assert!(summary.covers(512, Some(100)));
    assert!(!summary.covers(2, Some(100)));
    assert!(!summary.covers(1, Some(100)));
    assert!(!summary.covers(4, None));
    assert!(!summary.covers(4, Some(101)));
    summary.totals.next_event_bytes = Some(80);
    assert!(!summary.covers(512, Some(100)));
    summary.totals.next_event_bytes = None;
    summary.policy = Some(("policy".into(), 0));
    assert!(!summary.covers(512, Some(100)));
    summary.policy = None;
    summary.limit = 2;
    assert!(!summary.covers(512, Some(100)));
    assert!(summary.covers(2, Some(100)));
}

#[test]
fn shared_summary_shorter_tickets_match_fresh_selection_and_hash_only_their_events() {
    let dir = std::env::temp_dir().join(format!("wtn-shorter-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let h = format!("sha256-{}", deals::hash(b"x"));
    let mut text = format!("deposit p 500000\ndeposit m 50000\noffer src p 10 {h}\nprove src m 78\n");
    for i in 0..1400 {
        let payer = if i % 41 == 0 { "m" } else { "p" };
        text.push_str(&format!("offer j{i:04} {payer} {} {h}\n", 80 - i / 100));
    }
    std::fs::write(&path, &text).unwrap();
    let mut m = Market::connect(dir.to_str().unwrap());
    let mut sessions: [Session; 2] =
        std::array::from_fn(|i| Session { ready: true, slot: Some(i as u8), ..Session::default() });
    let mut ask = |sessions: &mut [Session], slot: usize, limit: usize| {
        let args = json!({"prepare":true,"summary":true,"limit":limit,"unit_cost":slot+1,"min_margin":1,"max_event_bytes":1048576});
        let request = json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":"reuse_exact","arguments":args,"_meta":{"io.github.kimjooyoon/session":slot}}});
        reply(&mut m, Some("m"), false, sessions, &mut RouterCache::default(), request).unwrap()["result"]["structuredContent"].take()
    };
    let long = ask(&mut sessions, 0, 1300);
    assert_eq!(long["count"], 1300);
    for limit in [1, 39, 40, 41, 96, 97, 98, 512, 862, 863, 1100, 1299] {
        let short = ask(&mut sessions, 1, limit);
        let first = sessions[0].pending.as_ref().unwrap();
        let second = sessions[1].pending.as_ref().unwrap();
        assert!(Rc::ptr_eq(&first.events, &second.events));
        assert!(second.end < first.end);
        assert_eq!(second.events.text[..second.end].lines().count(), limit);
        assert_eq!(second.events.digest(second.end), deals::hash(&second.events.text.as_bytes()[..second.end]));
        let mut clean = [Session::default(), Session { ready: true, slot: Some(1), ..Session::default() }];
        assert_eq!(short, ask(&mut clean, 1, limit));
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn shared_summary_rising_limits_approve_only_the_requested_events() {
    let dir = std::env::temp_dir().join(format!("wtn-rising-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let h = format!("sha256-{}", deals::hash(b"x"));
    let mut text = format!("deposit p 500000\noffer src p 10 {h}\nprove src m 78\n");
    for i in 0..1100 {
        text.push_str(&format!("offer j{i:04} p 30 {h}\n"));
    }
    std::fs::write(&path, &text).unwrap();
    let mut m = Market::connect(dir.to_str().unwrap());
    let mut sessions: [Session; 6] = std::array::from_fn(|i| Session { slot: Some(i as u8), ..Session::default() });
    for (slot, limit) in [850, 851, 852, 911, 1099, 1100].into_iter().enumerate() {
        let mut args = json!({"prepare":true,"summary":true,"limit":limit,"unit_cost":slot+1,"min_margin":1,"max_event_bytes":1048576});
        let mut clean = Session { slot: Some(slot as u8), ..Session::default() };
        let expected = reuse_exact(&mut m, "m", &mut args.clone(), &mut clean, (&[], &[])).unwrap();
        let (before, rest) = sessions.split_at_mut(slot);
        let (session, after) = rest.split_first_mut().unwrap();
        let actual = reuse_exact(&mut m, "m", &mut args, session, (before, after)).unwrap();
        assert_eq!(actual, expected);
        let batch = session.pending.as_ref().unwrap();
        assert_eq!(batch.events.text[..batch.end].lines().count(), limit);
        if (2..=4).contains(&slot) {
            assert_eq!(batch.events.text.lines().count(), 1100);
            assert!(batch.end < batch.events.text.len());
            if slot > 2 {
                assert!(Rc::ptr_eq(&batch.events, &before[2].pending.as_ref().unwrap().events));
            }
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}
