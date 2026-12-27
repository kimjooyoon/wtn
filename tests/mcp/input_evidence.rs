use super::*;

fn condition(rules: bool, value: &str) -> String {
    if rules {
        format!("check-{}", deals::hash(format!("has {value}").as_bytes()))
    } else {
        format!("sha256-{}", deals::hash(value.as_bytes()))
    }
}

fn prior(want: &str, route: usize, value: &str) -> (String, String) {
    let gives = match route {
        3 => format!("{want} label"),
        4 => format!("label {want}"),
        _ => want.to_string(),
    };
    let products = format!(
        "product part by cat gives {gives} cost=10\nproduct use by bob takes {want} gives summary cost=10\nneed n by ann wants summary cost<=30\n"
    );
    let mut ledger = String::from(
        "deposit ann 100\ndeposit cat 100\ndeposit bob 100\njudge judy\ncheck 6861732078\ncheck 6861732079\noffer n.part ann 10 cat",
    );
    let hex = lines::to_hex(value.as_bytes());
    if (2..=4).contains(&route) {
        ledger.push_str(&format!("\nclaim n.part cat {hex}\naccept n.part ann\n"));
    } else {
        let proof = if route == 5 { want.to_string() } else { condition(route == 1, value) };
        ledger.push_str(&format!(" {proof}\n"));
        if route != 5 || value == "x" {
            ledger.push_str(&format!("prove n.part cat {hex}\n"));
        }
    }
    (products, ledger)
}

fn review(buyer: &mut Peer, search: bool) -> Value {
    if search {
        call(
            buyer,
            "quotes",
            json!({"needs":["n"],"pick":{"payer":"ann","sellers":["bob"],"reserve":0,"max_cost":10,"max_stake":10,"search_approved":true}}),
        )
    } else {
        call(buyer, "quote", json!({"need":"n"}))
    }
}

const ORDER: &str = "offer n.use ann 10 bob\n";

#[test]
fn buyer_supplied_inputs_do_not_consume_or_replace_an_irrelevant_order() {
    let dir = market("provided-proof");
    let path = &dir.0;
    let want = condition(false, "x");
    let (products, ledger) = prior(&want, 2, "y");
    let products = products.replace("wants summary", &format!("has {want} wants summary"));
    fs::write(path.join(FILES[0]), products).unwrap();
    fs::write(path.join(FILES[1]), &ledger).unwrap();
    let saved = snapshot(path);
    let mut buyer = Peer::open(path, &["--buyer", "ann", "100"], true, None);
    let row = review(&mut buyer, false);
    assert_eq!(row["structuredContent"]["offers"], json!([ORDER.trim()]), "{row}");
    assert_eq!(snapshot(path), saved);
    let placed = buyer.visit(&links(&row)["review"], Value::Null);
    assert_eq!(placed["structuredContent"]["buyer_remaining"], 80, "{placed}");
    drop(buyer);
    let mut maker = Peer::open(path, &["--as", "bob"], true, None);
    let next = call(&mut maker, "next", json!({"who":"bob"}));
    let steps = next["structuredContent"]["instructions"].to_string();
    assert!(steps.contains("give n.use") && !steps.contains("n.part"), "{next}");
    assert_eq!(fs::read_to_string(path.join(FILES[1])).unwrap(), format!("{ledger}{ORDER}"));
}

#[test]
fn only_a_verified_dependency_allows_review_purchase_and_work_after_restart() {
    let mut counts = [0; 4];
    for modern in [false, true] {
        for search in [false, true] {
            for rules in [false, true] {
                let want = condition(rules, "x");
                for route in 0..6 {
                    let mut stale = Value::Null;
                    for value in ["x", "y"] {
                        let dir = market("evidence");
                        let path = &dir.0;
                        let (products, ledger) = prior(&want, route, value);
                        fs::write(path.join(FILES[0]), products).unwrap();
                        fs::write(path.join(FILES[1]), &ledger).unwrap();
                        let saved = snapshot(path);
                        let mut buyer = Peer::open(path, &["--buyer", "ann", "100"], modern, None);
                        let result = review(&mut buyer, search);
                        let action = &links(&result)["review"];
                        let good = value == "x";
                        let reason = if route == 5 { "input_pending n.part" } else { "input_mismatch n.part" };
                        assert_eq!(snapshot(path), saved);
                        if good {
                            let body = &result["structuredContent"];
                            let row = if search { &body["winner"] } else { body };
                            assert_eq!(row["offers"], json!([ORDER.trim()]), "{result}");
                            assert_eq!(action["requires_review"], true, "{result}");
                            stale = action.clone();
                            let buy = buyer.visit(action, Value::Null);
                            assert_eq!(buy["structuredContent"]["buyer_remaining"], 80, "{buy}");
                            assert_eq!(fs::read_to_string(path.join(FILES[1])).unwrap(), format!("{ledger}{ORDER}"));
                            counts[usize::from(route != 5 && route != usize::from(rules))] += 1;
                        } else {
                            assert!(action.is_null(), "{result}");
                            if search {
                                let (code, order) = reason.split_once(' ').unwrap();
                                let block = json!({"need":"n","reason":code,"order":order});
                                assert_eq!(result["structuredContent"]["blocked_input"], block, "{result}");
                            } else {
                                assert!(result.to_string().contains(reason), "{result}");
                            }
                            let buy = buyer.visit(&stale, Value::Null);
                            assert_eq!(buy["isError"], true, "{buy}");
                            assert_eq!(snapshot(path), saved);
                            fs::write(path.join(FILES[1]), format!("{ledger}{ORDER}")).unwrap();
                            counts[2 + usize::from(route == 5)] += 1;
                        }
                        drop(buyer);
                        let saved = snapshot(path);
                        for _ in 0..2 {
                            let mut maker = Peer::open(path, &["--as", "bob"], modern, None);
                            let next = call(&mut maker, "next", json!({"who":"bob"}));
                            let steps = next["structuredContent"]["instructions"].to_string();
                            assert_eq!(steps.contains("read n.part"), good, "{next}");
                            assert_eq!(steps.contains("give n.use"), good, "{next}");
                            assert!(good || steps.contains(reason), "{next}");
                            assert_eq!(call(&mut maker, "audit", json!({}))["structuredContent"]["adds_up"], true);
                        }
                        assert_eq!(snapshot(path), saved);
                    }
                }
            }
        }
    }
    assert_eq!(counts, [16, 32, 40, 8]);
}

#[test]
fn requesting_a_foreign_plan_cannot_probe_paid_content() {
    let dir = market("input-authority");
    let path = &dir.0;
    for value in ["x", "y"] {
        let (products, ledger) = prior(&condition(false, "x"), 2, value);
        fs::write(path.join(FILES[0]), products).unwrap();
        fs::write(path.join(FILES[1]), &ledger).unwrap();
        let mut outsider = Peer::open(path, &["--as", "eve"], true, None);
        let result = review(&mut outsider, false);
        assert!(result.to_string().contains("input_pending n.part"), "{result}");
        drop(outsider);
        fs::write(path.join(FILES[1]), format!("{ledger}{ORDER}")).unwrap();
        let mut outsider = Peer::open(path, &["--as", "eve"], true, None);
        let next = call(&mut outsider, "next", json!({"who":"bob"}));
        assert!(!next.to_string().contains("input_mismatch") && !next.to_string().contains("give n.use"), "{next}");
    }
}
