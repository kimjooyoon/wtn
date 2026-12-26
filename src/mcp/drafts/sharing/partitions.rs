use super::*;

const JOBS: usize = 32_768;

/// `rules` rules over a list; the last one comes early, or only at the end.
fn wide(jobs: usize, rules: usize, payers: usize, skewed: bool, late: bool) -> Vec<Order> {
    let order = |i: usize| {
        let p = i * 7 % payers;
        let even = 20 + (i * 31 % 997) as u64;
        Order {
            id: format!("j{i:05}"),
            payer: format!("p{p}"),
            maker: ["", "m"][i % 2],
            reward: if skewed { 20 + 20_000 / (1 + p as u64) + even / 50 } else { even },
            rule: if !late {
                i % rules
            } else if i + 1 == jobs {
                rules - 1
            } else {
                i % (rules - 1)
            },
        }
    };
    (0..jobs).map(order).collect()
}

fn drafts(ids: &Value, count: usize) -> Vec<Value> {
    let text = |i: usize| (0..RULES).filter(|r| (i * 5 + 3) >> (r % 7) & 1 == 1).map(letter).collect::<String>() + "-";
    (0..count)
        .map(|i| {
            json!({"ids":ids,"text":text(i),"cost":i,"limit":64,"max_per_payer":i % 64 + 1,"compare_payers":i % 2 == 0})
        })
        .collect()
}

/// 64 rules are read once for all drafts, and a 65th in the last order by each draft again.
#[test]
fn one_rule_above_the_limit_gives_the_same_answers() {
    for rules in [SHARED_RULES, SHARED_RULES + 1] {
        let mut ledger = deals::Ledger::default();
        ledger.add(0, "deposit p 1000000").unwrap();
        for i in 0..200 + rules {
            let rule = if i < 200 { i % SHARED_RULES } else { i - 200 };
            let text = format!("has r{rule:02}");
            if i < SHARED_RULES || i + 1 == 200 + rules {
                let _ = ledger.add(0, &format!("check {}", market::hex(&text)));
            }
            ledger.add(0, &format!("offer j{i:03} p {} check-{}", 20 + i % 7, deals::hash(text.as_bytes()))).unwrap();
        }
        ledger.settle();
        let count = 200 + rules;
        let ids: Vec<_> = (0..count).map(|i| format!("j{i:03}")).collect();
        let plan = |i: usize| json!({"ids":ids,"text":format!("r{:02} r63 r64", i * 9),"cost":1,"limit":64});
        let plans: Vec<_> = (0..7).map(plan).collect();
        let set = DraftSet::collect(&ledger, "m", &plans).unwrap();
        assert_eq!((set.groups.len(), set.complete), (SHARED_RULES, rules == SHARED_RULES));
        let [alone, shared] = [0, SHARED_RULES].map(|most| answered(&ledger, &plans, most));
        assert_eq!(shared.items, alone.items);
        assert!(shared.items.iter().all(|item| item["earned"].as_i64() > Some(0)), "{}", shared.items[0]);
    }
}

#[test]
fn nine_rules_in_parts_answer_like_drafts_alone_at_every_payer_limit() {
    for (payers, skewed, late) in [(9, false, true), (64, true, false), (512, false, false)] {
        let orders = wide(2048, 9, payers, skewed, late);
        let ledger = loaded(&orders);
        let ids = json!(orders.iter().map(|o| &o.id).collect::<Vec<_>>());
        let plans = drafts(&ids, 64);
        let [alone, eight, all] = [0, 8, 64].map(|most| answered(&ledger, &plans, most));
        assert_eq!((&eight.items, &all.items), (&alone.items, &alone.items));
        assert_eq!((alone.visits, all.visits), (64 * 2048, 2048));
        assert_eq!(eight.visits, if late { 2048 + 64 } else { 2048 * 64 + 9 - 8 * 64 });
        for plan in plans.iter().step_by(21) {
            let i = plan["cost"].as_u64().unwrap() as usize;
            assert_eq!(all.items[i], sorted(&orders, plan).unwrap());
        }
    }
}

/// Of the jth best orders of all payers only the best 64/j can be taken under any payer limit.
#[test]
fn a_part_of_64_over_j_orders_per_place_holds_every_winner() {
    for payers in [1, 2, 9, 64, 512] {
        for skewed in [false, true] {
            let mut rows: Vec<DraftEntry> = wide(4096, 1, payers, skewed, false)
                .iter()
                .map(|o| (Reverse((o.earned(), Reverse(o.id.as_str().into()), 1, 0)), o.payer.as_str().into(), false))
                .collect();
            rows.sort_unstable();
            let (mut place, mut taken) = (BTreeMap::new(), [0; 65]);
            let kept: Vec<_> = rows
                .iter()
                .filter(|(_, payer, _)| {
                    let j = place.entry(payer).or_insert(0);
                    *j += 1;
                    *j <= 64 && {
                        taken[*j] += 1;
                        taken[*j] <= 64 / *j
                    }
                })
                .cloned()
                .collect();
            assert!(kept.len() <= (1..=64).map(|j| 64 / j).sum::<usize>());
            let mut exact = rows.clone();
            DraftCutoff::default().reduce(&mut exact, 64);
            assert!(exact.iter().all(|row| kept.contains(row)), "never fewer than the union of all winners");
            for cap in 1..=64 {
                assert_eq!(pick_cap(&kept, cap, 64), pick_cap(&rows, cap, 64), "{payers} {skewed} {cap}");
            }
        }
    }
}

#[test]
#[ignore = "a measurement"]
fn the_price_of_ranks_in_parts() {
    for payers in [9, 64, 512] {
        for skewed in [false, true] {
            for late in [false, true] {
                let orders = wide(JOBS, 9, payers, skewed, late);
                let ledger = loaded(&orders);
                let ids = json!(orders.iter().map(|o| &o.id).collect::<Vec<_>>());
                for count in [2, 16, 128] {
                    let plans = drafts(&ids, count);
                    let shape =
                        [["even", "skewed"][usize::from(skewed)], ["early", "late"][usize::from(late)]].join(".");
                    let mut wanted = None;
                    for (way, most) in [("alone", 0), ("eight", 8), ("all", 64)] {
                        let mut runs: Vec<_> = (0..3).map(|_| answered(&ledger, &plans, most)).collect();
                        runs.sort_by(|a, b| a.seconds.total_cmp(&b.seconds));
                        assert_eq!(*wanted.get_or_insert_with(|| runs[0].items.clone()), runs[1].items);
                        let name = format!("parts.{payers}p.{shape}.{count}.{way}");
                        println!("measured {name}.visited {} orders", runs[1].visits);
                        println!("measured {name}.p50.us {:.0} us", runs[1].seconds * 1e6);
                        println!("measured {name}.held {} bytes", runs[1].held);
                    }
                }
            }
        }
    }
}
