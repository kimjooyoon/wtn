use super::*;

fn open(dir: &Dir, host: &[&str], modern: bool) -> Wire {
    let mut wire = Wire::open(dir, host, modern);
    if !modern {
        let answer = wire.ask("initialize", json!({"protocolVersion":"2025-11-25"}));
        assert_eq!(answer["result"]["protocolVersion"], "2025-11-25");
        wire.say(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}).to_string());
    }
    wire
}

fn paid(id: &str, raw: &[u8]) -> String {
    format!("offer {id} p 10 sha256-{}\nprove {id} m {}\n", deals::hash(raw), lines::to_hex(raw))
}

fn batch(tool: &str, ids: &[String], same: bool) -> Value {
    let mut args = json!({"ids":ids,"same_text":same,"original":true});
    if tool == "claims" {
        args["include_text"] = true.into();
    }
    args
}

fn item<'a>(tool: &str, row: &'a Value) -> &'a Value {
    if tool == "reads" { row } else { &row["text"] }
}

#[test]
fn both_protocols_restore_every_octet_and_all_hex_lookalikes() {
    let dir = Dir::new("original-octets");
    let mut ledger = "deposit p 100000\n".to_owned();
    let mut cases = Vec::new();
    for b in 0..=255u8 {
        let id = format!("b{b}");
        ledger += &paid(&id, &[b]);
        let value = if b < 128 { json!(char::from(b)) } else { json!({"hex":format!("{b:02x}")}) };
        cases.push((id, value));
        if b >= 128 {
            let text = format!("{b:02x}");
            let id = format!("t{b}");
            ledger += &paid(&id, text.as_bytes());
            cases.push((id, json!(text)));
        }
    }
    dir.write("market.deals", &ledger);
    for modern in [false, true] {
        for actor in ["p", "m"] {
            let mut wire = open(&dir, &["--as", actor], modern);
            let tools = wire.ask("tools/list", json!({}))["result"]["tools"].take();
            let tools = tools.as_array().unwrap();
            for name in ["read", "reads", "claims"] {
                let tool = tools.iter().find(|t| t["name"] == name).unwrap();
                assert_eq!(tool["inputSchema"]["properties"]["original"]["type"], "boolean");
            }
            assert!(tools.iter().all(|t| t["name"] != "read_bytes"));
            for (id, expected) in &cases {
                assert_eq!(&wire.data(0, "read", json!({"id":id,"original":true}))["value"], expected);
            }
            for slice in [&cases[..128], &cases[128..]] {
                let mut list = slice.to_vec();
                for _ in 0..2 {
                    let ids: Vec<_> = list.iter().map(|x| x.0.clone()).collect();
                    for tool in ["reads", "claims"] {
                        for same in [false, true] {
                            let page = wire.data(0, tool, batch(tool, &ids, same));
                            let rows = page["items"].as_array().unwrap();
                            assert_eq!(rows.len(), list.len());
                            for (row, (_, expected)) in rows.iter().zip(&list) {
                                assert_eq!(item(tool, row), expected);
                            }
                        }
                    }
                    list.reverse();
                }
            }
        }
    }
    assert_eq!(dir.read(), ledger);
}

fn collisions() -> String {
    let bin = deals::hash(&[255]);
    let txt = deals::hash(b"ff");
    format!(
        "deposit p 100000\ndeposit x 500\n{}{}offer alt p 10 sha256-{bin}\nprove alt m FF\n\
         offer copy p 10 sha256-{bin}\nreuse copy m bin\noffer hidden x 10 sha256-{bin}\nreuse hidden m bin\n\
         offer same p 20 m sha256-{bin}\noffer words p 50 m sha256-{txt}\n{}offer rule p 30 m {}\n",
        paid("bin", &[255]),
        paid("txt", b"ff"),
        check("has ff"),
        proof("has ff")
    )
}

#[test]
fn exact_indexes_require_access_per_order_and_restart_at_the_byte_limit() {
    let dir = Dir::new("original-pages");
    let ledger = collisions();
    dir.write("market.deals", &ledger);
    let ids = ["bin", "txt", "alt", "copy", "hidden", "hidden"].map(str::to_owned);
    for modern in [false, true] {
        let mut wire = open(&dir, &["--as", "p"], modern);
        let legacy = json!({"ids":&ids[..3],"same_text":true});
        assert_eq!(wire.data(0, "reads", legacy)["items"], json!(["ff", 0, "FF"]));
        let bin = json!({"hex":"ff"});
        let masked = json!({"withheld":"not_paid","bytes":1,"sha256":deals::hash(&[255])});
        let denial = wire.call(0, "read", json!({"id":"hidden","original":true}))["result"]["structuredContent"].take();
        assert_eq!(denial["sha256"], masked["sha256"]);
        assert_eq!(denial["bytes"], 1);
        assert!(denial.get("value").is_none() && denial.get("hex").is_none());
        assert!(wire.refused(0, "read", json!({"id":"bin","original":true,"zlib":true})).contains("original"));
        for tool in ["reads", "claims"] {
            for same in [true, false] {
                let args = batch(tool, &ids, same);
                let page = wire.data(0, tool, args);
                let values: Vec<_> = page["items"].as_array().unwrap().iter().map(|row| item(tool, row)).collect();
                let alt = if same { json!(0) } else { bin.clone() };
                assert_eq!(json!(values), json!([bin, "ff", alt, 0, masked, masked]));
                let mut args = batch(tool, &ids[..4], same);
                let bytes = json!(&page["items"].as_array().unwrap()[..3]).to_string().len();
                for (budget, n) in [(bytes - 1, 2), (bytes, 3)] {
                    args["max_bytes"] = budget.into();
                    let limited = wire.data(0, tool, args.clone());
                    assert_eq!(limited["next_index"], n);
                    assert!(limited["items"].to_string().len() <= budget);
                    let suffix = wire.data(0, tool, batch(tool, &ids[n..4], same));
                    assert_eq!(item(tool, &suffix["items"][0]), &bin);
                }
            }
        }
        let call = json!({"name":"reads","_meta":{(LINKS):true},
            "arguments":{"ids":["bin","txt","copy"],"same_text":true,"original":true,"max_bytes":14}});
        let first = wire.ask("tools/call", call);
        let suffix = &first["result"]["_meta"][LINKS]["_links"]["next"]["params"]["arguments"];
        assert_eq!(suffix, &json!({"ids":["txt","copy"],"same_text":true,"original":true,"max_bytes":14}));
        let args = json!({"ids":["bin"],"original":true,"max_bytes":13});
        assert!(wire.refused(0, "reads", args).contains("needs 14 bytes"));
        for n in [64, 256] {
            let args = batch("reads", &vec!["bin".into(); n], true);
            let page = wire.data(0, "reads", args);
            assert_eq!(page["items"].to_string().len(), 14 + 2 * (n - 1));
            assert_eq!(page["items"][n - 1], 0);
        }
    }
    assert_eq!(dir.read(), ledger);
}

#[test]
fn coverage_matches_paid_bytes_across_restarts_without_implicit_actions() {
    let dir = Dir::new("original-margin");
    let mut ledger = collisions();
    let mut pairs = Vec::new();
    for size in [1, 2047, 2048, 2049, 4095, 4096] {
        for byte in [b'f', 255] {
            let data = vec![byte; size];
            let id = format!("p{size}b{byte}");
            ledger += &paid(&id, &data);
            ledger += &format!("offer j{id} p 20 m sha256-{}\n", deals::hash(&data));
            pairs.push(id);
        }
    }
    dir.write("market.deals", &ledger);
    let args = |id: &str, ids: Value| json!({"who":"m","ids":ids,"text":"x","cost":0,"sources":[id],"reuse_cost":26});
    for modern in [false, true] {
        for actor in ["p", "m"] {
            let mut wire = open(&dir, &["--as", actor], modern);
            for (id, expected, net) in [("bin", "same", -7), ("txt", "words", 21), ("alt", "same", -7)] {
                let page = wire.data(0, "simulate", args(id, json!(["same", "words"])));
                assert_eq!(page["covered"], json!([expected]));
                assert_eq!(page["reuse"]["margin"], net);
                assert_eq!(page["source_reads"], 1);
                assert_eq!(page["reprove"], json!([]));
            }
            for id in &pairs {
                let ids = json!([format!("j{id}")]);
                let page = wire.data(0, "simulate", args(id, ids.clone()));
                assert_eq!(page["covered"], ids);
                assert_eq!(page["source_reads"], 0);
            }
            let pending = wire.data(0, "simulate", args("bin", json!(["rule"])));
            assert_eq!(pending["excluded"]["input_pending"], json!(["rule"]));
            assert_eq!(pending["reuse"]["earned"], 0);
            assert_eq!(pending["make"]["earned"], 0);
            let hit = wire.data(0, "simulate", args("txt", json!(["rule"])));
            assert_eq!(hit["reprove"], json!(["rule"]));
            assert_eq!(hit["covered"], hit["reprove"]);
            let mut both = args("txt", json!(["same"]));
            both["sources"] = json!(["txt", "bin"]);
            assert_eq!(wire.data(0, "simulate", both)["source_reads"], 0);
        }
        for options in [&[][..], &["--as", "other"]] {
            let mut other = open(&dir, options, modern);
            let error = other.refused(0, "simulate", args("bin", json!(["same"])));
            assert!(error.starts_with("not_paid: bin"));
        }
        let mut maker = open(&dir, &["--as", "m"], modern);
        let terms = json!({"id":"fake","claim":"bin","conditions":[{"name":"ok","check":"has ff"}]});
        assert!(maker.refused(0, "record_checks", terms).contains("UTF-8"));
        assert_eq!(dir.read(), ledger);
    }
}

#[test]
fn revoked_grant_cannot_reuse_a_visible_index_on_a_retained_page() {
    for modern in [false, true] {
        let dir = Dir::new("original-grant");
        let hash = deals::hash(&[255]);
        let ledger = format!(
            "deposit ann 1000\ndeposit bob 1000\ndeposit cat 500\noffer n.t ann 10 sha256-{hash}\n\
             prove n.t cat FF\noffer own bob 10 sha256-{hash}\nreuse own cat n.t\noffer n.s ann 10 bob\n"
        );
        dir.write("market.needs", "need n by ann wants summary\nproduct t by cat gives table cost=10\nproduct s by bob takes table gives summary cost=10\n");
        dir.write("market.deals", &ledger);
        let mut bob = open(&dir, &["--as", "bob"], modern);
        let mut args = json!({"ids":["own","n.t","n.t"],"original":true,"same_text":true,"revision":"snapshot"});
        let first = bob.data(0, "reads", args.clone());
        assert_eq!(first["items"], json!([{"hex":"ff"},0,0]));
        args["revision"] = first["revision"].clone();
        dir.append("cancel n.s ann\n");
        for tool in ["reads", "claims"] {
            if tool == "claims" {
                args["include_text"] = true.into();
            }
            let page = bob.data(0, tool, args.clone());
            assert_eq!(item(tool, &page["items"][0]), &json!({"hex":"ff"}));
            for i in [1, 2] {
                let denied = item(tool, &page["items"][i]);
                assert_eq!(denied["withheld"], "not_paid");
                assert!(denied.get("hex").is_none());
            }
        }
        assert_eq!(dir.read(), ledger + "cancel n.s ann\n");
    }
}
