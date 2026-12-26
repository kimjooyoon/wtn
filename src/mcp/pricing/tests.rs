use super::*;

#[test]
fn covered_prices_match_a_fresh_search() {
    let rewards = [15, 9, 9, 2, 1];
    for floor in 0..=16 {
        for limit in 1..=6 {
            let mut sum = 0;
            let totals = rewards
                .iter()
                .copied()
                .take(limit)
                .take_while(|&v| v > floor)
                .map(|v| {
                    sum += v;
                    sum
                })
                .collect();
            let curve = RewardCurve { marker: deals::Ledger::default().exact_marker("m"), floor, limit, totals };
            for price in 0..=16 {
                for n in 1..=6 {
                    if curve.covers(price, n) {
                        let best = &curve.totals[..n.min(curve.totals.len())];
                        let expected =
                            rewards.iter().take(n).filter(|&&v| v > price).fold((0, 0), |(k, s), v| (k + 1, s + v));
                        assert_eq!(profitable_prefix(best, price), expected);
                    }
                }
            }
        }
    }
}

#[test]
fn maker_prices_reuse_only_matching_revisions_and_bound_history() {
    let mut ledger = deals::Ledger::default();
    let hash = format!("sha256-{}", deals::hash(b"x"));
    ledger.add(0, "deposit p 500").unwrap();
    ledger.add(0, &format!("offer src p 10 {hash}")).unwrap();
    ledger.add(0, "prove src m 78").unwrap();
    ledger.add(0, &format!("offer a p 20 {hash}")).unwrap();
    ledger.add(0, &format!("offer b p 30 m {hash}")).unwrap();
    ledger.settle();
    let mut curves = MarketCurves::default();
    let first = curves.get(&ledger, "one", "m", 20, 1).marker.clone();
    for i in 1..8 {
        assert!(curves.get(&ledger, "one", &format!("r{i}"), 0, 512).totals.is_empty());
    }
    assert_eq!(curves.get(&ledger, "one", "m", 20, 1).marker, first);
    assert_eq!(curves.get(&ledger, "one", "m", 0, 512).totals, [28, 47]);
    let saved = curves.get(&ledger, "one", "r1", 0, 512).marker.clone();
    assert!(curves.get(&ledger, "one", "r8", 0, 512).totals.is_empty());
    assert_eq!(curves.get(&ledger, "one", "r1", 0, 512).marker, saved);
    for i in 9..24 {
        assert!(curves.get(&ledger, "one", &format!("r{i}"), 0, 512).totals.is_empty());
        assert_eq!(curves.rows.len(), 8);
    }
    assert_eq!(curves.get(&ledger, "one", "m", 0, 512).totals, [28, 47]);
    assert!(curves.get(&ledger, "one", "other", 0, 512).totals.is_empty());
    ledger.add(0, "cancel b p").unwrap();
    ledger.settle();
    assert_eq!(curves.get(&ledger, "two", "m", 0, 512).totals, [19]);
    assert_eq!(curves.rows.len(), 1);
    ledger.add(0, "cancel a p").unwrap();
    ledger.settle();
    assert!(curves.get(&ledger, "three", "m", 0, 512).totals.is_empty());
}

#[test]
fn router_shares_market_prices_but_retained_prices_follow_their_own_set() {
    let dir = std::env::temp_dir().join(format!("wtn-market-curve-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let hash = format!("sha256-{}", deals::hash(b"x"));
    let text =
        format!("deposit p 500\noffer src p 10 {hash}\nprove src m 78\noffer a p 20 {hash}\noffer b p 30 m {hash}\n");
    std::fs::write(&path, &text).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut sessions: [Session; 2] =
        std::array::from_fn(|i| Session { ready: true, slot: Some(i as u8), ..Session::default() });
    let mut cache = RouterCache::default();
    let mut ask = |slot: usize, name: &str, args: Value| {
        let request = json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":name,"arguments":args,"_meta":{"io.github.kimjooyoon/session":slot}}});
        reply(&mut market, Some("m"), false, &mut sessions, &mut cache, request).unwrap()["result"].take()
    };
    let costs = json!({"who":"m","costs":"curve","limit":512});
    let mut retained = Vec::new();
    for (i, id) in ["a", "b"].into_iter().enumerate() {
        let preview =
            ask(i, "reuse_exact", json!({"candidates":[id],"prepare":true,"retain":true,"unit_cost":0,"min_margin":1}));
        let mut query = costs.clone();
        query["resume"] = preview["structuredContent"]["resume"].clone();
        assert!(query["resume"].is_string());
        retained.push(query);
    }
    for (i, expected) in [19, 28].into_iter().enumerate() {
        assert_eq!(ask(i, "reuse_costs", costs.clone())["structuredContent"]["totals"], json!([28, 47]));
        assert_eq!(ask(i, "reuse_costs", retained[i].clone())["structuredContent"]["totals"], json!([expected]));
        assert_eq!(ask(i, "reuse_costs", retained[1 - i].clone())["isError"], true);
        let mut ceiling = retained[i].clone();
        ceiling["costs"] = json!("ceiling");
        assert_eq!(ask(i, "reuse_costs", ceiling.clone())["structuredContent"]["max_unit_cost"], expected - 1);
        ceiling["min_margin"] = json!([expected, expected + 1, 0]);
        assert_eq!(
            ask(i, "reuse_costs", ceiling.clone())["structuredContent"]["max_unit_cost"],
            json!([0, null, expected - 1])
        );
        assert_eq!(ask(1 - i, "reuse_costs", ceiling)["isError"], true);
    }
    std::fs::write(&path, format!("{text}cancel b p\n")).unwrap();
    assert_eq!(ask(1, "reuse_costs", costs.clone())["structuredContent"]["totals"], json!([19]));
    assert_eq!(ask(1, "reuse_costs", retained[1].clone())["structuredContent"]["totals"], json!([]));
    retained[1]["costs"] = json!("ceiling");
    let empty = ask(1, "reuse_costs", retained[1].clone());
    assert_eq!(empty["structuredContent"].get("max_unit_cost"), Some(&Value::Null));
    assert_eq!(ask(0, "reuse_costs", json!({"who":"rival","costs":"curve"}))["structuredContent"]["totals"], json!([]));
    assert_eq!(ask(0, "reuse_costs", costs)["structuredContent"]["totals"], json!([19]));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn retained_prefix_stays_shared_across_repricing_and_rebuilds() {
    let prefix = "한".repeat(165);
    let mut ledger = deals::Ledger::default();
    let proof = format!("sha256-{}", deals::hash(b"x"));
    for event in ["deposit p 1000", &format!("offer src p 10 {proof}"), "prove src m 78"] {
        ledger.add(0, event).unwrap();
    }
    let mut set = Arrivals {
        prefix: prefix.clone(),
        ids: Rc::new(RetainedIds::Names(vec!["1".into(), "1가".into(), "2".into()])),
        ..Default::default()
    };
    for suffix in ["1가", "2"] {
        ledger.add(0, &format!("offer {prefix}{suffix} p 20 {proof}")).unwrap();
    }
    let rank = |set: &mut Arrivals, l: &deals::Ledger, rev: &str| {
        set.rank(l, rev, "m").map(|id| id.resolve(&mut lines::Name::default()).to_string()).collect::<Vec<_>>()
    };
    let first = rank(&mut set, &ledger, "one");
    assert_eq!(first, [format!("{prefix}1가"), format!("{prefix}2")]);
    assert_eq!(rank(&mut set, &ledger, "one"), first);
    ledger.add(0, &format!("cancel {prefix}1가 p")).unwrap();
    ledger.add(0, &format!("offer {prefix}1 p 40 {proof}")).unwrap();
    assert_eq!(rank(&mut set, &ledger, "two"), [format!("{prefix}1"), format!("{prefix}2")]);
    let RetainedIds::Names(ids) = &*set.ids else { panic!() };
    assert_eq!(ids.as_slice(), ["1", "1가", "2"]);
}

#[test]
fn incremental_rewards_match_fresh_prefixes_with_ties_and_changing_prices() {
    let marker = deals::Ledger::default().exact_marker("maker");
    for floor in [0, 5, 20, 99] {
        for limit in [1, 2, 10, 512] {
            let mut curve = RewardCurve { marker: marker.clone(), floor, limit, totals: vec![] };
            let mut rewards = Vec::new();
            for i in 0..530 {
                let value = (i * 37) % 101;
                curve.insert(value);
                rewards.push(value);
                rewards.sort_unstable_by(|a, b| b.cmp(a));
                for price in [0, 5, 20, 42, 100] {
                    for k in [1, limit, 512] {
                        if !curve.covers(price, k) {
                            continue;
                        }
                        let active: Vec<_> = rewards.iter().take(k).copied().take_while(|&v| v > price).collect();
                        assert_eq!(
                            profitable_prefix(&curve.totals[..k.min(curve.totals.len())], price),
                            (active.len(), active.iter().sum())
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn removing_tied_and_displaced_rewards_never_exposes_an_unknown_tail() {
    let marker = deals::Ledger::default().exact_marker("m");
    for limit in 1..=8 {
        for floor in 0..=5 {
            let mut curve = RewardCurve { marker: marker.clone(), floor, limit, totals: vec![] };
            let mut all = vec![];
            for i in 0..300 {
                if i % 5 < 3 || all.is_empty() {
                    let reward = (i * 13 % 9) as u64;
                    curve.insert(reward);
                    all.push(reward);
                } else {
                    let index = if i % 5 == 3 { 0 } else { (i * 17) % all.len() };
                    curve.remove(all.remove(index));
                }
                all.sort_unstable_by(|a, b| b.cmp(a));
                for price in 0..=9 {
                    for k in 1..=10 {
                        if curve.covers(price, k) {
                            let expected = all
                                .iter()
                                .take(k)
                                .take_while(|&&p| p > price)
                                .fold((0, 0), |(n, s), &p| (n + 1, s + p));
                            assert_eq!(profitable_prefix(&curve.totals[..k.min(curve.totals.len())], price), expected);
                        }
                    }
                }
            }
        }
    }
}
