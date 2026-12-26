use super::*;

#[test]
fn demand_retains_only_complete_bounded_ids_and_drops_equal_value_replacements() {
    let dir = std::env::temp_dir().join(format!("wtn-id-retention-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let x = format!("check-{}", deals::hash(b"has x"));
    let y = format!("check-{}", deals::hash(b"has y"));
    let z = format!("check-{}", deals::hash(b"has z"));
    let mut data = format!(
        "check 6861732078\ncheck 6861732079\ncheck 686173207a\ndeposit p 100000\noffer old p 20 m {x}\noffer steady p 15 {y}\n"
    );
    let prefix = "복".repeat(60);
    for i in 0..300 {
        data += &format!("offer {i}{prefix} p 10 {z}\n");
    }
    std::fs::write(&path, &data).unwrap();
    let mut m = Market::connect(dir.to_str().unwrap());
    let ledger = m.deals.read().unwrap();
    let before = ledger.demand_marker("m");
    let mut rank = plan_work(ledger, "m", None, false, false).unwrap();
    let args = json!({"cost":0,"include_ids":true});
    let first = rank.page(ledger, "m", &args, 3).unwrap();
    assert_eq!(first["items"][0]["assigned_ids"], json!(["old"]));
    assert_eq!(first["items"][1]["open_ids"].as_array().unwrap().len(), 300);
    assert!(rank.id_bytes() <= DEMAND_ID_BYTES);
    assert!(rank.rows[1].1.ids.is_none());
    assert_eq!(rank.page(ledger, "m", &args, 3).unwrap(), first);
    writeln!(std::fs::OpenOptions::new().append(true).open(&path).unwrap(), "cancel old p\noffer new p 20 m {x}")
        .unwrap();
    let ledger = m.deals.read().unwrap();
    rank.refresh(ledger, "m", &before, &ledger.demand_marker("m")).unwrap();
    assert!(rank.rows[0].1.ids.is_none());
    assert_eq!(rank.rows[2].1.ids.as_ref().unwrap().open, "steady ");
    let next = rank.page(ledger, "m", &args, 3).unwrap();
    assert_eq!(next["items"][0]["assigned_ids"], json!(["new"]));
    assert_eq!(next, plan_work(ledger, "m", None, false, false).unwrap().page(ledger, "m", &args, 3).unwrap());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn packed_demand_keeps_nonempty_suffixes_at_unicode_boundaries() {
    let stem = "공통-🪐".repeat(16);
    for tails in [["가", "각", "가나"], ["🧪", "🧫", "🧬"], ["", "a", "abcd"], ["a", "", "b"]] {
        let names = tails.map(|tail| format!("{stem}{tail}"));
        let mut list = names.join(" ") + " ";
        let bytes = list.len() + 2 * names.len();
        OrderIds::compact(&mut list);
        let (prefix, suffixes) = OrderIds::parts(&list);
        assert!(!prefix.is_empty());
        assert!(suffixes.split_terminator(' ').all(name));
        assert_eq!(OrderIds::bytes(&list, names.len()), bytes);
        assert_eq!(OrderIds::render(&list, names.len(), false).unwrap(), json!(names));
        assert!(OrderIds::render(&list, 2, true).is_err());
    }
}

#[test]
fn switching_demand_modes_matches_fresh_scans_across_edits_and_actors() {
    for size in [50, 128, 641, 4096] {
        let dir = std::env::temp_dir().join(format!("wtn-demand-modes-{size}-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("market.deals");
        let mut data = String::from("deposit a 1000000\ndeposit b 1000000\n");
        for i in 0..size {
            let rule = format!("has item{i}");
            let proof = format!("check-{}", deals::hash(rule.as_bytes()));
            let (a, b) = if i % 2 == 0 { (100, 2) } else { (40, 40) };
            let id = if size == 641 && i != 1 { format!("{i:0200}") } else { i.to_string() };
            data += &format!("check {}\noffer a{id} a {a} m {proof}\noffer b{id} b {b} {proof}\n", market::hex(&rule));
        }
        std::fs::write(&path, data).unwrap();
        let mut m = Market::connect(dir.to_str().unwrap());
        let mut cache = RouterCache::default();
        let mut first = None;
        for (step, (who, screened, assigned)) in [
            ("m", false, false),
            ("m", true, false),
            ("m", false, false),
            ("m", true, false),
            ("m", true, false),
            ("m", false, false),
            ("m", false, true),
            ("m", false, false),
            ("other", false, true),
            ("other", false, false),
            ("m", true, false),
        ]
        .into_iter()
        .enumerate()
        {
            if step == 4 {
                let proof = deals::hash(b"has item1");
                writeln!(
                    std::fs::OpenOptions::new().append(true).open(&path).unwrap(),
                    "cancel a1 a\noffer replacement a 400 m check-{proof}"
                )
                .unwrap();
            }
            let ledger = m.deals.read().unwrap();
            let mut args = json!({"cost":0,"include_ids":true});
            if screened {
                args["costs"] = json!([0, 1, 38, 39, 99]);
            }
            let demand = cache.demand_rank(ledger, who, screened, assigned, None, DEMAND_LIMIT).unwrap();
            let page = demand.page(ledger, who, &args, DEMAND_LIMIT).unwrap();
            let rank = &demand.rank;
            let mut fresh = plan_work(ledger, who, None, screened, assigned).unwrap();
            assert_eq!(page, fresh.page(ledger, who, &args, DEMAND_LIMIT).unwrap());
            assert!(rank.rows.iter().skip(DEMAND_LIMIT).all(|(_, g)| g.ids.is_none()));
            if step == 0 {
                first = Some(rank.rows.as_ptr());
            } else if step == 2 {
                assert_eq!(first, Some(rank.rows.as_ptr()));
            }
            let alternate = demand.alternate.as_deref();
            if step == 1 {
                assert_eq!(alternate.is_some(), size > 640);
            }
            if step == 4 || step == 8 {
                assert!(alternate.is_none());
            }
            if let Some(other) = alternate {
                assert!(rank.id_bytes() + other.id_bytes() <= DEMAND_ID_BYTES);
                if step == 1 {
                    assert!(other.id_bytes() > 0);
                    assert!(rank.rows.iter().all(|(_, g)| g.ids.is_some()));
                    assert_eq!(other.rows.iter().any(|(_, g)| g.ids.is_none()), size == 641);
                }
            }
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn partial_demand_matches_full_order_and_all_cost_thresholds() {
    for total in [0, 49, 50, 51, 52, 256, 641, 3200] {
        for screened in [false, true] {
            let mut rank = Ranking {
                screened,
                assigned_only: false,
                scanned: total,
                skipped: 0,
                total,
                next: None,
                rows: (0..total)
                    .rev()
                    .map(|i| {
                        let earned = (i % 17) as i64;
                        let group = Group {
                            earned,
                            assigned_earned: earned.min((i % 7) as i64),
                            largest: (earned + 1) / 2,
                            paying: i % 3,
                            ..Group::default()
                        };
                        (format!("check-{i}").into(), group)
                    })
                    .collect(),
                thresholds: Vec::new(),
                incremental: false,
                tail: None,
                programs: Default::default(),
            };
            let mut expected: Vec<_> =
                rank.rows.iter().map(|(p, g)| (std::cmp::Reverse(g.score(screened)), p.clone())).collect();
            expected.sort_unstable();
            rank.sort(true);
            assert!(rank.rows.iter().map(|(p, _)| p).eq(expected.iter().take(DEMAND_LIMIT + 1).map(|(_, p)| p)));
            if screened {
                assert!(rank.thresholds.iter().copied().eq(expected.iter().map(|(std::cmp::Reverse((v, _)), _)| *v)));
            } else {
                assert!(rank.thresholds.is_empty());
            }
        }
    }
}

#[test]
fn large_demand_refresh_preserves_all_thresholds_and_detects_a_tied_boundary() {
    for size in [641, 4096] {
        let dir = std::env::temp_dir().join(format!("wtn-demand-tail-{size}-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("market.deals");
        let mut data = String::from("deposit a 100000\ndeposit b 100000\n");
        let mut proofs = Vec::new();
        for i in 0..size {
            let rule = format!("has item{i}");
            let proof = format!("check-{}", deals::hash(rule.as_bytes()));
            data += &format!("check {}\noffer a{i} a 20 m {proof}\noffer b{i} b 20 m {proof}\n", market::hex(&rule));
            proofs.push(proof);
        }
        proofs.sort();
        data += &format!("offer bonus a 20 m {}\n", proofs[size - 1]);
        std::fs::write(&path, data).unwrap();
        let mut m = Market::connect(dir.to_str().unwrap());
        let ledger = m.deals.read().unwrap();
        let mut before = ledger.demand_marker("m");
        let mut rank = plan_work(ledger, "m", None, true, false).unwrap();
        assert_eq!(rank.rows.len(), 50);
        assert_eq!(rank.tail.as_ref().unwrap().proof, proofs[49]);
        let args = json!({"cost":0,"costs":[0,18,19,38],"include_ids":true});
        assert_eq!(rank.page(ledger, "m", &args, 50).unwrap()["matched_by_cost"], json!([size, size, 0, 0]));
        let append =
            |event: &str| writeln!(std::fs::OpenOptions::new().append(true).open(&path).unwrap(), "{event}").unwrap();
        for event in [
            format!("offer extra b 20 m {}", proofs[size - 1]),
            "cancel extra b".into(),
            format!("offer rise a 100 m {}", proofs[size - 2]),
            format!("offer boost b 100 m {}", proofs[size - 2]),
            "cancel rise a".into(),
            "cancel boost b".into(),
        ] {
            append(&event);
            let ledger = m.deals.read().unwrap();
            let marker = ledger.demand_marker("m");
            rank.refresh(ledger, "m", &before, &marker).unwrap();
            before = marker;
            let mut fresh = plan_work(ledger, "m", None, true, false).unwrap();
            assert_eq!(rank.thresholds.len(), size);
            assert_eq!(rank.thresholds, fresh.thresholds);
            assert_eq!(rank.page(ledger, "m", &args, 50).unwrap(), fresh.page(ledger, "m", &args, 50).unwrap());
        }
        assert_eq!(rank.rows.len(), 51);
        assert_eq!(rank.rows[50].0, proofs[size - 2]);
        append("cancel bonus a");
        let ledger = m.deals.read().unwrap();
        assert!(rank.refresh(ledger, "m", &before, &ledger.demand_marker("m")).is_none());
        let fresh = plan_work(ledger, "m", None, true, false).unwrap();
        assert_eq!(fresh.rows[49].0, proofs[49]);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
