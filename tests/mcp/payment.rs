use super::*;

fn call(peer: &mut Peer, tool: &str, args: Value) -> Value {
    let mut meta = peer.root["start"]["params"]["_meta"].clone();
    meta.as_object_mut().unwrap().remove("io.github.kimjooyoon/toolNames");
    peer.visit(&json!({"method":"tools/call","params":{"name":tool,"arguments":args,"_meta":meta}}), Value::Null)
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
