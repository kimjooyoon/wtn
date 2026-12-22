mod agent;
use agent::{Agent, Market, check, proof, text_of};
use serde_json::{Value, json};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::time::Instant;

const RULES: [&str; 3] = ["a", "b", "c"];

fn mixed(orders: usize) -> String {
    let mut data: String = RULES.iter().map(|r| check(&format!("has {r}"))).collect();
    ["m", "n", "p0", "p1", "p2", "p3", "p4"].iter().for_each(|p| data += &format!("deposit {p} 1000000\n"));
    for i in 0..orders {
        let payer = if i % 29 == 0 { "n".into() } else { format!("p{}", i * 7 % 5) };
        let maker = if payer == "n" { "m " } else { ["", "m ", "n "][i / 3 % 3] };
        data +=
            &format!("offer j{i} {payer} {} {maker}{}\n", 10 + i * 31 % 97, proof(&format!("has {}", RULES[i % 3])));
    }
    data
}

/// Alternatives over whole groups and over lists that share orders.
fn alternatives(count: usize, orders: usize) -> Vec<Value> {
    let (scope, texts) = (["both", "assigned", "open"], ["a", "ab", "c", "bca"]);
    let (limits, caps) = ([64, 5, 17], [64, 1, 9, 30]);
    let plan = |i: usize| {
        let ids = if i % 4 == 3 {
            json!((i % 7..orders).step_by(1 + i % 3).map(|j| format!("j{j}")).collect::<Vec<_>>())
        } else {
            json!({"proof":proof(&format!("has {}", RULES[i / 5 % 3])),"scope":scope[i % 4]})
        };
        json!({"ids":ids,"text":texts[i / 3 % 4],"cost":i * 37 % 200,
            "limit":limits[i % 3],"max_per_payer":caps[i / 2 % 4]})
    };
    (0..count).map(plan).collect()
}

/// The answer from sorting the whole ledger for this plan alone.
fn sorted(ledger: &deals::Ledger, who: &str, plan: &Value) -> Value {
    let text = plan["text"].as_str().unwrap();
    let listed: Option<BTreeSet<_>> = plan["ids"].as_array().map(|ids| ids.iter().filter_map(Value::as_str).collect());
    let scope = plan["ids"]["scope"].as_str().unwrap_or("both");
    let mut all: Vec<_> = ledger
        .claims()
        .into_iter()
        .filter(|(id, c)| {
            let asked = match &listed {
                Some(ids) => ids.contains(id.as_str()),
                None => {
                    plan["ids"]["proof"] == c.proof.as_str()
                        && scope != if c.by.is_empty() { "assigned" } else { "open" }
                }
            };
            let fits = RULES.iter().any(|r| text.contains(r) && c.proof == proof(&format!("has {r}")));
            let mine = c.payer != who && (c.by.is_empty() || c.by == who);
            asked && fits && mine && c.phase == deals::Phase::Offered
        })
        .map(|(id, c)| (Reverse(c.amount - deals::fee(c.amount)), id, c.payer))
        .collect();
    all.sort();
    let eligible = all.len();
    let mut taken = BTreeMap::new();
    all.retain(|(.., payer)| {
        let n = taken.entry(payer.clone()).or_insert(0);
        *n += 1;
        *n <= plan["max_per_payer"].as_u64().unwrap()
    });
    all.truncate(plan["limit"].as_u64().unwrap() as usize);
    let earned: u64 = all.iter().map(|row| row.0.0).sum();
    json!({"ids":all.iter().map(|row| &row.1).collect::<Vec<_>>(),"eligible":eligible,"earned":earned,
        "margin":earned as i64 - plan["cost"].as_i64().unwrap()})
}

fn part(item: &Value) -> Value {
    json!({"ids":item["ids"],"eligible":item["eligible"],"earned":item["earned"],"margin":item["margin"]})
}

fn batch(who: &str, plans: &[Value]) -> Value {
    json!({"who":who,"plans":plans,"revision":"latest"})
}

fn wrong(agent: &mut Agent, ledger: &deals::Ledger, who: &str, plans: &[Value]) -> bool {
    let page = agent.ok("draft_plans", batch(who, plans));
    let wanted: Vec<_> = plans.iter().map(|plan| sorted(ledger, who, plan)).collect();
    if page["items"].as_array().unwrap().iter().map(part).ne(wanted.iter().cloned()) {
        return true;
    }
    let mut args = batch(who, plans);
    args["best_only"] = json!(true);
    let best = agent.ok("draft_plans", args);
    let margin = |i: &usize| wanted[*i]["margin"].as_i64().unwrap();
    let index = (0..plans.len()).filter(|i| margin(i) > 0).max_by_key(|i| (margin(i), Reverse(*i)));
    best["index"] != json!(index) || index.is_some_and(|i| best["item"] != page["items"][i])
}

/// Compares with the full sort, and names the fewest plans that a new process gets wrong too.
fn agrees(agent: &mut Agent, market: &Market, who: &str, plans: &[Value]) {
    let ledger = market.ledger();
    if !wrong(agent, &ledger, who, plans) {
        return;
    }
    let mut left = plans.to_vec();
    let mut at = 0;
    while at < left.len() {
        let mut fewer = left.clone();
        fewer.remove(at);
        if !fewer.is_empty() && wrong(&mut Agent::new(&market.0, &[]), &ledger, who, &fewer) {
            left = fewer;
        } else {
            at += 1;
        }
    }
    panic!("{who} {}\n{}", json!(left), fs::read_to_string(market.0.join("market.deals")).unwrap());
}

fn state(agent: &mut Agent, market: &Market) -> (Vec<u8>, Value) {
    let people = json!({"people":["m","n","p0","p1","p2","p3","p4"]});
    (fs::read(market.0.join("market.deals")).unwrap(), agent.ok("balances", people))
}

#[test]
fn any_number_of_alternatives_agrees_with_a_full_sort_and_changes_nothing() {
    let market = Market::new("alternatives", &mixed(600));
    let mut agent = Agent::new(&market.0, &[]);
    let before = state(&mut agent, &market);
    for count in [1, 8, 64, 128] {
        agrees(&mut agent, &market, "m", &alternatives(count, 600));
    }
    assert_eq!(state(&mut agent, &market), before);
}

#[test]
fn orders_in_two_alternatives_are_paid_once() {
    let market = Market::new("overlap", &mixed(200));
    let mut agent = Agent::new(&market.0, &["--as", "m"]);
    let ids = |range: std::ops::Range<usize>| json!(range.map(|i| format!("j{i}")).collect::<Vec<_>>());
    let plan = |ids: Value| json!({"ids":ids,"text":"a","cost":1,"limit":64,"max_per_payer":64});
    let plans = [plan(ids(0..120)), plan(ids(60..200))];
    let page = agent.ok("draft_plans", batch("m", &plans));
    let picked: Vec<BTreeSet<_>> =
        (0..2).map(|i| page["items"][i]["ids"].as_array().unwrap().iter().map(|v| v.to_string()).collect()).collect();
    let both = picked[0].intersection(&picked[1]).count();
    assert!(both > 5 && picked[1].len() > both);
    let earned = |agent: &mut Agent| agent.ok("balances", json!({"people":["m"]}))["accounts"]["m"]["earned"].as_u64();
    let start = earned(&mut agent).unwrap();
    agent.ok("give_many", json!({"ids":page["items"][0]["ids"],"text":"a"}));
    let first = page["items"][0]["earned"].as_u64().unwrap();
    assert_eq!(earned(&mut agent), Some(start + first));
    let _ = agent.call("give_many", json!({"ids":page["items"][1]["ids"],"text":"a"}));
    let after = earned(&mut agent).unwrap() - start - first;
    let ledger = market.ledger();
    let paid: u64 = ledger
        .claims()
        .values()
        .filter(|c| c.phase == deals::Phase::Paid && c.by == "m")
        .map(|c| c.amount - deals::fee(c.amount))
        .sum();
    assert_eq!(first + after, paid, "each order once");
    agrees(&mut agent, &market, "m", &plans);
    let rest = agent.ok("draft_plans", batch("m", &plans));
    let settled = |v: &Value| picked[0].contains(&v.to_string());
    assert!(rest["items"].as_array().unwrap().iter().all(|i| !i["ids"].as_array().unwrap().iter().any(settled)));
}

#[test]
fn another_seller_sees_no_order_of_the_first_and_an_old_revision_no_result() {
    let market = Market::new("sellers", &mixed(600));
    let mut agent = Agent::new(&market.0, &[]);
    let plans = alternatives(16, 600);
    let ids = |page: &Value| -> BTreeSet<String> {
        let items = page["items"].as_array().unwrap().iter();
        items.flat_map(|i| i["ids"].as_array().unwrap()).map(|id| id.as_str().unwrap().to_owned()).collect()
    };
    let of = |ledger: &deals::Ledger, who: &str, ids: &BTreeSet<String>| {
        ids.iter().filter(|id| ledger.claims()[*id].by == who).count()
    };
    let mut revision = Value::Null;
    for change in [
        String::new(),
        format!("offer late p1 900 {}\n", proof("has a")),
        "cancel late p1\ncancel j3 p1\n".into(),
        format!("offer mine p2 800 m {}\noffer theirs p2 800 n {}\n", proof("has a"), proof("has a")),
    ] {
        market.append(&change);
        let ledger = market.ledger();
        let mut seen = Vec::new();
        for who in ["m", "n"] {
            agrees(&mut agent, &market, who, &plans);
            let mut args = batch(who, &plans);
            if revision.is_string() {
                args["revision"] = revision.clone();
                let old = agent.call("draft_plans", args.clone());
                assert!(text_of(&old).starts_with("ledger_changed") && old["result"]["structuredContent"].is_null());
                args["revision"] = json!("latest");
            }
            let page = agent.ok("draft_plans", args.clone());
            args["revision"] = page["revision"].clone();
            assert_eq!(agent.ok("draft_plans", args), page, "the same snapshot again");
            seen.push((ids(&page), page["revision"].clone()));
        }
        assert_eq!(seen[0].1, seen[1].1);
        assert!(of(&ledger, "m", &seen[0].0) > 0 && of(&ledger, "n", &seen[1].0) > 0);
        assert_eq!((of(&ledger, "n", &seen[0].0), of(&ledger, "m", &seen[1].0)), (0, 0));
        revision = seen[0].1.clone();
    }
}

#[test]
fn failures_order_and_cache_leave_answers_and_ledger_alone() {
    let market = Market::new("failures", &mixed(600));
    let mut agent = Agent::new(&market.0, &[]);
    let before = state(&mut agent, &market);
    let plans = alternatives(24, 600);
    let reversed: Vec<_> = plans.iter().rev().cloned().collect();
    let fresh = market.once("draft_plans", batch("m", &plans));
    let fresh_reversed = market.once("draft_plans", batch("m", &reversed));
    let backwards: Vec<_> = fresh["items"].as_array().unwrap().iter().rev().cloned().collect();
    assert_eq!(fresh_reversed["items"], json!(backwards));
    let warm = [
        ("demand", json!({"who":"m","cost":5,"limit":50,"include_ids":true})),
        ("draft_plans", batch("n", &reversed)),
        ("draft_plan", {
            let mut one = plans[1].clone();
            one["who"] = json!("m");
            one["text"] = json!("nothing");
            one
        }),
    ];
    for (at, field, value) in
        [(0, "ids", json!(["j1", "j1"])), (11, "text", json!("a".repeat(5000))), (23, "ids", json!(["j1", "j2", "j1"]))]
    {
        let mut broken = plans.clone();
        broken[at][field] = value;
        let failed = agent.call("draft_plans", batch("m", &broken));
        assert_eq!(failed["result"]["isError"], true);
        assert!(text_of(&failed).starts_with(&format!("plans[{at}]")), "{}", text_of(&failed));
        assert!(failed["result"]["structuredContent"].is_null(), "no part of the result");
        assert_eq!(agent.ok("draft_plans", batch("m", &plans)), fresh);
        assert_eq!(agent.ok("draft_plans", batch("m", &reversed)), fresh_reversed);
        for (tool, args) in &warm {
            agent.ok(tool, args.clone());
            assert_eq!(agent.ok("draft_plans", batch("m", &plans)), fresh, "after {tool}");
        }
    }
    assert_eq!(state(&mut agent, &market), before);
}

#[test]
#[ignore = "a measurement"]
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn the_price_of_comparing_alternatives() {
    const ORDERS: usize = 20_000;
    let market = Market::new("price", &mixed(ORDERS));
    market.once("ledger_head", json!({}));
    for count in [1, 8, 64, 128] {
        let plans: Vec<_> =
            alternatives(count * 2, 600).into_iter().filter(|p| p["ids"].is_object()).take(count).collect();
        for way in ["single", "batch"] {
            let requests: Vec<_> = if way == "batch" {
                vec![("draft_plans", batch("m", &plans))]
            } else {
                let alone = |plan: &Value| {
                    let mut args = plan.clone();
                    (args["who"], args["revision"]) = (json!("m"), json!("latest"));
                    ("draft_plan", args)
                };
                plans.iter().map(alone).collect()
            };
            let mut agent = Agent::new(&market.0, &[]);
            agent.ok("ledger_head", json!({}));
            let mut round = || {
                let start = Instant::now();
                let answered: usize =
                    requests.iter().map(|(tool, args)| agent.ok(tool, args.clone()).to_string().len()).sum();
                (start.elapsed().as_secs_f64() * 1e6, answered)
            };
            let (first, received) = round();
            let mut again: Vec<_> = (0..40).map(|_| round().0).collect();
            again.sort_by(f64::total_cmp);
            let name = format!("compare.{count}.{way}");
            println!("measured {name}.requests {} calls", requests.len());
            println!("measured {name}.sent {} bytes", requests.iter().map(|r| r.1.to_string().len()).sum::<usize>());
            println!("measured {name}.received {received} bytes");
            println!("measured {name}.first.us {first:.0} us");
            println!("measured {name}.repeat.p50.us {:.0} us", again[20]);
            println!("measured {name}.repeat.p95.us {:.0} us", again[38]);
            println!("measured {name}.rss {:.0} KiB", agent.finish().0);
        }
    }
}

/// 128 drafts for one list of 32768 orders with nine rules.
#[test]
#[ignore = "a measurement"]
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn the_price_of_nine_rules() {
    const JOBS: usize = 32_768;
    for payers in [9, 512] {
        let rules: Vec<_> = ('a'..='i').map(|c| format!("has {c}")).collect();
        let mut data: String = rules.iter().map(|r| check(r)).collect();
        (0..payers).for_each(|p| data += &format!("deposit p{p} 1000000000\n"));
        let proofs: Vec<_> = rules.iter().map(|r| proof(r)).collect();
        for i in 0..JOBS {
            data += &format!("offer j{i:05} p{} {} {}\n", i * 7 % payers, 20 + i * 31 % 997, proofs[i % 9]);
        }
        let market = Market::new(&format!("nine{payers}"), &data);
        market.once("ledger_head", json!({}));
        for count in [0, 2, 16, 128] {
            let plan = |i: usize| {
                let text: String =
                    ('a'..='i').filter(|c| (i + 1) >> (*c as usize % 7) & 1 == 1).collect::<String>() + "-";
                json!({"ids":{"prefix":"j","first":"00000","count":JOBS},"text":text,"cost":i,"limit":64,
                    "max_per_payer":i % 64 + 1})
            };
            let plans: Vec<_> = (0..count).map(plan).collect();
            let mut agent = Agent::new(&market.0, &[]);
            agent.ok("ledger_head", json!({}));
            let start = Instant::now();
            if count > 0 {
                agent.ok("draft_plans", batch("m", &plans));
            }
            println!("measured nine.{payers}p.{count}.us {:.0} us", start.elapsed().as_secs_f64() * 1e6);
            println!("measured nine.{payers}p.{count}.rss {:.0} KiB", agent.finish().0);
        }
    }
}
