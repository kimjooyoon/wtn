use super::*;

#[test]
fn selected_supply_keeps_the_singleton_proof_in_the_review() {
    for x in [format!("sha256-{}", deals::hash(b"x")), format!("check-{}", deals::hash(b"has x"))] {
        for goals in ["y z", "z y"] {
            let dir = market("bound-selected");
            let path = &dir.0;
            let products = format!(
                "product pair by bob gives {x} y cost=4\nproduct convert by cy takes {x} gives z cost=2\nproduct solo by sam gives {x} cost=3\nneed n by ann wants {goals} cost<=9\n"
            );
            fs::write(path.join(FILES[0]), products).unwrap();
            fs::write(
                path.join(FILES[1]),
                "deposit ann 18\ndeposit bob 40\ndeposit cy 40\ndeposit sam 40\njudge judy\ncheck 6861732078\n",
            )
            .unwrap();
            let saved = snapshot(path);
            let mut buyer = Peer::open(path, &["--buyer", "ann", "18"], false, None);
            let quote = call(&mut buyer, "quote", json!({"need":"n"}));
            let mut offers = [
                format!("offer n.solo ann 3 sam {x}"),
                "offer n.convert ann 2 cy".into(),
                "offer n.pair ann 4 bob".into(),
            ];
            if goals == "z y" {
                offers.rotate_right(1);
            }
            let offers = json!(offers);
            assert_eq!(quote["structuredContent"]["offers"], offers, "{quote}");
            assert_eq!(quote["structuredContent"]["cost"], 9);
            assert_eq!(quote["structuredContent"]["stake"], 6);
            let pick = json!({"needs":["n"],"pick":{"payer":"ann","sellers":["bob","cy","sam"],"reserve":0,"max_cost":9,"max_stake":9,"search_approved":true}});
            let review = call(&mut buyer, "quotes", pick.clone());
            assert_eq!(review["structuredContent"]["winner"]["offers"], offers, "{review}");
            let mut denied = pick;
            denied["pick"]["sellers"] = json!(["bob", "cy"]);
            assert!(links(&call(&mut buyer, "quotes", denied))["review"].is_null());
            assert_eq!(snapshot(path), saved);
        }
    }
}

#[test]
fn selected_supply_preserves_funding_and_requires_a_current_review() {
    for (cash, targets) in [(12, "y z"), (18, "y z"), (12, "z y"), (18, "z y")] {
        let dir = market("selected-supply");
        let path = &dir.0;
        let products = "product pair by bob gives x y cost=4\nproduct convert by cy takes x gives z cost=2\n";
        let ledger = format!("deposit ann {cash}\ndeposit bob 40\ndeposit cy 40\ndeposit sam 40\n");
        let initial = format!("product old by sam gives y z cost=5\nneed n by ann wants {targets} cost<=9\n");
        fs::write(path.join(FILES[0]), &initial).unwrap();
        fs::write(path.join(FILES[1]), &ledger).unwrap();
        let mut buyer = Peer::open(path, &["--buyer", "ann", "18"], false, None);
        let mut pick = json!({"needs":["n"],"pick":{"payer":"ann","sellers":["bob","cy","sam"],"reserve":0,"max_cost":9,"max_stake":9}});
        let prior = call(&mut buyer, "quotes", pick.clone());
        assert_eq!(prior["structuredContent"]["winner"]["cost"], 5, "{prior}");
        let next = format!("{initial}retract old by sam\n{products}");
        fs::write(path.join(FILES[0]), &next).unwrap();
        let saved = snapshot(path);
        assert_eq!(buyer.visit(&links(&prior)["review"], Value::Null)["isError"], true);
        assert_eq!(snapshot(path), saved);
        pick["pick"]["search_approved"] = true.into();
        let bound = call(&mut buyer, "quotes", pick.clone());
        assert_eq!(bound["structuredContent"]["winner"]["cost"], 6, "{bound}");
        fs::write(path.join(FILES[0]), format!("{next}product solo by sam gives x cost=3\n")).unwrap();
        let saved = snapshot(path);
        assert_eq!(buyer.visit(&links(&bound)["review"], Value::Null)["isError"], true);
        for search in [false, true] {
            pick["pick"]["search_approved"] = search.into();
            let current = call(&mut buyer, "quotes", pick.clone());
            let winner = &current["structuredContent"]["winner"];
            assert_eq!(winner["offers"], bound["structuredContent"]["winner"]["offers"]);
            if search {
                assert_ne!(winner["quote_id"], bound["structuredContent"]["winner"]["quote_id"]);
            }
            assert_eq!(winner["offers"], json!(["offer n.pair ann 4 bob", "offer n.convert ann 2 cy"]), "{current}");
            assert_eq!(winner["cost"], 6);
            assert_eq!(winner["stake"], 6);
            assert_eq!(links(&current)["review"]["requires_review"], true);
        }
        let mut tight = pick.clone();
        tight["pick"]["reserve"] = (cash - 11).into();
        assert!(links(&call(&mut buyer, "quotes", tight))["review"].is_null());
        let mut denied = pick.clone();
        denied["pick"]["sellers"] = json!(["sam", "cy"]);
        assert!(links(&call(&mut buyer, "quotes", denied))["review"].is_null());
        let current = call(&mut buyer, "quotes", pick);
        let review = &links(&current)["review"];
        assert_eq!(snapshot(path), saved);
        let placed = buyer.visit(review, Value::Null);
        assert_eq!(placed["structuredContent"]["buyer_remaining"], 6, "{placed}");
        let stored = fs::read_to_string(path.join(FILES[1])).unwrap();
        assert_eq!(stored, format!("{ledger}offer n.pair ann 4 bob\noffer n.convert ann 2 cy\n"));
        let saved = snapshot(path);
        assert_eq!(buyer.visit(review, Value::Null)["isError"], true);
        assert_eq!(snapshot(path), saved);
    }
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
