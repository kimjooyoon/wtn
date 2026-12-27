use super::*;

#[test]
fn saved_terms_bind_before_payout() {
    for modern in [false, true] {
        for slot in [None, Some(2)] {
            for version in [1, 2] {
                for change in ["maker", "proof", "amount", "buy", "same"] {
                    for cancel in [false, true] {
                        verify(modern, slot, version, change, cancel);
                    }
                }
            }
        }
    }
}

fn products(path: &Path) {
    let mut ledger = String::from("deposit mina 100\ndeposit mill 100\ndeposit shop 100\n");
    let mut catalog = String::new();
    let mut keys = Vec::new();
    for (i, rule) in ["starts alpha", "starts beta"].iter().enumerate() {
        let key = format!("check-{}", deals::hash(rule.as_bytes()));
        ledger += &format!("check {}\n", lines::to_hex(rule.as_bytes()));
        catalog += &format!("product p{i} by mill gives {key} cost=5\n");
        keys.push(key);
    }
    catalog += &format!("need kit by mina wants {} cost<=10\n", keys.join(" "));
    fs::write(path.join(FILES[0]), catalog).unwrap();
    fs::write(path.join(FILES[1]), ledger).unwrap();
}

fn compare_offers(path: &Path, purchase: &Value, change: &str) {
    let ledger = fs::read_to_string(path.join(FILES[1])).unwrap();
    let actual: Vec<_> = ledger.lines().filter(|s| s.starts_with("offer ")).collect();
    let terms: Vec<_> = purchase["offers"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .filter(|s| s.starts_with("offer "))
        .collect();
    assert_eq!((terms.len(), actual.len()), (2, 2));
    for line in terms {
        let fields: Vec<_> = line.split_ascii_whitespace().collect();
        let offer: Vec<_> = actual
            .iter()
            .find(|s| s.split_ascii_whitespace().nth(1) == Some(fields[1]))
            .unwrap()
            .split_ascii_whitespace()
            .collect();
        assert_eq!(fields.len(), offer.len());
        let changed: Vec<_> =
            fields.iter().zip(offer).enumerate().filter_map(|(i, (x, y))| (*x != y).then_some(i)).collect();
        let expected: &[usize] = match (fields[1], change) {
            ("kit.p1", "amount") => &[3],
            ("kit.p1", "maker") => &[4],
            ("kit.p1", "proof") => &[5],
            _ => &[],
        };
        assert_eq!(changed, expected);
    }
}

fn verify(modern: bool, slot: Option<usize>, version: u8, change: &str, cancel: bool) {
    let dir = market("terms");
    let path = &dir.0;
    products(path);
    let host = Host::open(path);
    let client = |roles: &[&str], v| host.client(path, None, roles, v, slot);
    let mut buyer = client(&["--ledger-buyer", "mina", "10"], modern);
    let quote = if version == 1 {
        call(&mut buyer, "quote", json!({"need":"kit"}))
    } else {
        call(
            &mut buyer,
            "quotes",
            json!({"needs":["kit"],"pick":{"payer":"mina","sellers":["mill"],"reserve":0,"max_cost":10,"max_stake":0,"search_approved":true}}),
        )
    };
    let link = recovery(&quote);
    let saved = &link["params"]["arguments"]["purchase"];
    assert_eq!(saved["v"], version);
    let (first, last) = ("kit.p0", "kit.p1");
    let mut reverse = link.clone();
    reverse["params"]["arguments"]["ids"].as_array_mut().unwrap().reverse();
    assert_ne!(reverse, link);
    let inspect = |stage: &str| {
        let before = snapshot(path);
        let (payment, reason) = match (stage, change) {
            ("missing", _) => ("unknown", json!("order_unconfirmed")),
            (_, "amount") => ("unknown", json!("order_mismatch")),
            (_, "maker" | "proof") => ("unknown", json!("delivery_mismatch")),
            ("paid", _) => ("paid", Value::Null),
            _ => ("not_paid", Value::Null),
        };
        for (role, revision) in [("--buyer", modern), ("--ledger-buyer", !modern)] {
            let mut reader = client(&[role, "mina", "0"], revision);
            assert_eq!(reader.allowance, Some(0));
            for request in [&link, &reverse] {
                let result = reader.visit(request, Value::Null);
                let page = checked_page(&result, payment);
                let p = &page["purchase"];
                assert_eq!(p["reason"], reason, "{stage} {change} {role}");
                assert_eq!(p["quote_id"], saved["quote_id"]);
                assert_eq!(p["orders"], 2);
                assert!(page["revision"].is_string());
                let ids = request["params"]["arguments"]["ids"].as_array().unwrap();
                let at = |id: &str| &page["positions"][ids.iter().position(|v| v == id).unwrap()];
                assert_eq!(at(first).is_number(), matches!(stage, "partial" | "cancelled" | "paid"));
                match stage {
                    "missing" => assert!(at(last).is_null()),
                    "offered" | "partial" => assert_eq!(at(last), "offered"),
                    "cancelled" => assert_eq!(at(last), "cancelled"),
                    "paid" => assert!(at(last).is_number()),
                    _ => unreachable!(),
                }
            }
            assert_eq!(reader.allowance, Some(0));
        }
        assert_eq!(snapshot(path), before);
    };
    inspect("missing");
    let mut author = client(AUTHOR, modern);
    let maker = if change == "maker" { "shop" } else { "mill" };
    let rule = if change == "proof" { "starts other" } else { "starts beta" };
    let amount = if change == "amount" { 6 } else { 5 };
    if change == "buy" {
        let r = buyer.visit(&links(&quote)["review"], Value::Null);
        assert_eq!(r["structuredContent"]["buyer_remaining"], 0);
    } else {
        for (id, seller, reward, rules) in [(first, "mill", 5, "starts alpha"), (last, maker, amount, rule)] {
            let r = call(&mut author, "want", json!({"id":id,"maker":seller,"reward":reward,"rules":rules}));
            assert!(r["structuredContent"]["receipt"].is_string(), "{r}");
        }
    }
    drop(buyer);
    compare_offers(path, saved, change);
    inspect("offered");
    let give = |by: &str, id: &str, text: &str| {
        let mut peer = client(&["--as", by], !modern);
        let r = call(&mut peer, "give", json!({"id":id,"text":text}));
        assert!(r["structuredContent"]["receipt"].is_string(), "{r}");
    };
    give("mill", first, "alpha one");
    inspect("partial");
    if cancel {
        let r = call(&mut author, "cancel_want", json!({"id":last}));
        assert_eq!(r["structuredContent"]["status"], "cancelled");
        inspect("cancelled");
    } else {
        give(maker, last, if change == "proof" { "other two" } else { "beta two" });
        inspect("paid");
    }
    compare_offers(path, saved, change);
}
