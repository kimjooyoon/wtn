use super::*;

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
    let got = peer.visit(link, Value::Null);
    let page = &got["structuredContent"];
    let p = &page["purchase"];
    assert_eq!(p["payment"], expect, "{got}");
    assert_eq!(p["content"], "unchecked");
    assert_eq!(p["submission"], "unproven");
    assert_eq!(p["funding"], "unverified");
    assert_eq!(p["retry_payment"], false);
    assert!(links(&got)["review"].is_null());
    page.clone()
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

#[test]
fn approved_routes_follow_paid_dependencies_and_bind_the_review() {
    let dir = market("approved");
    let path = &dir.0;
    let catalog = "product a by bob gives fields cost=7\nproduct b by cal takes fields gives report cost=5\nneed task by ann wants report\nneed other by ann wants report\n";
    let deals = "deposit ann 100\ndeposit bob 100\ndeposit cal 100\ndeposit eve 100\n";
    fs::write(path.join(FILES[0]), catalog).unwrap();
    fs::write(path.join(FILES[1]), deals).unwrap();
    let host = Host::open(path);
    let mut buyer = host.client(path, None, &["--buyer", "ann", "30"], true, Some(1));
    let mut pick = json!({"needs":["task","other","task"],"pick":{"payer":"ann","sellers":["cal","bob","bob"],"reserve":76,"max_cost":12,"max_stake":12,"search_approved":true},"since":"start"});
    let prior = call(&mut buyer, "quotes", pick.clone());
    let review = links(&prior)["review"].clone();
    assert_eq!(review["requires_review"], true, "{prior}");
    let mixed = format!("{catalog}product cheaper by eve gives fields cost=4\n");
    fs::write(path.join(FILES[0]), mixed).unwrap();
    let saved = snapshot(path);
    let first = buyer.visit(&links(&prior)["poll"], Value::Null);
    let q = &first["structuredContent"];
    assert_eq!(q["eligible"], 2, "{first}");
    assert_eq!(q["winner"]["offers"], json!(["offer task.a ann 7 bob", "offer task.b ann 5 cal"]));
    assert_ne!(q["winner"]["quote_id"], prior["structuredContent"]["winner"]["quote_id"]);
    let receipt = recovery(&first);
    let buy = &links(&first)["review"];
    assert_eq!(buyer.visit(&links(&first)["poll"], Value::Null)["structuredContent"]["unchanged"], true);
    let mut normal = pick.clone();
    normal["pick"].as_object_mut().unwrap().remove("search_approved");
    assert_eq!(call(&mut buyer, "quotes", normal)["structuredContent"]["eligible"], 0);
    pick["pick"]["sellers"] = json!(["bob", "cal", "eve"]);
    assert_eq!(call(&mut buyer, "quotes", pick.clone())["structuredContent"]["winner"]["cost"], 9);
    pick["pick"]["sellers"] = json!(["bob", "cal"]);
    assert_eq!(call(&mut buyer, "quotes", pick.clone())["structuredContent"]["winner"], q["winner"]);
    for (field, n) in [("reserve", 77), ("max_stake", 11), ("max_cost", 11)] {
        let mut tight = pick.clone();
        tight["pick"][field] = n.into();
        assert!(links(&call(&mut buyer, "quotes", tight))["review"].is_null());
    }
    assert_eq!(buyer.visit(&review, Value::Null)["isError"], true);
    for (field, v) in [
        ("/reserve", json!(0)),
        ("/approved/max_cost", json!(30)),
        ("/approved/sellers", json!(["bob", "cal", "dan"])),
        ("/sellers", json!(["bob", "cal", "eve"])),
    ] {
        let mut altered = q["guard"].clone();
        *altered.pointer_mut(field).unwrap() = v;
        assert_eq!(buyer.visit(buy, json!({"guard":altered}))["isError"], true);
    }
    let mut wrong = buy.clone();
    wrong["params"]["arguments"].as_object_mut().unwrap().remove("guard");
    assert_eq!(buyer.visit(&wrong, Value::Null)["isError"], true);
    let mut next = host.client(path, None, &["--buyer", "ann", "30"], true, Some(1));
    assert_eq!(next.visit(buy, Value::Null)["isError"], true);
    let refreshed = next.visit(&links(&first)["poll"], Value::Null);
    assert_ne!(refreshed["structuredContent"]["winner"]["quote_id"], q["winner"]["quote_id"]);
    assert_eq!(refreshed["structuredContent"]["winner"]["offers"], q["winner"]["offers"]);
    assert_eq!(snapshot(path), saved);
    let paid = buyer.visit(buy, Value::Null);
    assert_eq!(paid["structuredContent"]["buyer_remaining"], 6, "{paid}");
    let saved = snapshot(path);
    assert_eq!(buyer.visit(buy, Value::Null)["isError"], true);
    let mut reader = host.client(path, None, &["--ledger-buyer", "ann", "0"], false, Some(1));
    assert_eq!(check(&mut reader, &receipt, "not_paid")["purchase"]["orders"], 2);
    assert_eq!(snapshot(path), saved);
}

#[test]
fn approved_purchase_recovers_verified_terms_at_zero_allowance() {
    let dir = market("approved-receipts");
    let path = &dir.0;
    fixture(path, 2);
    let host = Host::open(path);
    let opts = ["--ledger-buyer", "mina", "10"];
    let mut buyer = host.client(path, None, &opts, false, None);
    let pick = json!({"needs":["kit"],"pick":{"payer":"mina","sellers":["mill"],"reserve":0,"max_cost":10,"max_stake":0,"search_approved":true}});
    let old = call(&mut buyer, "quotes", pick.clone());
    let mut file = fs::OpenOptions::new().append(true).open(path.join(FILES[1])).unwrap();
    writeln!(file, "deposit cal 5").unwrap();
    let saved = snapshot(path);
    assert_eq!(buyer.visit(&links(&old)["review"], Value::Null)["isError"], true);
    assert_eq!(snapshot(path), saved);
    let quote = call(&mut buyer, "quotes", pick);
    let mut link = recovery(&quote);
    assert_eq!(link["params"]["arguments"]["purchase"]["v"], 2);
    buyer.submit(&links(&quote)["review"], Value::Null);
    drop(buyer);
    let mut seller = host.client(path, None, &["--as", "mill"], true, None);
    for (id, text) in [("kit.p00", "p00"), ("kit.p01", "p01")] {
        let got = call(&mut seller, "give", json!({"id":id,"text":text}));
        assert!(got["structuredContent"]["receipt"].is_string(), "{got}");
    }
    let mut reader = host.client(path, None, &["--buyer", "mina", "0"], true, None);
    let saved = snapshot(path);
    let verified = check(&mut reader, &link, "paid");
    assert_eq!(verified["purchase"]["quote_id"], quote["structuredContent"]["winner"]["quote_id"]);
    link["params"]["arguments"]["purchase"]["approval"] = "0".repeat(64).into();
    assert_eq!(check(&mut reader, &link, "unknown")["purchase"]["reason"], "changed_terms");
    assert_eq!(snapshot(path), saved);
}

#[test]
fn approved_sellers_only_apply_to_new_paid_steps() {
    let dir = market("approved-steps");
    let path = &dir.0;
    let catalog = "product a by eve gives held cost=5\nproduct b by eve gives gift cost=0\nproduct c by ann gives own cost=4\nproduct d by bob takes held gift own gives report cost=7\nproduct e by eve gives report cost=3\nneed task by ann wants report\n";
    fs::write(path.join(FILES[0]), catalog).unwrap();
    fs::write(path.join(FILES[1]), "deposit ann 100\ndeposit bob 100\ndeposit eve 100\noffer task.a ann 5 eve\n")
        .unwrap();
    let mut buyer = Peer::open(path, &["--buyer", "ann", "14"], false, None);
    let pick = json!({"needs":["task"],"pick":{"payer":"ann","sellers":["bob"],"reserve":0,"max_cost":7,"max_stake":7,"search_approved":true}});
    let first = call(&mut buyer, "quotes", pick.clone());
    assert_eq!(first["structuredContent"]["winner"]["cost"], 7, "{first}");
    let saved = snapshot(path);
    for role in [["--buyer", "eve", "14"], ["--buyer", "ann", "15"], ["--ledger-buyer", "ann", "14"]] {
        let mut wrong = Peer::open(path, &role, false, None);
        assert_eq!(wrong.visit(&links(&first)["review"], Value::Null)["isError"], true);
    }
    assert_eq!(snapshot(path), saved);
    fs::write(path.join(FILES[0]), format!("{catalog}retract d by bob\n")).unwrap();
    let saved = snapshot(path);
    assert_eq!(buyer.visit(&links(&first)["review"], Value::Null)["isError"], true);
    let missing = call(&mut buyer, "quotes", pick);
    assert_eq!(missing["structuredContent"]["eligible"], 0);
    assert!(links(&missing)["review"].is_null());
    assert_eq!(snapshot(path), saved);
}

#[test]
fn exceeding_approved_checks_never_recommends_a_partial_winner() {
    let dir = market("approved-bounds");
    let path = &dir.0;
    let mut catalog =
        "product okay by bob gives standard cost=7\nneed best by ann wants standard\nneed larger by ann wants fields\n"
            .to_string();
    for i in 0..8193 {
        catalog.push_str(&format!("product p{i} by eve gives fields cost=4\n"));
    }
    fs::write(path.join(FILES[0]), catalog).unwrap();
    fs::write(path.join(FILES[1]), "deposit ann 100\ndeposit bob 100\ndeposit eve 100\n").unwrap();
    let mut buyer = Peer::open(path, &["--buyer", "ann", "14"], true, None);
    let pick = json!({"needs":["best","larger"],"pick":{"payer":"ann","sellers":["bob"],"reserve":0,"max_cost":7,"max_stake":7,"search_approved":true}});
    let saved = snapshot(path);
    let reply = call(&mut buyer, "quotes", pick);
    assert_eq!(reply["structuredContent"]["incomplete"], true, "{reply}");
    assert!(reply["structuredContent"]["winner"].is_null() && links(&reply)["review"].is_null());
    assert_eq!(snapshot(path), saved);
}

fn mixed_products(takes: &str) -> (String, String, String) {
    let x = format!("sha256-{}", deals::hash(b"x"));
    let y = format!("sha256-{}", deals::hash(b"y"));
    let products = format!(
        "product jx by bob {takes}gives {x} auxx cost=3\nproduct ex by bob {takes}gives {x} cost=4\nproduct jy by bob {takes}gives {y} auxy cost=4\nproduct ey by bob {takes}gives {y} cost=6\n"
    );
    (products, x, y)
}

#[test]
fn approved_mixed_routes_recheck_each_funding_constraint_before_append() {
    let dir = market("funded");
    let path = &dir.0;
    let (goods, x, y) = mixed_products("");
    let catalog = format!("{goods}need n by ann wants {x} {y} cost<=10\nneed m by ann wants {x} {y} cost<=8\n");
    fs::write(path.join(FILES[0]), &catalog).unwrap();
    fs::write(path.join(FILES[1]), "deposit ann 13\ndeposit bob 120\n").unwrap();
    let host = Host::open(path);
    let mut buyer = host.client(path, None, &["--ledger-buyer", "ann", "12"], true, Some(1));
    let pick = json!({"needs":["n","m","n"],"pick":{"payer":"ann","sellers":["bob"],"reserve":1,"max_cost":9,"max_stake":3,"search_approved":true},"since":"start"});
    let saved = snapshot(path);
    let first = call(&mut buyer, "quotes", pick.clone());
    let answer = &first["structuredContent"];
    assert_eq!(answer["eligible"], 1, "{first}");
    let reviewed: Vec<String> = serde_json::from_value(answer["winner"]["offers"].clone()).unwrap();
    let mut sorted = reviewed.clone();
    sorted.sort();
    assert_eq!(sorted, [format!("offer n.ey ann 6 bob {y}"), "offer n.jx ann 3 bob".into()]);
    assert_eq!(answer["guard"]["stake"], 3);
    assert_eq!(answer["guard"]["cost"], 9);
    for (key, value) in [("max_cost", 8), ("max_stake", 2), ("reserve", 2)] {
        let mut tight = pick.clone();
        tight["pick"][key] = value.into();
        tight["since"] = answer["revision"].clone();
        let miss = call(&mut buyer, "quotes", tight);
        assert_eq!(miss["structuredContent"]["eligible"], 0, "{miss}");
        assert!(links(&miss)["review"].is_null());
    }
    let mut wide = pick.clone();
    wide["pick"]["max_stake"] = 4.into();
    let next = call(&mut buyer, "quotes", wide);
    assert_eq!(next["structuredContent"]["eligible"], 2);
    assert_eq!(next["structuredContent"]["winner"]["cost"], 8);
    assert_eq!(next["structuredContent"]["winner"]["stake"], 4);
    let review = &links(&first)["review"];
    let mut other = Peer::open(path, &["--buyer", "ann", "11"], false, None);
    assert_eq!(call(&mut other, "quotes", pick.clone())["structuredContent"]["eligible"], 0);
    assert_eq!(call(&mut buyer, "quotes", pick.clone())["structuredContent"], *answer);
    assert_eq!(snapshot(path), saved);
    fs::write(path.join(FILES[0]), format!("{catalog}retract ey by bob\n")).unwrap();
    let saved = snapshot(path);
    assert_eq!(buyer.visit(review, Value::Null)["isError"], true);
    assert_eq!(call(&mut buyer, "quotes", pick.clone())["structuredContent"]["eligible"], 0);
    assert_eq!(snapshot(path), saved);
    fs::write(path.join(FILES[0]), &catalog).unwrap();
    let fresh = call(&mut buyer, "quotes", pick);
    assert_eq!(fresh["structuredContent"]["winner"]["offers"], answer["winner"]["offers"]);
    let review = &links(&fresh)["review"];
    let paid = buyer.visit(review, Value::Null);
    assert_eq!(paid["structuredContent"]["buyer_remaining"], 0, "{paid}");
    let saved = snapshot(path);
    assert_eq!(buyer.visit(review, Value::Null)["isError"], true);
    assert_eq!(snapshot(path), saved);
    assert_eq!(
        fs::read_to_string(path.join(FILES[1])).unwrap(),
        format!("deposit ann 13\ndeposit bob 120\n{}\n", reviewed.join("\n"))
    );
}

#[test]
fn approved_funding_counts_shared_inputs_once_and_honors_holdings() {
    let dir = market("funded-shared");
    let path = &dir.0;
    let (goods, x, y) = mixed_products("takes start ");
    fs::write(
        path.join(FILES[0]),
        format!("product s by cal gives start cost=3\n{goods}need n by ann wants {x} {y} cost<=13\n"),
    )
    .unwrap();
    let ledger = "deposit ann 100\ndeposit cal 120\ndeposit bob 120\n";
    for held in [false, true] {
        let extra = if held { "offer n.s ann 3 cal\n" } else { "" };
        fs::write(path.join(FILES[1]), format!("{ledger}{extra}")).unwrap();
        let left = if held { "12" } else { "18" };
        let mut buyer = Peer::open(path, &["--buyer", "ann", left], false, None);
        let pick = json!({"needs":["n"],"pick":{"payer":"ann","sellers":["bob","cal"],"reserve":1,"max_cost":12,"max_stake":7,"search_approved":true}});
        let saved = snapshot(path);
        let reply = call(&mut buyer, "quotes", pick);
        let winner = &reply["structuredContent"]["winner"];
        assert_eq!(winner["cost"], if held { 8 } else { 11 }, "{reply}");
        assert_eq!(winner["stake"], if held { 4 } else { 7 });
        assert_eq!(winner["offers"].as_array().unwrap().len(), if held { 2 } else { 3 });
        assert_eq!(saved, snapshot(path));
    }
}

#[test]
fn approved_alternative_limit_never_publishes_a_partial_pick() {
    let dir = market("funded-bound");
    let path = &dir.0;
    let x = format!("sha256-{}", deals::hash(b"x"));
    let mut goods = format!(
        "product exact by bob gives {x} cost=5\nneed small by ann wants {x}\nproduct safe by bob gives single cost=3\nneed easy by ann wants single\n"
    );
    for i in 0..65 {
        goods.push_str(&format!("product p{i} by bob gives {x} aux{i} cost=4\n"));
    }
    fs::write(path.join(FILES[0]), goods).unwrap();
    fs::write(path.join(FILES[1]), "deposit ann 100\ndeposit bob 120\n").unwrap();
    let mut buyer = Peer::open(path, &["--buyer", "ann", "100"], true, None);
    let saved = snapshot(path);
    let ask = json!({"needs":["easy","small"],"pick":{"payer":"ann","sellers":["bob"],"reserve":0,"max_cost":5,"max_stake":3,"search_approved":true}});
    let reply = call(&mut buyer, "quotes", ask);
    assert_eq!(reply["structuredContent"]["incomplete"], true, "{reply}");
    assert!(reply["structuredContent"]["winner"].is_null() && links(&reply)["review"].is_null());
    assert_eq!(saved, snapshot(path));
}
