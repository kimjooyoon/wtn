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

const HELLO: &str = "68656c6c6f";

#[test]
fn three_orders_earn_65_or_10_or_lose_the_whole_production() {
    let mut data = check("has hello");
    for p in ["a", "b", "c"] {
        data += &format!("deposit {p} 1000\noffer {p}1 {p} 60 {}\n", proof("has hello"));
    }
    let market = Market::new("scenarios", &data);
    let mut agent = Agent::new(&market.0, &[]);
    let mut args = json!({"who":"m","text":"hello","ids":["a1","b1","c1"],"cost":100,"unit_cost":2});
    let page = agent.ok("simulate", args.clone());
    assert_eq!(page["new"], json!(["a1", "b1", "c1"]));
    assert_eq!(
        page["make"],
        json!({"earned":171,"cost":106,"margin":65,"margin_without_largest_payer":10,"margin_if_open_lost":-100})
    );
    args["win_percent"] = 50.into();
    assert_eq!(agent.ok("simulate", args.clone())["make"]["expected_margin"], -18, "82.5 of 165, less 100");
    market.append(&format!("offer a2 a 60 m {}\n", proof("has hello")));
    args["ids"] = json!(["a1", "b1", "c1", "a2"]);
    let page = agent.ok("simulate", args.clone());
    assert_eq!(page["make"]["margin"], 120);
    assert_eq!(page["make"]["margin_without_largest_payer"], 10, "both orders of a leave together");
    assert_eq!(page["make"]["margin_if_open_lost"], 57 - 2 - 100);
    args["cost"] = 0.into();
    assert_eq!(agent.ok("simulate", args)["make"]["margin"], 220);
}

#[test]
fn every_order_is_in_one_set_or_excluded_for_a_reason() {
    let program = "0061736d0100000001070160027f7f017f030201000503010001071202066d656d6f7279020005636865636b00000a22012000200141024620002d000041014b20002d000020002d00016c41dd014671710b";
    let judge = "check-26f6687f4fdabf869184130edf4a428a548b89c6c11d74f2b9ab799a51b95d0d";
    let mut data = check("has hello") + &check("has v2") + &check("has old") + &format!("check {program}\n");
    data += "deposit a 1000\ndeposit m 1000\ngrant gift 500\n";
    let (hello, v2, old) = (proof("has hello"), proof("has v2"), proof("has old"));
    data += &format!("offer src a 20 {old}\nprove src m 6f6c64\noffer done a 20 {hello}\nprove done n {HELLO}\n");
    data +=
        &format!("offer fits a 20 {hello}\noffer again a 20 m {old}\noffer newer a 20 {v2}\noffer prog a 20 {judge}\n");
    data += &format!("offer free gift 60 {hello}\noffer mine m 20 {hello}\noffer rival a 20 n {hello}\n");
    data += "offer opinion a 20\noffer held a 20\nclaim held m\n";
    let market = Market::new("sets", &data);
    let ids = ["fits", "again", "newer", "prog", "free", "mine", "rival", "opinion", "held", "done", "none", "fits"];
    let mut args = json!({"who":"m","text":"hello","ids":ids,"cost":10,"sources":["src"],"reuse_cost":3,"past_cost":500,"unit_cost":1});
    // Which rules a source keeps tells of its text, so only those who may read it ask that.
    for other in [&[][..], &["--as", "n"]] {
        let said = Agent::new(&market.0, other).call("simulate", args.clone());
        assert!(said["result"]["content"][0]["text"].as_str().unwrap().starts_with("not_paid: src: "), "{said}");
    }
    let mut agent = Agent::new(&market.0, &["--as", "m"]);
    let page = agent.ok("simulate", args.clone());
    assert_eq!(
        json!([page["covered"], page["new"], page["unmet"], page["held"]]),
        json!([["again"], ["fits"], ["newer"], ["held"]])
    );
    let reasons = json!({"duplicate":["fits"],"free_only":["free"],"judged":["opinion"],"missing":["none"],
        "other_maker":["rival"],"own":["mine"],"paid":["done"],"program":["prog"]});
    assert_eq!(page["excluded"], reasons);
    assert_eq!(page["past_cost"], 500, "told apart, not subtracted");
    assert_eq!(page["reuse"]["margin"], 19 - 3 - 1);
    assert_eq!(page["make"]["margin"], 2 * 19 - 13 - 2);
    assert_eq!(page["gain"], 19 - 1 - 10);
    args["revision"] = "latest".into();
    let revision = agent.ok("simulate", args.clone())["revision"].clone();
    market.append(&format!("offer late a 20 {hello}\n"));
    args["revision"] = revision;
    let stale = agent.call("simulate", args.clone());
    assert!(stale["result"]["content"][0]["text"].as_str().unwrap().starts_with("ledger_changed"));
    args["revision"] = "latest".into();
    args["sources"] = json!(["done"]);
    assert_eq!(agent.call("simulate", args)["result"]["isError"], true, "another maker's source");
}

#[test]
fn a_simulation_changes_nothing_and_equals_the_earnings_of_the_delivery() {
    let (hello, old) = (proof("has hello"), proof("has old"));
    let mut data =
        check("has hello") + &check("has old") + "deposit a 1000\ndeposit b 1000\ngrant b 40\ndeposit m 50\n";
    data += &format!("offer src a 20 {old}\nprove src m 6f6c64\n");
    data += &format!("offer n1 a 61 {hello}\noffer n2 b 77 m {hello}\noffer o1 a 33 {old}\noffer o2 b 45 m {old}\n");
    let market = Market::new("settled", &data);
    let mut agent = Agent::new(&market.0, &["--as", "m"]);
    let people = json!({"people":["a","b","m"]});
    let state = |agent: &mut Agent| {
        let phases = agent.ok("phases", json!({"ids":["src","n1","n2","o1","o2"]}));
        (agent.ok("balances", people.clone()), phases, market.ledger().claims().len())
    };
    let before = (state(&mut agent), std::fs::read(market.0.join("market.deals")).unwrap());
    let args = json!({"who":"m","text":"hello","ids":["n1","n2","o1","o2"],"cost":40,"unit_cost":3,"sources":["src"],"reuse_cost":5});
    let page = agent.ok("simulate", args);
    assert_eq!(before, (state(&mut agent), std::fs::read(market.0.join("market.deals")).unwrap()));
    agent.ok("give_many", json!({"ids":page["new"],"text":"hello"}));
    agent.ok("reuse_many", json!({"ids":page["covered"],"source":"src"}));
    let paid = agent.ok("earnings", json!({"who":"m","ids":["n1","n2","o1","o2"],"cost":40 + 5 + 4 * 3}));
    let difference = paid["margin"].as_i64().unwrap() - page["make"]["margin"].as_i64().unwrap();
    assert_eq!((difference, &paid["earned"]), (0, &page["make"]["earned"]));
}
