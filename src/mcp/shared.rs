use super::*;

/// The ranking of `plan_work` for the whole ledger, from the count that all makers share.
pub(super) fn shared_work(
    ledger: &deals::Ledger,
    who: &str,
    screened: bool,
    assigned_only: bool,
) -> Result<Ranking, String> {
    let Some((scanned, groups)) = ledger.demand_groups(who, assigned_only, rescan::visited) else {
        return plan_work(ledger, who, None, screened, assigned_only);
    };
    let mut parts = [0; 4];
    for (proof, g) in &groups {
        parts[usize::from(proof_part(proof))] += 256 + 16 * g.accounts + g.name_bytes;
    }
    if parts.iter().any(|&bytes| bytes > LIMIT) {
        return Err(TOO_MANY_KEYS.into());
    }
    let pairs = groups.iter().map(|(_, g)| g.accounts).sum();
    let mut rank = Ranking {
        screened,
        assigned_only,
        scanned,
        skipped: scanned,
        total: 0,
        next: None,
        rows: Vec::with_capacity(groups.len()),
        thresholds: Vec::new(),
        incremental: false,
        tail: None,
        programs: Default::default(),
    };
    for (proof, g) in groups {
        if ledger.rules(&proof).is_none() {
            rank.programs.insert(proof, g.orders);
            continue;
        }
        rank.skipped -= g.orders;
        let group = Group {
            orders: g.orders,
            most: g.most,
            assigned_count: g.assigned_orders,
            accounts: g.accounts,
            paying: g.paying,
            largest: g.largest as i64,
            gross: g.gross,
            fee: g.fee,
            earned: g.earned as i64,
            assigned_earned: g.assigned_earned as i64,
            ..Group::default()
        };
        rank.rows.push((proof, group));
    }
    rank.total = rank.rows.len();
    let bytes = parts.iter().sum();
    let partial = !fits_demand_cache(rank.total, pairs, bytes);
    rank.sort(partial);
    if partial {
        rank.keep_top(bytes, false);
    } else if scanned >= 256 && rank.programs.len() <= MAX_PROGRAMS {
        rank.incremental = true;
        for (proof, group) in &mut rank.rows {
            let all = ledger.demand_payers(who, proof, assigned_only);
            group.payers = if group.accounts <= 2 {
                let mut all = all.into_iter();
                Payers::Small(Box::new([(); 2].map(|()| all.next().unwrap_or_default())))
            } else {
                Payers::Map(all)
            };
        }
    }
    Ok(rank)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Groups, payers and assigned orders of a random market with programs, gifts and own orders.
    fn market(orders: usize, groups: usize, payers: usize) -> deals::Ledger {
        let mut ledger = deals::Ledger::default();
        let mut add = |line: &str| ledger.add(0, line).unwrap();
        add(&format!("check {}", crate::tests::CHECK));
        for g in 0..groups {
            add(&format!("check {}", market::hex(&format!("has g{g}"))));
        }
        for p in ["m", "n"].map(String::from).into_iter().chain((0..payers).map(|p| format!("p{p}"))) {
            add(&format!("grant {p} 40"));
            add(&format!("deposit {p} 1000000000"));
        }
        for i in 0..orders {
            let proof = match i % 41 {
                40 => format!("check-{}", crate::tests::CHECK_HASH),
                39 => format!("sha256-{}", deals::hash(b"x")),
                _ => format!("check-{}", deals::hash(format!("has g{}", i * 7 % groups).as_bytes())),
            };
            let payer = if i % 23 == 0 && i / 3 % 4 != 1 { "m".into() } else { format!("p{}", i * 5 % payers) };
            let maker = ["", "m ", "n ", ""][i / 3 % 4];
            add(&format!("offer j{i} {payer} {} {maker}{proof}", 2 + i * 13 % 97));
        }
        ledger.settle();
        ledger
    }

    #[test]
    fn shared_rankings_equal_scans_for_every_maker_and_mode() {
        for (orders, groups, payers) in [(0, 1, 1), (300, 3, 2), (3000, 60, 500), (2000, 700, 40)] {
            let mut ledger = market(orders, groups, payers);
            for step in 0..4 {
                for who in ["m", "n", "nobody"] {
                    for (screened, assigned) in [(false, false), (true, false), (false, true), (true, true)] {
                        let mut args = json!({"cost":3,"include_ids":true});
                        if screened {
                            args["costs"] = json!([0, 5, 60]);
                        }
                        let page = |rank: Result<Ranking, String>| {
                            rank.and_then(|mut rank| rank.page(&ledger, who, &args, DEMAND_LIMIT))
                        };
                        assert_eq!(
                            page(shared_work(&ledger, who, screened, assigned)),
                            page(plan_work(&ledger, who, None, screened, assigned)),
                            "{orders} {step} {who} {screened} {assigned}"
                        );
                    }
                }
                for i in 0..orders / 10 {
                    let _ = ledger.add(0, &format!("cancel j{} p{}", i * 4 + step, (i * 4 + step) * 5 % payers));
                }
                ledger.settle();
            }
        }
    }

    /// Four makers and 700 payers, more than one ranking keeps.
    #[test]
    fn makers_and_changes_visit_no_order_after_the_first_reading() {
        let mut ledger = market(9000, 12, 700);
        let mut caches: [RouterCache; 4] = Default::default();
        let mut read = |ledger: &deals::Ledger, i: usize| {
            let who = ["m", "n", "nobody", "p3"][i];
            let (rank, visits) = rescan::counted(|| {
                let demand = caches[i].demand_rank(ledger, who, i % 2 == 1, false, None, 10).unwrap();
                demand.page(ledger, who, &json!({"cost":5,"include_ids":true}), 10).unwrap()
            });
            let mut fresh = plan_work(ledger, who, None, i % 2 == 1, false).unwrap();
            assert_eq!(rank, fresh.page(ledger, who, &json!({"cost":5,"include_ids":true}), 10).unwrap());
            visits
        };
        assert!(read(&ledger, 0) >= 8000);
        assert_eq!([1, 2, 3].map(|i| read(&ledger, i)), [0; 3]);
        for i in 0..300 {
            let line = if i % 3 == 2 {
                format!("cancel new{} p7", i - 1)
            } else {
                format!("offer new{i} p7 {} {}check-{}", 900 + i, ["", "m "][i % 2], deals::hash(b"has g3"))
            };
            ledger.add(0, &line).unwrap();
            ledger.settle();
            if i % 20 == 0 || i == 299 {
                assert_eq!([0, 1, 2, 3].map(|i| read(&ledger, i)), [0; 4], "{line}");
            }
        }
    }

    /// A fund to pay (f), one that ends short (g), one reserved and late (h), and an exact one paid as a group (e).
    #[test]
    fn offers_that_join_leave_or_are_reserved_and_end_rank_as_in_a_scan() {
        let mut ledger = market(3000, 60, 500);
        let rule = format!("check-{}", deals::hash(b"has g3"));
        let exact = format!("sha256-{}", deals::hash(b"x"));
        let funds = [("f", &rule, "5 9"), ("g", &rule, "1 9"), ("h", &rule, "5 6"), ("e", &exact, "5 9")];
        let each = |make: &dyn Fn(&str, &str, &str, usize) -> String| -> Vec<String> {
            let lines = funds.iter().map(|&(fund, proof, days)| (0..10).map(move |i| make(fund, proof, days, i)));
            lines.flatten().collect()
        };
        let paid = |fund: &str, text: &str| (1..10).map(|i| format!("prove {fund}{i} m {text}")).collect::<Vec<_>>();
        let lines = |all: &[&str]| all.iter().map(|line| line.to_string()).collect::<Vec<_>>();
        let days = |n: usize| vec!["day".to_string(); n];
        (0..10).for_each(|i| ledger.add(0, &format!("deposit v{i} 1000")).unwrap());
        let steps = [
            ("offers", each(&|fund, proof, _, i| format!("offer {fund}{i} v{i} 20 {proof}")), true),
            ("join", each(&|fund, _, days, i| format!("join {fund}{i} v{i} {fund} 100 {days} 20")), true),
            ("leave", lines(&["cancel f0 v0", "cancel e0 v0"]), true),
            ("free", lines(&["grant q 5000", "deposit q 50", &format!("offer free q 5050 {rule}")]), true),
            ("free joins", lines(&["join free q h 100 5 6 50"]), true),
            ("reserve", lines(&["reserve f m r1", "reserve e m r2", "reserve h n r3"]), true),
            ("short", days(1), true),
            ("season", lines(&["season"]), false),
            ("group", paid("e", "78"), true),
            ("paid", paid("f", &market::hex("g3")), true),
            ("late", days(6), true),
        ];
        let mut caches: [RouterCache; 3] = Default::default();
        let mut orders = Vec::new();
        for (step, (name, lines, is_kept)) in steps.iter().enumerate() {
            for line in lines {
                ledger.add(0, line).unwrap_or_else(|e| panic!("{line}: {e}"));
            }
            ledger.settle();
            let mut visits = 0;
            for (cache, who) in caches.iter_mut().zip(["m", "n", "nobody"]) {
                for assigned in [false, true] {
                    let args = json!({"cost":5,"include_ids":true});
                    let (shared, n) = rescan::counted(|| {
                        let demand = cache.demand_rank(&ledger, who, false, assigned, None, 10).unwrap();
                        demand.page(&ledger, who, &args, 10).unwrap()
                    });
                    visits += n;
                    let whole = |rank: Result<Ranking, String>| rank.unwrap().page(&ledger, who, &args, DEMAND_LIMIT);
                    let scan = whole(plan_work(&ledger, who, None, false, assigned));
                    assert_eq!(whole(shared_work(&ledger, who, false, assigned)), scan, "{name} {who} {assigned}");
                    let mut fresh = plan_work(&ledger, who, None, false, assigned).unwrap();
                    assert_eq!(shared, fresh.page(&ledger, who, &args, 10).unwrap(), "{name} {who} {assigned}");
                }
                let rank = plan_work(&ledger, who, None, false, false).unwrap();
                orders.push(rank.rows.iter().find(|(proof, _)| **proof == *rule).map_or(0, |(_, g)| g.orders));
            }
            assert_eq!(visits == 0, *is_kept && step > 0, "{name}: {visits}");
        }
        // What waits is in no list, what is reserved is in the list of its maker, and what ends is gone.
        let changed = |step: usize| [0, 1, 2].map(|i| orders[3 * step + i] as i64 - orders[3 * step - 3 + i] as i64);
        assert_eq!([1, 2, 3].map(changed), [[-30; 3], [0; 3], [1; 3]]);
        assert_eq!([4, 5, 6].map(changed), [[-1; 3], [9, 11, 0], [0; 3]]);
        assert_eq!([8, 9, 10].map(changed), [[0; 3], [-9, 0, 0], [0, -11, 0]]);
    }

    /// The first reading alone, then 101 makers and 101 changes with 2000 payers.
    #[test]
    #[ignore = "a measurement"]
    fn the_price_of_one_count_for_all_makers() {
        let mut ledger = market(1_000_000, 64, 2000);
        let timed = |ledger: &deals::Ledger, who: &str, scan: bool| {
            let start = std::time::Instant::now();
            let work = || {
                if scan { plan_work(ledger, who, None, false, false) } else { shared_work(ledger, who, false, false) }
            };
            let (rank, visits) = rescan::counted(|| work().unwrap());
            (start.elapsed().as_secs_f64() * 1e6, visits, rank.total)
        };
        let show = |name: &str, mut runs: Vec<(f64, usize, usize)>| {
            runs.sort_by(|a, b| a.0.total_cmp(&b.0));
            println!("measured shared.{name}.visited {} orders", runs.iter().map(|r| r.1).max().unwrap());
            println!("measured shared.{name}.p50.us {:.0} us", runs[runs.len() / 2].0);
            println!("measured shared.{name}.p95.us {:.0} us", runs[runs.len() * 95 / 100].0);
        };
        show("scan", (0..5).map(|_| timed(&ledger, "m", true)).collect());
        show("first", vec![timed(&ledger, "m", false)]);
        show("maker", (0..101).map(|i| timed(&ledger, &format!("p{i}"), false)).collect());
        let mut changes = Vec::new();
        for i in 0..101 {
            ledger.add(0, &format!("offer new{i} p{i} 20 check-{}", deals::hash(b"has g3"))).unwrap();
            ledger.settle();
            changes.push(timed(&ledger, "m", false));
        }
        show("change", changes);
    }
}
