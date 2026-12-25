// What a client of 2026-07-28 may count on, and what no request gets by how it says that it speaks.
use super::script::world;
use super::*;

fn exact() -> Value {
    json!({"candidates":["j000","j001"],"unit_cost":1,"min_margin":1,"prepare":true})
}

fn greet(slot: usize) -> String {
    json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"_meta":{(SLOT):slot}}}).to_string()
}

fn exchange(wire: &mut Wire, line: &str) -> Value {
    wire.say(line);
    serde_json::from_str(&wire.hear()).unwrap()
}

#[test]
fn a_client_that_never_greets_learns_what_is_served() {
    let dir = world("discover");
    let mut one = Wire::open(&dir, &[], true);
    let said = one.ask("server/discover", json!({}));
    let found = &said["result"];
    assert_eq!(found["resultType"], "complete");
    assert_eq!(found["supportedVersions"], json!(["2026-07-28", "2025-11-25"]));
    assert_eq!((&found["ttlMs"], &found["cacheScope"]), (&json!(3_600_000), &json!("private")));
    assert_eq!(found["_meta"][SERVER], json!({"name":"wtn","version":env!("CARGO_PKG_VERSION")}));
    assert!(found["instructions"].is_string() && found["capabilities"]["tools"].is_object());
    let links = &found["capabilities"]["extensions"][LINKS]["_links"];
    let list = one.ask("tools/list", links["catalog"]["params"].clone());
    assert_eq!(list["result"]["tools"][0]["name"], links["catalog"]["fields"][0]["items"]["enum"][0]);

    // Before a client chose a slot, no link chooses one for it.
    let mut router = Wire::open(&dir, &["--sessions", "3"], true);
    let start = |said: &Value| said["result"]["capabilities"]["extensions"][LINKS]["_links"]["start"].clone();
    let said = router.ask("server/discover", json!({}));
    assert!(start(&said)["params"]["_meta"].get(SLOT).is_none(), "{said}");
    assert!(said["result"]["instructions"].as_str().unwrap().contains("0..2"), "{said}");
    assert_eq!(router.ask("tools/list", start(&said)["params"].clone())["error"]["code"], -32602);
    let said = router.ask("server/discover", json!({"_meta":{(SLOT):2}}));
    assert_eq!(start(&said)["params"]["_meta"][SLOT], 2);
    assert_eq!(router.ask("server/discover", json!({"_meta":{(SLOT):3}}))["error"]["code"], -32602);

    // The points left are in it, so it is old at once.
    let mut buyer = Wire::open(&dir, &["--buyer", "m", "9"], true);
    assert_eq!(buyer.ask("server/discover", json!({}))["result"]["ttlMs"], 0);
}

#[test]
fn the_list_of_tools_is_the_same_for_every_request() {
    let dir = world("list");
    let mut first = Wire::open(&dir, &["--sessions", "2", "--as", "m"], true);
    let list = |wire: &mut Wire, slot: usize| wire.ask("tools/list", json!({"_meta":{(SLOT):slot}}));
    let before = list(&mut first, 0);
    first.data(0, "watch_phases", json!({"ids":["a"]}));
    first.data(1, "reuse_exact", exact());
    let mut second = Wire::open(&dir, &["--sessions", "2", "--as", "m"], true);
    for after in [list(&mut first, 0), list(&mut first, 1), list(&mut second, 1)] {
        assert_eq!(after.to_string(), before.to_string());
    }
}

#[test]
fn missing_or_contradictory_version_data_is_refused_and_changes_nothing() {
    let dir = world("versions");
    let mut wire = Wire::open(&dir, &["--as", "m"], true);
    let watch = wire.data(0, "watch_phases", json!({"ids":["a"]}))["watch"].take();
    let ticket = wire.data(0, "reuse_exact", exact())["ticket"].take();
    let ledger = dir.read();
    let good = || stateless(Value::Null);
    let without = |key: &str| {
        let mut meta = good();
        meta.as_object_mut().unwrap().remove(key);
        meta
    };
    let with = |key: &str, value: Value| {
        let mut meta = good();
        meta[key] = value;
        meta
    };
    let commit = json!({"name":"commit_exact","arguments":{"ticket":ticket}});
    for (meta, code) in [
        (without(VERSION), -32602),
        (with(VERSION, json!(20260728)), -32602),
        (with(VERSION, Value::Null), -32602),
        (with(VERSION, json!("2025-11-25")), -32602),
        (with(VERSION, json!("2026-07-27")), -32022),
        (with(VERSION, json!("")), -32022),
        (without(CAPABILITIES), -32602),
        (with(CAPABILITIES, json!([])), -32602),
        (with(CLIENT, json!("test")), -32602),
        (with(CLIENT, json!({"name":"test"})), -32602),
        (json!({"io.modelcontextprotocol/logLevel":"info"}), -32602),
        (json!({(CLIENT):{"name":"test","version":"1"}}), -32602),
        // As a client of 2025-11-25, which has not said hello.
        (json!({}), -32002),
    ] {
        let mut params = commit.clone();
        params["_meta"] = meta.clone();
        let line = json!({"jsonrpc":"2.0","id":"x","method":"tools/call","params":params}).to_string();
        let said = exchange(&mut wire, &line);
        assert_eq!((&said["error"]["code"], &said["id"]), (&json!(code), &json!("x")), "{meta} {said}");
        if code == -32022 {
            let data = json!({"supported":["2026-07-28","2025-11-25"],"requested":meta[VERSION]});
            assert_eq!(said["error"]["data"], data);
        }
    }
    let bare = exchange(&mut wire, &json!({"jsonrpc":"2.0","id":1,"method":"server/discover"}).to_string());
    assert_eq!(bare["error"]["code"], -32602);
    for method in ["initialize", "ping", "subscriptions/listen"] {
        assert_eq!(wire.ask(method, json!({}))["error"]["code"], -32601, "{method}");
    }
    assert_eq!(dir.read(), ledger);
    // Nothing of that cleared the watch or spent the ticket.
    assert!(wire.data(0, "phase_changes", json!({"watch":watch}))["watch"].is_string());
    assert_eq!(wire.data(0, "commit_exact", json!({"ticket":ticket}))["status"], "paid");

    let mut meta = good();
    meta.as_object_mut().unwrap().remove(CLIENT);
    let line = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"audit","_meta":meta}});
    assert!(exchange(&mut wire, &line.to_string())["result"].is_object(), "a client need not say its name");
}

#[test]
fn no_slot_gets_at_what_another_keeps_and_a_ticket_pays_once() {
    let dir = world("slots");
    let mut wire = Wire::open(&dir, &["--sessions", "3", "--as", "m"], true);
    // The name of a watch or policy says what it is of, so slots have others of their own.
    let kept = |wire: &mut Wire, slot: usize, job: &str, payer: &str, cost: u64| {
        let policy = json!({"candidates":["j002","j003"],"unit_cost":[cost, 2],"min_margin":[1, 1],"prepare":true,
            "save_policy":true});
        let mut kept = vec![
            ("phase_changes", "watch", wire.data(slot, "watch_phases", json!({"ids":[job]}))["watch"].take()),
            ("activity_changes", "watch", wire.data(slot, "watch_activity", json!({"payers":[payer]}))["watch"].take()),
            ("reuse_exact", "policy", wire.data(slot, "reuse_exact", policy)["policy"].take()),
        ];
        kept.push(("commit_exact", "ticket", wire.data(slot, "reuse_exact", exact())["ticket"].take()));
        kept
    };
    let own = kept(&mut wire, 0, "j000", "p", 1);
    let args = |tool: &str, field: &str, token: &Value| {
        let mut args = json!({(field):token});
        if tool == "reuse_exact" {
            args["candidates"] = json!(["j004"]);
            args["prepare"] = true.into();
        }
        args
    };
    let ledger = dir.read();
    // Slot 1 was never named before. Slot 2 has a preview of the same terms.
    kept(&mut wire, 2, "j001", "m", 3);
    for (tool, field, token) in &own {
        for slot in [1, 2] {
            let said = wire.refused(slot, tool, args(tool, field, token));
            assert!(said.contains("expired"), "{tool} {slot} {said}");
        }
    }
    assert_eq!(dir.read(), ledger);
    for (tool, field, token) in &own[..3] {
        wire.data(0, tool, args(tool, field, token));
    }
    let ticket = wire.data(0, "reuse_exact", exact())["ticket"].take();
    assert_eq!(ticket, own[3].2, "the same terms again");
    assert_eq!(wire.data(0, "commit_exact", json!({"ticket":ticket}))["status"], "paid");
    let paid = dir.read();
    assert_ne!(paid, ledger);
    for slot in 0..3 {
        assert!(wire.refused(slot, "commit_exact", json!({"ticket":ticket})).contains("expired"));
    }
    assert_eq!(dir.read(), paid);
    for slot in [json!(3), json!("0"), Value::Null] {
        let said = wire.ask("tools/call", json!({"name":"audit","_meta":{(SLOT):slot}}));
        assert_eq!(said["error"]["code"], -32602, "{slot} {said}");
    }
}

#[test]
fn clients_of_both_revisions_share_a_router_and_initialize_still_clears_its_slot() {
    let dir = world("mixed");
    let mut wire = Wire::open(&dir, &["--sessions", "3", "--as", "m"], true);
    let ticket = wire.data(1, "reuse_exact", exact())["ticket"].take();
    let watch = wire.data(1, "watch_phases", json!({"ids":["a"]}))["watch"].take();
    // Slots in use by another revision are no hello of a client of 2025-11-25.
    wire.is_stateless = false;
    for slot in 0..3 {
        assert_eq!(wire.call(slot, "commit_exact", json!({"ticket":ticket}))["error"]["code"], -32002);
    }
    let all = json!({"_meta":{(SLOT):0,"io.github.kimjooyoon/initializeSlots":3}});
    assert_eq!(wire.ask("initialize", all)["error"]["code"], -32602);
    assert_eq!(exchange(&mut wire, &greet(2))["result"]["protocolVersion"], "2025-11-25");
    let other = wire.data(2, "watch_phases", json!({"ids":["fr"]}))["watch"].take();
    assert!(wire.refused(2, "commit_exact", json!({"ticket":ticket})).contains("expired"));
    assert_eq!(wire.call(1, "audit", json!({}))["error"]["code"], -32002);

    wire.is_stateless = true;
    assert!(wire.refused(1, "phase_changes", json!({"watch":other})).contains("expired"));
    wire.data(1, "phase_changes", json!({"watch":watch}));
    let watch = wire.data(1, "watch_phases", json!({"ids":["a"]}))["watch"].take();
    exchange(&mut wire, &greet(1));
    assert!(wire.refused(1, "phase_changes", json!({"watch":watch})).contains("expired"));
    assert!(wire.refused(1, "commit_exact", json!({"ticket":ticket})).contains("expired"));
    let fresh = wire.data(1, "reuse_exact", exact())["ticket"].take();
    assert_ne!(fresh, ticket);
    wire.data(2, "phase_changes", json!({"watch":other}));
}

#[test]
fn the_name_that_a_client_gives_itself_shows_no_text() {
    let dir = world("name");
    dir.append(&format!(
        "{}offer sold p 10 {p}\nprove sold m {}\n",
        check("has z"),
        hex("z zebra-7431"),
        p = proof("has z")
    ));
    for (options, shows) in [(vec!["--as", "x"], false), (vec![], false), (vec!["--as", "p"], true)] {
        let mut wire = Wire::open(&dir, &options, true);
        for (tool, args) in [
            ("read", json!({"id":"sold"})),
            ("reads", json!({"ids":["sold"]})),
            ("claims", json!({"ids":["sold"],"include_text":true})),
        ] {
            let mut meta = stateless(Value::Null);
            meta[CLIENT]["name"] = "p".into();
            let params = json!({"name":tool,"arguments":args,"_meta":meta});
            let line = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":params}).to_string();
            let said = exchange(&mut wire, &line).to_string();
            assert_eq!(said.contains("zebra-7431") || said.contains(&hex("zebra-7431")), shows, "{options:?} {said}");
        }
    }
}

fn cancel(id: Value, slot: Option<usize>) -> String {
    let mut params = json!({"requestId":id});
    if let Some(slot) = slot {
        params["_meta"][SLOT] = slot.into();
    }
    json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":params}).to_string()
}

#[test]
fn a_wait_that_is_taken_back_gets_no_answer() {
    let dir = world("cancel");
    let mut wire = Wire::open(&dir, &[], true);
    let start = json!({"who":"m","cost":1,"since":"start"});
    let news = wire.data(0, "subscribe", start.clone())["poll"].take();
    let wait = json!({"name":"subscribe","arguments":{"who":"m","cost":1,"since":news,"wait_ms":60_000}});
    let line = wire.request(json!("wait"), "tools/call", wait.clone());
    wire.say(&line);
    wire.say(&cancel(json!("wait"), None));
    let audit = json!({"name":"audit"});
    let line = wire.request(json!("next"), "tools/call", audit.clone());
    assert_eq!(exchange(&mut wire, &line)["id"], "next");
    // Another ID takes nothing back, and neither does the next request.
    for between in [cancel(json!("other"), None), wire.request(json!("next"), "tools/call", audit)] {
        let line = wire.request(json!("wait"), "tools/call", wait.clone());
        wire.say(&line);
        wire.say(&between);
        let said: Value = serde_json::from_str(&wire.hear()).unwrap();
        assert_eq!(said["id"], "wait");
    }
    let said: Value = serde_json::from_str(&wire.hear()).unwrap();
    assert_eq!(said["id"], "next");
    assert!(wire.close().is_empty());
}

#[test]
fn a_waiting_request_that_is_taken_back_never_runs() {
    let dir = world("cancel-router");
    let mut wire = Wire::open(&dir, &["--sessions", "4", "--as", "m"], true);
    wire.data(0, "audit", json!({}));
    wire.is_stateless = false;
    exchange(&mut wire, &greet(3));
    let old = json!({"name":"give","arguments":{"id":"j003","text":"x"},"_meta":{(SLOT):3}});
    let old = wire.request(json!(3), "tools/call", old);
    wire.is_stateless = true;
    let held = fs::File::open(dir.0.join("market.deals")).unwrap();
    held.lock().unwrap();
    let give = |wire: &mut Wire, id: Value, slot: usize, order: &str| {
        let params = json!({"name":"give","arguments":{"id":order,"text":"x"},"_meta":{(SLOT):slot}});
        let line = wire.request(id, "tools/call", params);
        wire.say(&line);
    };
    let head = json!({"name":"ledger_head","_meta":{(SLOT):0}});
    let runs = wire.request(json!("runs"), "tools/call", head);
    wire.say(&runs);
    give(&mut wire, json!(7), 1, "j001");
    give(&mut wire, json!(7), 2, "j002");
    give(&mut wire, json!(8), 1, "j004");
    wire.say(&old);
    // Two have the ID, so it takes a slot to say which. A client of 2025-11-25 still gets its answer.
    for line in [
        cancel(json!(7), None),
        cancel(json!(7), Some(1)),
        cancel(json!(8), Some(2)),
        cancel(json!(3), Some(3)),
        cancel(json!("runs"), None),
    ] {
        wire.say(&line);
    }
    // The router reads in order, so all of that is done once it says that there is no such slot.
    let fence = wire.ask("tools/list", json!({"_meta":{(SLOT):9}}));
    assert_eq!(fence["error"]["code"], -32602);
    drop(held);
    let mut answered: Vec<_> =
        wire.close().iter().map(|line| serde_json::from_str::<Value>(line).unwrap()["id"].to_string()).collect();
    answered.sort();
    assert_eq!(answered, ["3", "7", "8"]);
    let given: Vec<_> = (1..5).filter(|i| dir.read().contains(&format!("prove j00{i} "))).collect();
    assert_eq!(given, [2, 3, 4]);
}
