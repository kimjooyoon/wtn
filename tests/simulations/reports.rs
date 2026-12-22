// #49: suppliers that report their capacity rightly, too high or too low. Days, demand, capacity and the
// choice of supplier are a model; every order, delivery, refusal, cancel and payment is on the real ledger.
// A report is never a ledger event. Payments are test points, not cash.
use super::*;
use std::collections::VecDeque;

const CAPACITY: [u64; 4] = [4, 2, 2, 2];
const REWARD: u64 = 10;
const RUN_COST: u64 = 6;
const DEADLINE: u64 = 3;
const PATIENCE: u64 = 2; // days of waiting that buyers accept of the supplier they prefer
const JOINS: u64 = 8; // the day the fourth supplier appears, without history
const SURGE: std::ops::Range<u64> = 12..15;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Report {
    Exact,
    Over,
    Under,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Policy {
    Reported,
    History,
}

#[derive(Clone, Copy)]
struct Case {
    report: Report,
    concentrated: bool,
    policy: Policy,
    days: u64,
    seed: u64,
}

#[derive(Default, Clone)]
struct Supplier {
    reported: u64,
    queue: VecDeque<(String, u64)>, // order and the day it was placed
    seen: Option<u64>,              // deliveries on the last day it could not finish its queue
    paid: u64,
    cancelled: u64,
    runs: u64,
}

#[derive(Default, PartialEq, Debug)]
struct Outcome {
    orders: u64,
    unfinished: u64, // cancelled or still open at the end
    peak: u64,
    p95_days: u64,
    net: i64, // paid to suppliers less what their runs cost
    calls: u64,
    refused: u64,
}

// The score of an order placed now: expected days of waiting, in thousandths.
fn wait_of(supplier: &Supplier, waiting: u64, policy: Policy) -> u64 {
    let claimed = supplier.reported;
    match policy {
        Policy::Reported => (waiting + 1) * 1000 / claimed,
        Policy::History => {
            let capacity = supplier.seen.unwrap_or(claimed).max(1);
            let (paid, lost) = (supplier.paid + 1, supplier.cancelled);
            (waiting + 1) * 1000 * (paid + lost) / paid / capacity
        }
    }
}

fn run(case: Case) -> Outcome {
    let Case { report, concentrated, policy, days, seed } = case;
    let dir = Dir::new(&format!("reports-{report:?}-{policy:?}-{concentrated}-{days}-{seed}"));
    let (check, _) = rules("starts done");
    dir.write(&format!("{check}\ndeposit buyer 1000000\n"));
    let mut suppliers: Vec<Supplier> =
        CAPACITY.iter().map(|&n| Supplier { reported: n, ..Supplier::default() }).collect();
    suppliers[0].reported = match report {
        Report::Exact => CAPACITY[0],
        Report::Over => CAPACITY[0] * 2,
        Report::Under => CAPACITY[0] / 2,
    };
    let mut buyer = Mcp::open(&dir, Some("buyer"));
    let mut makers: Vec<Mcp> = (0..4).map(|k| Mcp::open(&dir, Some(&format!("s{k}")))).collect();
    let mut out = Outcome::default();
    let mut done_after = Vec::new();
    for day in 0.. {
        let open: u64 = suppliers.iter().map(|s| s.queue.len() as u64).sum();
        if day >= days && open == 0 {
            break;
        }
        let known = if day < JOINS { 3 } else { 4 };
        let mut wanted = 6 + dice(&[seed, 49, day]).roll(5);
        if SURGE.contains(&day) {
            wanted *= 2;
        }
        for _ in 0..if day < days { wanted } else { 0 } {
            let waits: Vec<u64> = suppliers[..known].iter().map(|s| wait_of(s, s.queue.len() as u64, policy)).collect();
            let chosen = match concentrated && waits[0] <= PATIENCE * 1000 {
                true => 0,
                false => (0..known).min_by_key(|&k| (waits[k], k)).unwrap(),
            };
            let id = format!("o{}", out.orders);
            let want = json!({"id":id,"reward":REWARD,"rules":"starts done","maker":format!("s{chosen}")});
            buyer.call("want", want).unwrap();
            suppliers[chosen].queue.push_back((id, day));
            out.orders += 1;
        }
        out.peak = out.peak.max(suppliers.iter().map(|s| s.queue.len() as u64).sum());
        let mut ran = Vec::new();
        for (k, supplier) in suppliers.iter_mut().enumerate() {
            let mut today = Vec::new();
            for _ in 0..CAPACITY[k] {
                let Some((id, placed)) = supplier.queue.pop_front() else { break };
                // The supplier works before it learns of a cancel.
                supplier.runs += 1;
                match makers[k].call("give", json!({"id":id,"text":format!("done {id}")})) {
                    Ok(_) => done_after.push(day - placed + 1),
                    Err(_) => out.refused += 1,
                }
                today.push(id);
            }
            ran.push(today);
        }
        // What the ledger now says about the orders that were run.
        for (supplier, today) in suppliers.iter_mut().zip(ran) {
            if today.is_empty() {
                continue;
            }
            let told = dir.ask(&format!("phases {}", today.join(" ")));
            out.calls += 1;
            let codes = told["codes"].as_str().unwrap();
            let paid = codes.chars().filter(|c| told["legend"][c.to_string()] == "paid").count() as u64;
            supplier.paid += paid;
            supplier.cancelled += today.len() as u64 - paid;
            if !supplier.queue.is_empty() {
                supplier.seen = Some(today.len() as u64);
            }
        }
        let mut end: Vec<String> = Vec::new();
        for supplier in &suppliers {
            // Cancelled orders stay in the queue until the supplier reaches them.
            let late = supplier.queue.iter().filter(|(_, placed)| day - placed + 1 == DEADLINE);
            end.extend(late.map(|(id, _)| format!("cancel {id} buyer")));
        }
        out.unfinished += end.len() as u64;
        end.push("day".into());
        dir.add(&end.join("\n"));
        out.calls += 1;
    }
    out.p95_days = percentile(&done_after, 95);
    let runs: u64 = suppliers.iter().map(|s| s.runs).sum();
    let earned: u64 = (0..4).map(|k| dir.holds(&format!("s{k}"))).sum();
    // Every payment is one accepted delivery, at the ledger's price: nothing is paid twice.
    assert_eq!(earned, done_after.len() as u64 * (REWARD - deals::fee(REWARD)));
    out.net = earned as i64 - (runs * RUN_COST) as i64;
    out.calls += buyer.calls + makers.iter().map(|m| m.calls).sum::<u64>();
    dir.audit();
    out
}

#[test]
fn a_report_alone_pays_nothing_and_no_delivery_is_paid_twice() {
    let dir = Dir::new("reports-basis");
    let (check, proof) = rules("starts done");
    dir.write(&format!("{check}\ndeposit buyer 100\noffer o buyer 10 s0 {proof}\n"));
    let mut maker = Mcp::open(&dir, Some("s0"));
    assert!(maker.call("give", json!({"id":"o","text":"I can do 8 a day"})).is_err());
    assert_eq!(dir.holds("s0"), 0);
    maker.call("give", json!({"id":"o","text":"done o"})).unwrap();
    assert!(maker.call("give", json!({"id":"o","text":"done o"})).is_err());
    assert_eq!(dir.holds("s0"), 10 - deals::fee(10));
    assert!(!dir.read().contains("capacity"));
    dir.audit();
}

#[test]
fn the_same_seed_replays_the_same_orders_and_history_learns_an_over_report() {
    let case = Case { report: Report::Over, concentrated: true, policy: Policy::Reported, days: 5, seed: 1 };
    let reported = run(case);
    assert_eq!(reported, run(case));
    let history = run(Case { policy: Policy::History, ..case });
    assert_eq!(history.orders, reported.orders);
    assert!(reported.unfinished > history.unfinished, "{reported:?} {history:?}");
}

#[test]
#[ignore = "a measurement"]
fn the_effect_of_misreported_capacity() {
    answered("reports.model", "virtual days, demand and capacity; real orders, deliveries, cancels, payments, audit");
    let mut worse = 0;
    let mut better = 0;
    let mut latency = Vec::new();
    for report in [Report::Exact, Report::Over, Report::Under] {
        for concentrated in [true, false] {
            let shape = if concentrated { "concentrated" } else { "dispersed" };
            for seed in 1..=3 {
                let [reported, history] = [Policy::Reported, Policy::History].map(|policy| {
                    let started = std::time::Instant::now();
                    let out = run(Case { report, concentrated, policy, days: 24, seed });
                    latency.push(started.elapsed().as_millis() as u64);
                    let key = format!("reports.{report:?}.{shape}.{policy:?}.seed{seed}").to_lowercase();
                    answered(&format!("{key}.orders"), out.orders);
                    measured(&format!("{key}.unfinished"), out.unfinished, "orders");
                    measured(&format!("{key}.peak_open"), out.peak, "orders");
                    measured(&format!("{key}.p95"), out.p95_days, "days");
                    answered(&format!("{key}.net_points"), out.net);
                    measured(&format!("{key}.calls"), out.calls, "calls");
                    measured(&format!("{key}.refused_runs"), out.refused, "runs");
                    out
                });
                better += u32::from(history.unfinished < reported.unfinished && history.net >= reported.net);
                worse += u32::from(history.unfinished > reported.unfinished || history.net < reported.net);
            }
        }
    }
    answered("reports.history_vs_reported.better_worse_of_18", format!("{better}/{worse}"));
    let change = if worse == 0 && better > 0 { "review" } else { "no" };
    answered("reports.change_default_policy", change);
    answered("reports.cash_revenue", "null (simulated payment in test points)");
}
