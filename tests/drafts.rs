mod agent;
use agent::{Agent, Market, check, proof};
use serde_json::{Value, json};
use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap};
use std::time::Instant;

fn plan(group: &str, cap: usize) -> Value {
    json!({"who":"m","text":group,"cost":5,"limit":64,"max_per_payer":cap,"revision":"latest",
        "ids":{"proof":proof(&format!("has {group}")),"scope":"both"}})
}

#[test]
fn alternating_groups_answer_like_a_fresh_server_after_adds_cancels_and_lost_history() {
    let mut data = String::from("deposit p 1000000\ndeposit q 1000000\n");
    (0..8).for_each(|g| data += &check(&format!("has g{g}")));
    for i in 0..3200 {
        data += &format!("offer j{i} {} {} {}\n", ["p", "q"][i % 2], 10 + i % 31, proof(&format!("has g{}", i % 8)));
    }
    let market = Market::new("alternate", &data);
    let mut agent = Agent::new(&market.0, &[]);
    let mut revisions = Vec::new();
    for (round, edits) in [0, 1, 7, 64, 65, 300, 1].into_iter().enumerate() {
        for i in 0..edits {
            let id = round * 400 + i;
            market.append(&format!(
                "offer r{round}-{i} p 60 {}\ncancel j{id} {}\n",
                proof(&format!("has g{}", i % 8)),
                ["p", "q"][id % 2]
            ));
        }
        for i in 0..8 {
            let ask = plan(&format!("g{}", i * 3 % 8), [64, 5][i % 2]);
            let page = agent.ok("draft_plan", ask.clone());
            assert_eq!(page, market.once("draft_plan", ask.clone()), "round {round}, group {i}");
            let mut wrong = ask;
            wrong["text"] = "other".into();
            assert_eq!(agent.ok("draft_plan", wrong)["eligible"], 0, "each draft is judged by itself");
            revisions.push(page["revision"].clone());
        }
    }
    revisions.dedup();
    assert_eq!(revisions.len(), 7);
}

/// Payer and earnings of every live order.
type Orders = BTreeMap<String, (String, u64)>;

fn sorted(orders: &Orders, cap: usize) -> Vec<&str> {
    let mut all: Vec<_> = orders.iter().map(|(id, (payer, earned))| (Reverse(earned), id.as_str(), payer)).collect();
    all.sort();
    let mut taken = HashMap::new();
    let mut under = |payer| {
        let n = taken.entry(payer).or_insert(0);
        *n += 1;
        *n <= cap
    };
    all.into_iter().filter(|row| under(row.2)).map(|row| row.1).take(64).collect()
}

#[test]
#[ignore = "a measurement"]
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn the_price_of_changed_limits_new_orders_and_cancellations() {
    const CHANGES: usize = 32;
    for payers in [2, 17, 257] {
        for count in [4096, 32768, 131_072] {
            for kind in ["limit", "new", "cancel"] {
                let name = format!("draft.{kind}.{payers}p.{count}");
                let mut orders = Orders::new();
                let mut data = check("has x");
                (0..payers).for_each(|p| data += &format!("deposit p{p} 1000000000\n"));
                let offer = |orders: &mut Orders, i: usize, reward: u64| {
                    let (id, payer) = (format!("j{i}"), format!("p{}", i * 7 % payers));
                    let line = format!("offer {id} {payer} {reward} {}{}\n", ["m ", ""][i % 2], proof("has x"));
                    orders.insert(id, (payer, reward - deals::fee(reward)));
                    line
                };
                (0..count).for_each(|i| data += &offer(&mut orders, i, 10 + (i * 31 % 997) as u64));
                let market = Market::new(&name, &data);
                market.once("ledger_head", json!({}));
                let mut agent = Agent::new(&market.0, &[]);
                agent.ok("ledger_head", json!({}));
                let mut ask = |orders: &Orders, cap: usize| {
                    let start = Instant::now();
                    let page = agent.ok("draft_plan", plan("x", cap));
                    let time = start.elapsed().as_secs_f64() * 1e6;
                    assert_eq!(page["ids"], json!(sorted(orders, cap)), "{name}");
                    time
                };
                let first = ask(&orders, 64);
                let mut repeats = Vec::new();
                let mut total = first;
                for i in 0..CHANGES {
                    let mut cap = 64;
                    match kind {
                        "limit" => cap = [1, 64, 7, 2, 33][i % 5],
                        "new" => market.append(&offer(&mut orders, count + i, 900 + (i * 13 % 200) as u64)),
                        _ => {
                            let id = sorted(&orders, 64)[i * 5 % 64].to_owned();
                            let (payer, _) = orders.remove(&id).unwrap();
                            market.append(&format!("cancel {id} {payer}\n"));
                        }
                    }
                    total += ask(&orders, cap);
                    repeats.push(ask(&orders, cap));
                }
                repeats.sort_by(f64::total_cmp);
                println!("measured {name}.first.us {first:.0} us");
                println!("measured {name}.repeat.us {:.0} us", repeats[CHANGES / 2]);
                println!("measured {name}.total.us {total:.0} us");
                println!("measured {name}.rss {:.0} KiB", agent.finish().0);
            }
        }
    }
}
