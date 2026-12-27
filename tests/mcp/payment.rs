use super::*;
#[path = "approved_routes.rs"]
mod approved_routes;
#[path = "input_evidence.rs"]
mod input_evidence;
#[path = "purchase_terms.rs"]
mod purchase_terms;

fn call(peer: &mut Peer, tool: &str, args: Value) -> Value {
    let mut meta = peer.root["start"]["params"]["_meta"].clone();
    meta.as_object_mut().unwrap().remove("io.github.kimjooyoon/toolNames");
    peer.visit(&json!({"method":"tools/call","params":{"name":tool,"arguments":args,"_meta":meta}}), Value::Null)
}

#[test]
fn buyer_pages_use_original_order_ids_and_only_visible_current_text() {
    let dir = market("buyer-pages");
    let path = &dir.0;
    let mut data = String::from("deposit ann 10000\ndeposit bob 10000\ndeposit cy 500\n");
    let ids: Vec<_> = (0..256).map(|i| format!("o{i:03}")).collect();
    let texts: Vec<_> = (0..256).map(|i| format!("out-{i:03}")).collect();
    for (id, text) in ids.iter().zip(&texts) {
        data.push_str(&format!(
            "offer {id} ann 5 bob\nclaim {id} bob {}\naccept {id} ann\n",
            lines::to_hex(text.as_bytes())
        ));
    }
    data.push_str("offer wait ann 5 bob\noffer private cy 5 bob\nclaim private bob 736563726574\naccept private cy\n");
    for (id, who) in [("copy", "ann"), ("hidden", "cy")] {
        data.push_str(&format!("offer {id} {who} 5 bob\nclaim {id} bob 6f75742d303030\naccept {id} {who}\n"));
    }
    fs::write(path.join(FILES[0]), "").unwrap();
    fs::write(path.join(FILES[1]), data).unwrap();
    let before = snapshot(path);
    for modern in [false, true] {
        for role in ["--buyer", "--ledger-buyer"] {
            let mut p = Peer::open(path, &[role, "ann", "0"], modern, None);
            assert_eq!(p.allowance, Some(0));
            let mut select = p.root["start"].clone();
            select["params"]["_meta"]["io.github.kimjooyoon/toolNames"] = json!(["reads"]);
            let catalog = p.visit(&select, Value::Null);
            let schema = &catalog["tools"][0]["inputSchema"]["properties"];
            assert_eq!(schema["ids"]["maxItems"], 256);
            assert!(schema.get("revision").is_none());
            for invalid in [
                json!({"ids":["o000"],"revision":"snapshot"}),
                json!({"ids":["o000"],"revision":"latest"}),
                json!({"ids":["o000"],"zlib":true}),
                json!({"ids":vec!["o000";257]}),
            ] {
                let refusal = call(&mut p, "reads", invalid);
                if modern {
                    assert_eq!(refusal["isError"], true);
                    assert!(refusal["structuredContent"].is_null());
                } else {
                    assert_eq!(refusal["error"]["code"], -32602);
                }
            }
            let receipts = call(&mut p, "receipts", json!({"ids":ids}));
            assert_eq!(receipts["structuredContent"]["positions"], json!(vec![0; 256]));
            drop(p);
            let mut p = Peer::open(path, &[role, "ann", "0"], modern, None);
            let page = call(&mut p, "reads", json!({"ids":ids,"same_text":true,"max_bytes":1048576}));
            assert_eq!(page["structuredContent"]["items"], json!(texts));
            assert_eq!(p.allowance, Some(0));
            assert!(links(&page)["next"].is_null());
            let mixed = call(
                &mut p,
                "reads",
                json!({"ids":["o001","o000","o001","private","wait","unknown","hidden","copy","private"],"same_text":true}),
            );
            let rows = &mixed["structuredContent"]["items"];
            assert_eq!(rows[0], "out-001");
            assert_eq!(rows[1], "out-000");
            assert_eq!(rows[2], 0);
            for i in [3, 6, 8] {
                assert_eq!(rows[i]["withheld"], "not_paid");
            }
            for i in [4, 5] {
                assert!(rows[i]["error"].is_string());
            }
            assert_eq!(rows[7], 1);
            assert!(!mixed.to_string().contains("secret"));
            let page =
                call(&mut p, "reads", json!({"ids":["o000","o001","o000","copy"],"max_bytes":21,"same_text":true}));
            assert_eq!(page["structuredContent"], json!({"items":["out-000","out-001"],"next_index":2}));
            let next = &links(&page)["next"];
            assert_eq!(next["params"]["arguments"], json!({"ids":["o000","copy"],"max_bytes":21,"same_text":true}));
            let suffix = p.visit(next, Value::Null);
            assert_eq!(suffix["structuredContent"], json!({"items":["out-000",0],"next_index":null}));
            let missing = call(&mut p, "read", json!({"id":"unknown"}));
            assert_eq!(missing["isError"], true);
            assert_eq!(missing["_meta"]["io.github.kimjooyoon/buyerRemaining"], 0);
            assert_eq!(call(&mut p, "read", json!({"id":"copy"}))["structuredContent"]["value"], "out-000");
            assert_eq!(snapshot(path), before);
        }
    }
}

#[test]
fn a_stranded_input_never_reorders_an_independent_paid_delivery() {
    let dir = market("paid-replan");
    let path = &dir.0;
    let initial = "deposit ann 21\ndeposit bea 60\ndeposit ted 60\ndeposit cam 60\ndeposit dan 60\noffer n.raw ann 2 ted\noffer n.slow ann 3 cam\noffer n.leaf ann 4 bea\nclaim n.leaf bea 4f4b\naccept n.leaf ann\ncancel n.raw ann\n";
    let pick = json!({"needs":["n"],"pick":{"payer":"ann","sellers":["bea","cam","ted","dan"],"max_cost":7,"max_stake":7,"reserve":0,"search_approved":true}});
    for cap in [13, 14, 17, 18, 40] {
        let needs = format!(
            "product leaf by bea gives a cost=4\nproduct raw by ted gives raw cost=2\nproduct slow by cam takes raw gives b cost=3\nproduct rapid by dan gives b cost=7\nneed n by ann wants a b cost<={cap}\nretract raw by ted\n"
        );
        fs::write(path.join(FILES[0]), needs).unwrap();
        for (tail, held) in [
            ("", 3),
            ("offer n.rapid ann 7 dan\n", 10),
            ("offer n.rapid ann 7 dan\nclaim n.rapid dan 42\naccept n.rapid ann\n", 3),
        ] {
            if cap == 13 && !tail.is_empty() {
                continue;
            }
            fs::write(path.join(FILES[1]), format!("{initial}{tail}")).unwrap();
            let before = snapshot(path);
            let mut buyer = Peer::open(path, &["--as", "ann"], false, None);
            assert_eq!(call(&mut buyer, "read", json!({"id":"n.leaf"}))["structuredContent"]["value"], "OK");
            let quote = call(&mut buyer, "quote", json!({"need":"n"}));
            let search = call(&mut buyer, "quotes", pick.clone());
            let winner = &search["structuredContent"]["winner"];
            if cap == 13 || !tail.is_empty() {
                assert_eq!(quote["isError"], true, "{quote}");
                assert_eq!(search["structuredContent"]["eligible"], 0);
                assert!(winner.is_null());
            } else {
                for row in [&quote["structuredContent"], winner] {
                    assert_eq!(row["offers"], json!(["offer n.rapid ann 7 dan"]));
                    assert_eq!(row["cost"], 7);
                    assert_eq!(row["stake"], 7);
                    assert_eq!(row["shortfall"], 0);
                    assert_eq!(row["balance"], 14);
                }
                let mut limited = pick.clone();
                limited["pick"]["sellers"] = json!(["bea", "cam", "ted"]);
                assert_eq!(call(&mut buyer, "quotes", limited)["structuredContent"]["eligible"], 0);
            }
            drop(buyer);
            let mut again = Peer::open(path, &["--as", "ann"], false, None);
            let next = call(&mut again, "next", json!({"who":"ann"}));
            let instructions = next["structuredContent"]["instructions"].as_array().unwrap();
            let buys: Vec<_> =
                instructions.iter().filter_map(Value::as_str).filter(|s| s.starts_with("buy ")).collect();
            if cap >= 14 && tail.is_empty() {
                assert_eq!(buys, ["buy n # costs 7"]);
            } else {
                assert!(buys.is_empty());
            }
            let audit = call(&mut again, "audit", json!({}));
            assert_eq!(audit["structuredContent"]["places"]["held"], held);
            assert_eq!(audit["structuredContent"]["adds_up"], true);
            assert_eq!(before, snapshot(path));
        }
    }
}

fn recovery(quote: &Value) -> Value {
    let mut link = links(quote)["verify_purchase"].clone();
    assert_eq!(link["retry_payment"], false, "{quote}");
    assert_eq!(link["save_before"], "buy");
    let fields = link["fields"].as_array().unwrap().clone();
    for field in fields {
        let value = quote.pointer(field["from_result"].as_str().unwrap()).unwrap().clone();
        assert_eq!(field["path"], "/params/arguments/purchase/offers");
        link["params"]["arguments"]["purchase"]["offers"] = value;
    }
    link
}

#[track_caller]
fn check(peer: &mut Peer, link: &Value, expect: &str) -> Value {
    checked_page(&peer.visit(link, Value::Null), expect).clone()
}

#[track_caller]
fn checked_page<'a>(got: &'a Value, expect: &str) -> &'a Value {
    assert!(got["isError"] != true, "{got}");
    let page = &got["structuredContent"];
    let p = &page["purchase"];
    assert_eq!(p["payment"], expect, "{got}");
    assert_eq!(p["content"], "unchecked");
    assert_eq!(p["submission"], "unproven");
    assert_eq!(p["funding"], "unverified");
    assert_eq!(p["retry_payment"], false);
    assert!(links(got)["review"].is_null());
    assert_eq!(links(got)["delivery_batch"].is_object(), expect == "paid");
    page
}

fn fixture(dir: &Path, n: usize) {
    let mut rows = String::new();
    let mut goods = Vec::new();
    for i in 0..n {
        let id = format!("p{i:02}");
        let proof = format!("sha256-{}", deals::hash(id.as_bytes()));
        rows.push_str(&format!("product {id} by mill gives {proof} cost=5\n"));
        goods.push(proof);
    }
    rows.push_str(&format!("need kit by mina wants {} cost<={}\n", goods.join(" "), n * 5));
    fs::write(dir.join(FILES[0]), rows).unwrap();
    fs::write(dir.join(FILES[1]), "deposit mina 95\n").unwrap();
}

fn recover(n: usize, mode: &str, modern: bool, slot: Option<usize>) {
    let dir = market("check-receipt");
    let path = &dir.0;
    fixture(path, n);
    let host = Host::open(path);
    let mut b = host.client(path, None, &["--ledger-buyer", "mina", "95"], modern, slot);
    let q = call(&mut b, "quote", json!({"need":"kit"}));
    let link = recovery(&q);
    let ids: Vec<_> =
        link["params"]["arguments"]["ids"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    assert_eq!(ids.len(), n);
    assert_eq!(links(&q)["delivery"].as_array().unwrap().len(), n.min(16));
    assert_eq!(links(&q)["delivery_batch"]["params"]["arguments"]["ids"], json!(ids));
    assert_eq!(links(&q)["more_deliveries"].is_object(), n > 16);
    assert_eq!(check(&mut b, &link, "unknown")["purchase"]["reason"], "order_unconfirmed");
    let purchase = &links(&q)["review"];
    assert_eq!(purchase["requires_review"], true);
    b.submit(purchase, Value::Null);
    drop(b);
    let mut seller = host.client(path, None, &["--as", "mill"], modern, slot);
    for id in ids.iter().take(if mode == "paid" { n } else { n - 1 }) {
        let text = id.strip_prefix("kit.").unwrap();
        let receipt = call(&mut seller, "give", json!({"id":id,"text":text}));
        assert!(receipt["structuredContent"]["receipt"].is_string(), "{receipt}");
    }
    if mode == "cancelled" {
        let mut a = host.client(path, None, AUTHOR, modern, slot);
        let r = call(&mut a, "cancel_want", json!({"id":ids[n-1]}));
        assert_eq!(r["structuredContent"]["status"], "cancelled", "{r}");
    }
    let saved = snapshot(path);
    for role in ["--buyer", "--ledger-buyer"] {
        let mut reader = host.client(path, None, &[role, "mina", "0"], !modern, slot);
        assert_eq!(reader.allowance, Some(0));
        let status = if mode == "paid" { "paid" } else { "not_paid" };
        let page = check(&mut reader, &link, status);
        assert_eq!(page["positions"].as_array().unwrap().len(), n);
        if status == "paid" {
            assert_eq!(page["positions"], json!(vec![0; n]));
            assert_eq!(page["rows"].as_array().unwrap().len(), 1);
            let confirmation = reader.visit(&link, Value::Null);
            let batch = &links(&confirmation)["delivery_batch"];
            assert_eq!(batch["params"]["name"], "reads");
            assert_eq!(batch["params"]["arguments"]["ids"], json!(ids));
            assert_eq!(batch["retry_payment"], false);
            let received = reader.visit(batch, Value::Null);
            let expected = ids.iter().map(|id| id.strip_prefix("kit.").unwrap()).collect::<Vec<_>>();
            assert_eq!(received["structuredContent"]["items"], json!(expected));
        } else {
            assert!(links(&reader.visit(&link, Value::Null))["delivery_batch"].is_null());
        }
        let mut reversed = link.clone();
        reversed["params"]["arguments"]["ids"].as_array_mut().unwrap().reverse();
        check(&mut reader, &reversed, status);
        for change in ["prefix", "duplicate", "foreign", "quote", "repeat_offer", "free"] {
            let mut wrong = link.clone();
            let fields = &mut wrong["params"]["arguments"];
            match change {
                "prefix" => {
                    fields["ids"].as_array_mut().unwrap().pop();
                }
                "duplicate" => fields["ids"][n - 1] = ids[0].into(),
                "foreign" => fields["ids"][n - 1] = "elsewhere".into(),
                "quote" => fields["purchase"]["quote_id"] = "0".repeat(64).into(),
                "repeat_offer" => fields["purchase"]["offers"][n - 1] = fields["purchase"]["offers"][0].clone(),
                _ => fields["purchase"]["free"] = (fields["purchase"]["free"].as_u64().unwrap() ^ 1).into(),
            }
            assert_ne!(wrong, link, "{change}");
            check(&mut reader, &wrong, "unknown");
        }
        let mut other = host.client(path, None, &[role, "lee", "0"], modern, slot);
        check(&mut other, &link, "unknown");
    }
    assert_eq!(snapshot(path), saved);
}

#[test]
fn lost_buy_requires_all_reviewed_ids_at_zero_allowance() {
    for modern in [false, true] {
        for slot in [None, Some(1)] {
            for n in [2, 16, 17] {
                for mode in ["paid", "offered", "cancelled"] {
                    recover(n, mode, modern, slot);
                }
            }
        }
    }
}

#[test]
fn skipped_offers_bind_the_review_without_creating_a_claim() {
    let dir = market("skip");
    let path = &dir.0;
    fs::write(
        path.join(FILES[0]),
        "product p by bob gives x cost=5\nproduct q by rex gives x cost=9\nneed m by ann wants x\n",
    )
    .unwrap();
    fs::write(
        path.join(FILES[1]),
        "deposit ann 500\ndeposit bob 500\ndeposit rex 500\noffer old.p ann 5 bob\nday\nday\ncancel old.p ann\n",
    )
    .unwrap();
    let host = Host::open(path);
    let mut b = host.client(path, None, &["--ledger-buyer", "ann", "500"], true, None);
    let q = call(&mut b, "quote", json!({"need":"m"}));
    let mut link = recovery(&q);
    assert_eq!(link["params"]["arguments"]["ids"], json!(["m.q"]));
    let offers = q["structuredContent"]["offers"].as_array().unwrap();
    assert_eq!(offers.len(), 2);
    b.submit(&links(&q)["review"], Value::Null);
    drop(b);
    let mut reader = host.client(path, None, &["--ledger-buyer", "ann", "0"], false, None);
    let saved = snapshot(path);
    let page = check(&mut reader, &link, "not_paid");
    assert_eq!(page["purchase"]["orders"], 1);
    let terms = link["params"]["arguments"]["purchase"]["offers"].as_array_mut().unwrap();
    terms.retain(|v| !v.as_str().unwrap().starts_with('#'));
    assert_eq!(terms.len(), 1);
    assert_eq!(check(&mut reader, &link, "unknown")["purchase"]["reason"], "changed_terms");
    assert_eq!(snapshot(path), saved);
}
