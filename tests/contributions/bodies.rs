// #11: one public body for many orders. A `prove` line carries a body and is judged; a `reuse` line names the
// paid order that has both, so the lines of the ledger count bodies, judgments and payments.
use super::*;
use agent::{check, proof};
use std::time::Instant;

const RULE: &str = "starts report";

fn names(n: usize) -> Vec<String> {
    (0..n).map(|i| format!("j{i:02}")).collect()
}

/// `n` orders, dealt out in turn to `rules`.
fn orders(n: usize, rules: &[&str]) -> String {
    let mut data: String = rules.iter().map(|rule| check(rule)).collect();
    data += "deposit p 100000\ngrant q 1000\n";
    for (i, id) in names(n).iter().enumerate() {
        let (payer, by) = (["p", "p", "q"][i % 3], ["", "maker "][i % 2]);
        data += &format!("offer {id} {payer} {} {by}{}\n", 10 + i, proof(rules[i % rules.len()]));
    }
    data
}

fn give(n: usize, text: &str, reuse: bool) -> Value {
    json!({"ids":names(n),"text":text,"reuse":reuse})
}

#[test]
fn one_check_keeps_one_body_and_judges_once_while_every_order_is_paid() {
    for (n, rules) in [(1, &[RULE][..]), (2, &[RULE]), (64, &[RULE]), (2, &[RULE, "has x"]), (64, &[RULE, "has x"])] {
        let market = Market::new(&format!("once{n}-{}", rules.len()), &orders(n, rules));
        let mut agent = Agent::new(&market.0, MAKER);
        assert_eq!(agent.ok("give_many", give(n, "report x", true))["status"], "paid");
        let ledger = file(&market);
        assert_eq!(events(&ledger, "prove"), rules.len(), "bodies and judgments of {n}");
        assert_eq!(events(&ledger, "reuse"), n - rules.len());
        let paid = earnings(&mut agent, "maker", &names(n), 0);
        assert_eq!(ids_of(&paid["ids_by_status"]["paid"]).len(), n);
    }
}

#[test]
fn a_shared_body_is_paid_and_read_as_separate_ones_also_after_replay() {
    let (n, rules) = (64, [RULE, "has x"]);
    let ids = names(n);
    let answers = [false, true].map(|reuse| {
        let market = Market::new(&format!("same-{reuse}"), &orders(n, &rules));
        let mut agent = Agent::new(&market.0, MAKER);
        let receipt = agent.ok("give_many", give(n, "report x 한글", reuse));
        let mut calls = vec![
            ("claims", json!({"ids":ids})),
            ("earnings", json!({"who":"maker","ids":ids,"cost":7})),
            ("balances", json!({"people":["maker","p","q"]})),
            ("audit", json!({})),
        ];
        calls.extend(ids.iter().map(|id| ("read", json!({"id":id}))));
        let live: Vec<_> = calls.iter().map(|(name, args)| agent.ok(name, args.clone())).collect();
        assert_eq!(live, replayed(&format!("again-{reuse}"), "maker", &file(&market), &calls));
        for field in ["gross", "fee", "net"] {
            assert_eq!(receipt[field], live[1][field]);
        }
        assert!(live[4..].iter().all(|read| read["value"] == "report x 한글"));
        (receipt, live)
    });
    assert_eq!(answers[0], answers[1]);
}

#[test]
fn a_refused_shared_delivery_writes_nothing() {
    let mut data = orders(64, &[RULE]);
    data += &format!(
        "deposit maker 100\noffer extra p 9 {0}\noffer theirs p 9 rival {0}\noffer own maker 9 {0}\noffer gone p 9 {0}\ncancel gone p\noffer hash p 9 sha256-{1}\noffer judged p 9\n",
        proof(RULE),
        deals::hash(b"report another")
    );
    let market = Market::new("refused", &data);
    let mut agent = Agent::new(&market.0, MAKER);
    let mut all = names(64);
    all.push("extra".into());
    let long = "report ".repeat(1200);
    let huge = "report ".repeat(160_000);
    for reuse in [true, false] {
        for (ids, text, why) in [
            (json!(["j00", "j00"]), "report", "Duplicate job ID"),
            (json!(["j00", "theirs"]), "report", "Job unavailable to this maker"),
            (json!(["j00", "own"]), "report", "Job unavailable to this maker"),
            (json!(["j00", "gone"]), "report", "Job unavailable to this maker"),
            (json!(["j00", "none"]), "report", "unknown job"),
            (json!(["j00", "judged"]), "report", "has no hash"),
            (json!(["j00", "j01"]), "draft", "this isn't what j00 wants"),
            (json!(["j00", "hash"]), "report", "this isn't what hash wants"),
            (json!(all), "report", "-32602"),
            (json!(["j00", "j01"]), &long, "more than 4096 bytes"),
            (json!(["j00", "j01"]), &huge, "request exceeds 1 MiB"),
        ] {
            let said = refusal(&mut agent, "give_many", json!({"ids":ids,"text":text,"reuse":reuse}));
            assert!(said.contains(why), "{ids} {reuse}: {said}");
            assert_eq!(file(&market), data, "{said}");
        }
    }
    let review = json!({"ids":["j00"],"text":"report","reuse":true,"review_id":deals::hash(b"another review")});
    assert!(refusal(&mut agent, "give_many", review).contains("delivery_changed"));
    // 64 separate copies pass 1 MiB before one shared copy does.
    let large = "report ".repeat(1300);
    let separate = refusal(&mut agent, "give_many", give(64, &large, false));
    assert!(separate.contains("exceed 1 MiB"), "{separate}");
    assert_eq!(file(&market), data);
}

#[test]
fn a_cut_or_missing_body_never_confirms_a_payment() {
    let before = orders(4, &[RULE]);
    let market = Market::new("cut", &before);
    Agent::new(&market.0, MAKER).ok("give_many", give(4, "report", true));
    let after = file(&market);
    let written: Vec<&str> = after[before.len()..].split_inclusive('\n').collect();
    assert_eq!(written.len(), 4);
    let calls = [("phases", json!({"ids":names(4),"revision":"latest"}))];
    for whole in 0..4 {
        // The machine stops in the middle of line `whole`.
        let line = written[whole];
        let torn = before.clone() + &written[..whole].concat() + &line[..line.len() / 2];
        let phases = replayed(&format!("cut{whole}"), "maker", &torn, &calls)[0]["phases"].clone();
        for (i, phase) in phases.as_array().unwrap().iter().enumerate() {
            assert_eq!(phase, if i < whole { "paid" } else { "offered" }, "{whole} {i}");
        }
        let market = Market::new(&format!("body{whole}"), &torn);
        let mut agent = Agent::new(&market.0, MAKER);
        for id in &names(4)[..whole] {
            assert_eq!(agent.ok("read", json!({"id":id}))["value"], "report");
        }
    }
    // The line with the body is lost and those that name it are left.
    let market = Market::new("bodiless", &(before.clone() + &written[1..].concat()));
    let said = refusal(&mut Agent::new(&market.0, &[]), "earnings", json!({"who":"maker","ids":names(4),"cost":0}));
    assert!(said.contains("j00 is Offered, not Paid"), "{said}");
}

#[test]
#[ignore = "a measurement"]
fn shared_bodies_cost() {
    const ROUNDS: usize = 20;
    let text = "report ".repeat(585);
    for n in [1, 2, 64] {
        for reuse in [false, true] {
            let name = format!("bodies.{n}.{}", if reuse { "shared" } else { "separate" });
            let (mut pays, mut replays, mut bytes) = (vec![], vec![], 0);
            for round in 0..ROUNDS {
                let before = orders(n, &[RULE]);
                let market = Market::new(&format!("cost{n}-{reuse}-{round}"), &before);
                let mut agent = Agent::new(&market.0, MAKER);
                agent.ok("ledger_head", json!({}));
                let start = Instant::now();
                agent.ok("give_many", give(n, &text, reuse));
                pays.push(start.elapsed().as_micros());
                let ledger = file(&market);
                bytes = ledger.len() - before.len();
                let other = Market::new(&format!("replay{n}-{reuse}-{round}"), &ledger);
                let mut agent = Agent::new(&other.0, &[]);
                let start = Instant::now();
                agent.ok("ledger_head", json!({}));
                replays.push(start.elapsed().as_micros());
                if round == 0 {
                    measured(&format!("{name}.bodies"), events(&ledger, "prove"), "bodies/group");
                    measured(&format!("{name}.judgments"), events(&ledger, "prove"), "judgments/group");
                    answered(&format!("{name}.paid"), events(&ledger, "prove") + events(&ledger, "reuse"));
                }
            }
            measured(&format!("{name}.ledger"), bytes, "bytes/group");
            for (what, mut all) in [("deliver", pays), ("replay", replays)] {
                all.sort_unstable();
                measured(&format!("{name}.{what}.p50"), all[ROUNDS / 2], "us");
                measured(&format!("{name}.{what}.p95"), all[ROUNDS * 95 / 100], "us");
            }
        }
    }
}
