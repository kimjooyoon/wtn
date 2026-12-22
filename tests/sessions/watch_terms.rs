// #35: choosing one of many terms: a preview for each, two calls, one call with the comparison and one without.
use super::*;
use std::fmt::Write as _;

const WAYS: [&str; 4] = ["scalar", "two", "array", "winner"];
const LIMIT: usize = 512;

fn ledger(orders: usize) -> String {
    let mut text = String::from("deposit p 1000000000\n");
    for k in 0..2 {
        let delivery = format!("x{k}");
        writeln!(text, "offer src{k} p 10 {}\nprove src{k} m {}", proof(&delivery), hex(&delivery)).unwrap();
    }
    for i in 0..orders {
        // Ties, and rewards on both sides of every price.
        writeln!(text, "offer j{i:04} p {} {}", 20 + (i * 37) % 300, proof(&format!("x{}", i % 2))).unwrap();
    }
    text
}

// Higher prices ask for higher margins; every fifth asks for more than there is.
fn terms(count: usize) -> (Vec<u64>, Vec<u64>) {
    let unit = |i: usize| ((i * 53) % 256) as u64;
    (0..count).map(|i| (unit(i), if i % 5 == 4 { 1 << 40 } else { 1 + (i % 3) as u64 })).unzip()
}

fn scalar(mcp: &mut Mcp, slot: Option<usize>, extra: &Value, unit: u64, minimum: u64) -> Value {
    let mut args = json!({"unit_cost":unit,"min_margin":minimum,"prepare":true,"limit":LIMIT,"compact":true});
    args.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    mcp.call(slot, "reuse_exact", args)
}

// The first of the highest margins that are eligible, else the first of the highest.
fn best(rows: impl Iterator<Item = (bool, i64)>) -> usize {
    let rows: Vec<_> = rows.enumerate().collect();
    let key = |&(i, (eligible, margin)): &(usize, (bool, i64))| (eligible, margin, std::cmp::Reverse(i));
    rows.iter().max_by_key(|row| key(row)).unwrap().0
}

struct Choice {
    index: usize,
    plan: Value,
}

fn choose(mcp: &mut Mcp, slot: Option<usize>, way: &str, extra: &Value, units: &[u64], minima: &[u64]) -> Choice {
    let row = |v: &Value| (v["eligible"] == true, v["margin"].as_i64().unwrap());
    match way {
        "scalar" => {
            let plans: Vec<Value> = units.iter().zip(minima).map(|(u, m)| scalar(mcp, slot, extra, *u, *m)).collect();
            let index = best(plans.iter().map(row));
            // The ticket of an earlier preview is gone, so that the chosen one is asked for again.
            let last = index + 1 == units.len();
            let plan = if last { plans[index].clone() } else { scalar(mcp, slot, extra, units[index], minima[index]) };
            Choice { index, plan }
        }
        "two" => {
            let mut args = json!({"who":"m","costs":units,"limit":LIMIT});
            if let Some(resume) = extra.get("resume") {
                args["resume"] = resume.clone();
            }
            let costs = mcp.call(slot, "reuse_costs", args);
            let margins = costs["margins"].as_array().unwrap().iter().map(|v| v.as_i64().unwrap());
            let index = best(margins.zip(minima).map(|(margin, m)| (margin > 0 && margin >= *m as i64, margin)));
            Choice { index, plan: scalar(mcp, slot, extra, units[index], minima[index]) }
        }
        _ => {
            let mut args = json!({"unit_cost":units,"min_margin":minima,"prepare":true,"limit":LIMIT,"compact":true});
            args.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            if way == "winner" {
                args["winner_only"] = true.into();
            }
            let plan = mcp.call(slot, "reuse_exact", args);
            assert_eq!(plan.get("comparison").is_none(), way == "winner");
            Choice { index: plan["policy_index"].as_u64().unwrap() as usize, plan }
        }
    }
}

const FACTS: [&str; 8] = ["ids", "sources", "earned", "gross", "fee", "margin", "eligible", "revision"];

fn same(a: &Choice, b: &Choice, ticket: bool, what: &str) {
    for field in FACTS {
        assert_eq!(a.plan[field], b.plan[field], "{field} {what}");
    }
    assert!(!ticket || a.plan["ticket"] == b.plan["ticket"], "ticket {what}");
    // Without an eligible choice every index stands for nothing to do.
    assert!(a.index == b.index || a.plan["eligible"] == false, "{what}: {} {}", a.index, b.index);
}

fn agree(name: &str, conditions: usize, orders: usize) {
    let dir = Dir::new(&format!("{name}-{conditions}-{orders}"));
    dir.write(&ledger(orders));
    let (units, minima) = terms(conditions);
    let mut mcp = Mcp::open(&dir.0, &["--as", "m"]);
    let none = json!({});
    let expected = choose(&mut mcp, None, "scalar", &none, &units, &minima);
    for way in &WAYS[1..] {
        let choice = choose(&mut mcp, None, way, &none, &units, &minima);
        same(&choice, &expected, true, &format!("{way} {conditions} {orders}"));
    }
}

#[test]
fn every_way_to_choose_terms_gives_the_same_ticket() {
    for (conditions, orders) in [(1, 0), (1, 64), (8, 1), (8, 64), (8, 512), (128, 64)] {
        agree("terms", conditions, orders);
    }
}

// Below the minimum, ties, the last byte that fits, a watch that goes on, and another ledger in between.
#[test]
fn choices_at_every_edge_pay_once_and_the_same() {
    let line = "reuse j0000 m src0\n".len();
    let cases = [
        ("minimum", vec![5, 9], vec![1 << 30, 1 << 30], json!({})),
        ("tie", vec![7, 7, 7], vec![1, 1, 1], json!({})),
        ("bytes", vec![90, 3], vec![1, 1], json!({"max_event_bytes":3 * line})),
        ("byte_less", vec![90, 3], vec![1, 1], json!({"max_event_bytes":3 * line - 1})),
    ];
    for (name, units, minima, extra) in cases {
        let mut paid = Vec::new();
        for way in WAYS {
            // `reuse_costs` knows no byte budget.
            if way == "two" && name.starts_with("byte") {
                continue;
            }
            let dir = Dir::new(&format!("terms-{name}-{way}"));
            dir.write(&ledger(64));
            let before = dir.read();
            let mut mcp = Mcp::open(&dir.0, &["--as", "m"]);
            let choice = choose(&mut mcp, None, way, &extra, &units, &minima);
            assert_eq!(choice.plan["eligible"], name != "minimum");
            if name == "minimum" {
                assert!(choice.plan.get("ticket").is_none());
            } else {
                assert_eq!(choice.index, usize::from(name != "tie"), "{name} {way}");
                let commit = json!({"ticket":choice.plan["ticket"],"summary":true});
                mcp.call(None, "commit_exact", commit.clone());
                let once = dir.read();
                assert!(mcp.try_call(None, "commit_exact", commit).is_err());
                assert_eq!(dir.read(), once, "paid twice");
            }
            paid.push(dir.read()[before.len()..].to_string());
        }
        assert!(paid.iter().all(|text| *text == paid[0]), "{name}");
        let count = match name {
            "minimum" => 0,
            "bytes" => 3,
            "byte_less" => 2,
            _ => paid[0].lines().count(),
        };
        assert_eq!(paid[0].lines().count(), count);
    }
}

#[test]
fn a_resumed_watch_and_a_changed_ledger_keep_the_choice() {
    let (units, minima) = terms(8);
    let mut seen = Vec::new();
    for way in WAYS {
        let dir = Dir::new(&format!("terms-watch-{way}"));
        dir.write(&ledger(0));
        let mut mcp = Mcp::open(&dir.0, &["--as", "m"]);
        let ids = json!({"prefix":"j","first":"0000","count":64});
        let watch = mcp.call(None, "watch_phases", json!({"ids":ids,"counts_only":true}))["watch"].take();
        dir.append(&ledger(64)[ledger(0).len()..]);
        dir.append(&format!("offer unwatched p 9000 {}\n", proof("x0")));
        let first = mcp.call(
            None,
            "reuse_exact",
            json!({"watch":watch,"unit_cost":0,"min_margin":0,"prepare":true,"limit":LIMIT,"compact":true}),
        );
        let extra = json!({"resume":first["resume"]});
        let old = choose(&mut mcp, None, way, &extra, &units, &minima);
        assert!(!old.plan["ids"].as_str().unwrap().contains("unwatched"));
        // The best watched order goes.
        let gone = old.plan["ids"].as_str().unwrap().split(' ').next().unwrap().to_string();
        dir.append(&format!("cancel {gone} p\n"));
        let before = dir.read();
        let refusal = mcp.try_call(None, "commit_exact", json!({"ticket":old.plan["ticket"]})).unwrap_err();
        assert!(refusal.contains("ledger_changed") || refusal.contains("changed"), "{refusal}");
        assert_eq!(dir.read(), before);
        let new = choose(&mut mcp, None, way, &extra, &units, &minima);
        assert!(!new.plan["ids"].as_str().unwrap().contains(&gone));
        mcp.call(None, "commit_exact", json!({"ticket":new.plan["ticket"],"summary":true}));
        seen.push((old.index, new.index, dir.read()));
    }
    assert!(seen.iter().all(|one| *one == seen[0]));
}

// Slots under the same rights: each ticket is its own, and all else as the first slot has it with single terms.
#[test]
fn every_slot_chooses_as_with_single_terms_and_keeps_its_own_ticket() {
    const SLOTS: usize = 4;
    let dir = Dir::new("terms-slots");
    dir.write(&ledger(64));
    let mut router = Mcp::spawn(&dir.0, &["--sessions", &SLOTS.to_string(), "--as", "m"]);
    let none = json!({});
    let mut tickets = Vec::new();
    for slot in 0..SLOTS {
        router.request(Some(slot), "initialize", none.clone());
        let (units, minima) = terms(8 + slot);
        let expected = choose(&mut router, Some(slot), "scalar", &none, &units, &minima);
        for way in &WAYS[1..] {
            let choice = choose(&mut router, Some(slot), way, &none, &units, &minima);
            same(&choice, &expected, true, way);
        }
        tickets.push(expected.plan["ticket"].clone());
    }
    let before = dir.read();
    for slot in 0..SLOTS {
        let other = json!({"ticket":tickets[(slot + 1) % SLOTS]});
        assert!(router.try_call(Some(slot), "commit_exact", other).is_err());
    }
    assert_eq!(dir.read(), before);
}

fn measure(shared: bool) {
    const SLOTS: usize = 8;
    let sessions = if shared { SLOTS } else { 1 };
    for conditions in [1, 8, 128, 256] {
        for orders in [0, 1, 64, 512] {
            let dir = Dir::new(&format!("terms-m-{shared}-{conditions}-{orders}"));
            dir.write(&ledger(orders));
            let (units, minima) = terms(conditions);
            let mut expected: Option<Choice> = None;
            for way in WAYS {
                let mut mcp = if shared {
                    let mut router = Mcp::spawn(&dir.0, &["--sessions", &SLOTS.to_string(), "--as", "m"]);
                    (0..SLOTS).for_each(|slot| _ = router.request(Some(slot), "initialize", json!({})));
                    router
                } else {
                    Mcp::open(&dir.0, &["--as", "m"])
                };
                let (mut times, mut bytes, mut calls) = (Vec::new(), [0, 0], 0);
                let rounds = if way == "scalar" { 24 } else { 80 };
                for round in 0..rounds + SLOTS {
                    let before = [mcp.sent, mcp.received, mcp.calls];
                    let slot = shared.then_some(round % SLOTS);
                    let start = Instant::now();
                    let choice = choose(&mut mcp, slot, way, &json!({}), &units, &minima);
                    let time = micros(start);
                    // The first round of every slot only warms up.
                    if round >= SLOTS {
                        times.push(time);
                    }
                    bytes = [mcp.sent - before[0], mcp.received - before[1]];
                    calls = mcp.calls - before[2];
                    match &expected {
                        Some(expected) => same(&choice, expected, false, way),
                        None => expected = Some(choice),
                    }
                }
                let name = format!("terms.c{conditions}.o{orders}.{way}");
                measured(&format!("{name}.p50"), percentile(&times, 50), "us/choice");
                measured(&format!("{name}.p95"), percentile(&times, 95), "us/choice");
                measured(&format!("{name}.sent"), bytes[0], "bytes/choice");
                measured(&format!("{name}.received"), bytes[1], "bytes/choice");
                measured(&format!("{name}.calls"), calls, "calls/choice");
                measured(&format!("{name}.peak"), mcp.close(), "KiB/process");
            }
            let index = expected.unwrap().index;
            println!("answered terms.c{conditions}.o{orders}.s{sessions}.index = {index}");
        }
    }
}

#[test]
#[ignore = "a measurement"]
fn crowd_terms_1() {
    under("alone", 1, 1, 1, "choice");
    measure(false);
}

#[test]
#[ignore = "a measurement"]
fn crowd_terms_8() {
    under("shared", 1, 8, 1, "choice");
    measure(true);
}
