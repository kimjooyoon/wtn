use super::*;

fn request(peer: &mut Peer, tool: &str, args: Value) -> Value {
    let mut meta = json!({LINKS:true});
    if let Some(n) = peer.root["start"]["params"]["_meta"][SLOT].as_u64() {
        meta[SLOT] = n.into();
    }
    peer.visit(&json!({"method":"tools/call","params":{"name":tool,"arguments":args,"_meta":meta}}), Value::Null)
}

#[test]
fn new_ids_have_an_explicit_version_and_legacy_refs_remain_exact() {
    let old = "\u{d55c}.01";
    let text = "\u{d55c}\u{ae00} e\u{301} 001";
    for modern in [false, true] {
        for slot in [None, Some(1)] {
            let dir = market("new-names");
            let path = dir.0.join("market.needs");
            let mut legacy = Peer::open(
                &dir.0,
                if slot.is_some() { &["--sessions", "3", "--as", "mina"][..] } else { &["--as", "mina"] },
                modern,
                slot,
            );
            let status = publish(&mut legacy, old, text);
            let mut v1 = Peer::open(
                &dir.0,
                if slot.is_some() {
                    &["--new-names", "1", "--sessions", "3", "--as", "mina"][..]
                } else {
                    &["--new-names", "1", "--as", "mina"]
                },
                modern,
                slot,
            );
            let result = v1.visit(&status, Value::Null);
            assert_eq!(result["structuredContent"]["id"], old, "{result}");
            let snapshot = || [fs::read(&path).unwrap(), fs::read(dir.0.join("market.deals")).unwrap()];
            let before = snapshot();
            for (tool, args, path) in [
                ("complain", json!({"id":old,"text":text,"public":true}), "/id"),
                ("publish_need", json!({"id":"a_b","wants":["tax"],"budget":10}), "/id"),
                ("publish_product", json!({"id":"a".repeat(101),"gives":["tax"],"cost":10}), "/id"),
                ("publish_many", json!({"items":["a gives tax 10",format!("{old} gives tax 10")]}), "/items/1"),
                ("publish_many", json!({"items":[{"id":old,"wants":["tax"],"budget":10}]}), "/items/0/id"),
                ("want", json!({"id":old,"reward":5,"rules":"."}), "/id"),
                ("want_many", json!({"ids":["a",old],"reward":5,"rules":"."}), "/ids/1"),
                ("want_groups", json!({"groups":[{"ids":["a",old],"reward":5,"rules":"."}]}), "/groups/0/ids/1"),
                ("want_groups", json!({"groups":{"ids":["a",old],"reward":5,"rules":"."}}), "/groups/ids/1"),
            ] {
                let r = request(&mut v1, tool, args);
                let detail = if modern {
                    assert_eq!(r["isError"], true);
                    &r["structuredContent"]
                } else {
                    assert_eq!(r["error"]["code"], -32602);
                    &r["error"]["data"]
                };
                assert_eq!(detail["code"], "invalid_ascii_name", "{tool} {r}");
                assert_eq!(detail["path"], path, "{r}");
                assert_eq!(detail["v"], 1);
                assert_eq!(detail["_links"]["schema"]["method"], "tools/list");
            }
            assert_eq!(snapshot(), before);
            for name in ["1", "01", "001", "A-1.0"] {
                let status = publish(&mut v1, name, text);
                assert_eq!(v1.visit(&status, Value::Null)["structuredContent"]["id"], name);
            }
            let rows = fs::read_to_string(&path).unwrap();
            assert_eq!(rows.matches(text).count(), 5);
            assert!(rows.as_bytes().starts_with(&before[0]));
        }
    }
}
