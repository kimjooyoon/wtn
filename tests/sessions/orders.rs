// #54: shared orders sent to all workers or to one owner each. Time is virtual and deterministic;
// deliveries, refusals and payments are those of real `wtn` processes. Nothing in the ledger changes.
use super::*;
use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;

const REWARD: u64 = 10;
const NOTICE: u64 = 2;
const LEASE: u64 = 30;
const LATE: u64 = 100;
const AWAY: u64 = 200;
const BACKLOG_AT: u64 = 2000;
const RESTARTS: [u64; 2] = [500, 1500];
const TOKENS: u64 = 100;
const END: u64 = 200_000;

pub fn chance(key: &str) -> u64 {
    u64::from_str_radix(&deals::hash(key.as_bytes())[..8], 16).unwrap()
}

#[derive(Clone, Copy, PartialEq)]
enum Policy {
    Broadcast,
    Owner,
}

#[derive(PartialEq)]
enum State {
    Open,
    Paid(u64),
    Cancelled,
}

struct Order {
    id: String,
    // The one worker a private order may reach.
    only: Option<usize>,
    cancel_at: Option<u64>,
    state: State,
    owner: Option<(usize, u64)>,
}

#[derive(Clone, Copy)]
enum Work {
    Idle,
    Away(u64),
    Busy { order: usize, start: u64, length: u64, answer_at: u64, stop_at: Option<u64>, departs: bool, deaf: bool },
}

#[derive(Default)]
struct Seen {
    runs: u64,
    tokens: u64,
    paying_tokens: u64,
    paid: usize,
    cancelled: usize,
    lost: usize,
    twice: usize,
    refused: usize,
    outside_scope: usize,
    backlog: usize,
    done_at: Vec<u64>,
    net: u64,
    fees: u64,
    private_paid: usize,
}

fn orders(count: usize, workers: usize) -> Vec<Order> {
    (0..count)
        .map(|j| {
            let id = format!("o{j}");
            let only = chance(&format!("private {j}"))
                .is_multiple_of(10)
                .then(|| chance(&format!("to {j}")) as usize % workers);
            let cancel_at =
                chance(&format!("cancel {j}")).is_multiple_of(20).then(|| chance(&format!("when {j}")) % 3000);
            Order { id, only, cancel_at, state: State::Open, owner: None }
        })
        .collect()
}

fn ledger(orders: &[Order]) -> String {
    let check = format!("check-{}", deals::hash(b"starts done"));
    let mut text = format!("deposit p {}\ncheck {}\n", orders.len() as u64 * REWARD, hex("starts done"));
    for order in orders {
        let maker = order.only.map_or(String::new(), |w| format!(" m{w}"));
        writeln!(text, "offer {} p {REWARD}{maker} {check}", order.id).unwrap();
    }
    text
}

fn deliver(mcp: &mut Mcp, id: &str) -> bool {
    mcp.try_call(None, "give", json!({"id":id,"text":format!("done {id}")})).is_ok()
}

fn simulate(name: &str, count: usize, workers: usize, policy: Policy) -> Seen {
    let dir = Dir::new(name);
    let mut orders = orders(count, workers);
    dir.write(&ledger(&orders));
    let mut makers: Vec<Mcp> = (0..workers).map(|w| Mcp::open(&dir.0, &["--as", &format!("m{w}")])).collect();
    let mut work = vec![Work::Idle; workers];
    let mut tried: Vec<HashSet<usize>> = vec![HashSet::new(); workers];
    let mut attempts = BTreeMap::<usize, usize>::new();
    let mut seen = Seen::default();
    let (mut low, mut open) = (0, count);
    let mut now = 0;
    while open > 0 || work.iter().any(|w| matches!(w, Work::Busy { .. })) {
        assert!(now < END, "{open} orders still open at tick {now}");
        if RESTARTS.contains(&now) {
            // A restarted coordinator knows only what the ledger says. Workers carry on.
            let ids: Vec<&str> = orders.iter().map(|o| o.id.as_str()).collect();
            let phases = makers[0].call(None, "phases", json!({"ids":ids}));
            for (order, phase) in orders.iter_mut().zip(phases["phases"].as_array().unwrap()) {
                order.owner = None;
                assert_eq!(phase == "offered", order.state == State::Open, "{} {phase}", order.id);
            }
            tried.iter_mut().for_each(HashSet::clear);
        }
        for (j, order) in orders.iter_mut().enumerate().skip(low) {
            if order.state == State::Open && order.cancel_at == Some(now) {
                dir.append(&format!("cancel {} p\n", order.id));
                order.state = State::Cancelled;
                seen.cancelled += 1;
                open -= 1;
                stop(&mut work, j, now + NOTICE);
            }
        }
        for w in 0..workers {
            match work[w] {
                Work::Away(until) if until <= now => work[w] = Work::Idle,
                Work::Busy { start, length, departs: true, .. } if now >= start + length / 2 => {
                    seen.tokens += length / 2 * TOKENS;
                    work[w] = Work::Away(now + AWAY);
                }
                Work::Busy { start, length, stop_at: Some(at), .. } if now >= at => {
                    seen.tokens += (at - start).min(length) * TOKENS;
                    work[w] = Work::Idle;
                }
                Work::Busy { order, length, answer_at, .. } if now >= answer_at => {
                    seen.tokens += length * TOKENS;
                    work[w] = Work::Idle;
                    let accepted = deliver(&mut makers[w], &orders[order].id);
                    // The ledger takes the first delivery of an open order and nothing else.
                    assert_eq!(accepted, orders[order].state == State::Open, "{}", orders[order].id);
                    if accepted {
                        orders[order].state = State::Paid(now);
                        seen.paying_tokens += length * TOKENS;
                        open -= 1;
                        stop(&mut work, order, now + NOTICE);
                    } else {
                        seen.refused += 1;
                    }
                }
                _ => {}
            }
        }
        while low < count && orders[low].state != State::Open {
            low += 1;
        }
        for order in &mut orders[low..] {
            if order.owner.is_some_and(|(_, until)| until <= now) {
                order.owner = None;
            }
        }
        for w in 0..workers {
            if !matches!(work[w], Work::Idle) {
                continue;
            }
            let next = (low..count).find(|&j| {
                let order = &orders[j];
                order.state == State::Open
                    && order.only.is_none_or(|only| only == w)
                    && match policy {
                        Policy::Broadcast => !tried[w].contains(&j),
                        Policy::Owner => order.owner.is_none(),
                    }
            });
            let Some(j) = next else {
                // Nothing left that it has not tried: what is still open may have lost its runner.
                tried[w].retain(|&j| orders[j].state != State::Open || work.iter().any(|k| running(k, j)));
                continue;
            };
            let attempt = attempts.entry(j).or_default();
            *attempt += 1;
            let key = format!("{j} {w} {attempt}");
            let length = 10 + chance(&format!("length {j} {w}")) % 11;
            let fate = chance(&format!("fate {key}")) % 20;
            let (departs, late) = (fate == 0, fate == 1);
            let answer_at = now + length + if late { LATE } else { 0 };
            work[w] =
                Work::Busy { order: j, start: now, length, answer_at, stop_at: None, departs, deaf: departs || late };
            tried[w].insert(j);
            orders[j].owner = Some((w, now + LEASE));
            seen.runs += 1;
            seen.outside_scope += usize::from(orders[j].only.is_some_and(|only| only != w));
        }
        now += 1;
    }
    let written = dir.read();
    for order in &orders {
        let deliveries = written.lines().filter(|line| line.starts_with(&format!("prove {} ", order.id))).count();
        seen.twice += usize::from(deliveries > 1);
        match order.state {
            State::Paid(at) => {
                assert_eq!(deliveries, 1, "{}", order.id);
                seen.paid += 1;
                seen.private_paid += usize::from(order.only.is_some());
                seen.done_at.push(at);
            }
            State::Cancelled => assert_eq!(deliveries, 0, "{}", order.id),
            State::Open => seen.lost += 1,
        }
        seen.backlog += usize::from(match order.state {
            State::Paid(at) => at > BACKLOG_AT,
            State::Cancelled => false,
            State::Open => true,
        });
    }
    let people: Vec<String> = (0..workers).map(|w| format!("m{w}")).collect();
    // At most 64 names in a question.
    let balances = makers[0].call(None, "balances", json!({"people":people}));
    let audit = makers[0].call(None, "audit", json!({}));
    seen.net = balances["accounts"].as_object().unwrap().values().map(|a| a["earned"].as_u64().unwrap()).sum();
    seen.fees = audit["places"]["fees"].as_u64().unwrap();
    assert_eq!((&audit["adds_up"], &audit["places"]["held"]), (&json!(true), &json!(0)), "{audit}");
    assert_eq!(seen.net + seen.fees, seen.paid as u64 * REWARD);
    makers.into_iter().for_each(|mcp| _ = mcp.close());
    seen
}

fn running(work: &Work, order: usize) -> bool {
    matches!(work, Work::Busy { order: j, deaf: false, .. } if *j == order)
}

// Those who can hear stop working on a paid or cancelled order.
fn stop(work: &mut [Work], order: usize, at: u64) {
    for worker in work {
        if let Work::Busy { order: j, stop_at, deaf: false, .. } = worker
            && *j == order
        {
            stop_at.get_or_insert(at);
        }
    }
}

fn measure(workers: usize) {
    under("alone", workers, workers, workers, "publish-to-paid-in-virtual-ticks");
    let mut all = Vec::new();
    for (policy, label) in [(Policy::Broadcast, "broadcast"), (Policy::Owner, "owner")] {
        let name = format!("orders.w{workers}.{label}");
        let seen = simulate(&format!("orders-{workers}-{label}"), 1000, workers, policy);
        let paid = seen.paid as u64;
        measured(&format!("{name}.runs"), seen.runs as f64 / paid as f64, "runs/completion");
        measured(&format!("{name}.wasted"), (seen.tokens - seen.paying_tokens) / paid, "tokens/completion");
        measured(&format!("{name}.done.p95"), percentile(&seen.done_at, 95), "ticks/order");
        measured(&format!("{name}.makespan"), seen.done_at.iter().max().unwrap(), "ticks/run");
        measured(&format!("{name}.backlog_at_{BACKLOG_AT}"), seen.backlog, "orders/run");
        measured(&format!("{name}.lost"), seen.lost, "orders/run");
        measured(&format!("{name}.paid_twice"), seen.twice, "orders/run");
        measured(&format!("{name}.refused"), seen.refused, "deliveries/run");
        // Less is better everywhere, so what the payer spends and workers do not get is the fee.
        measured(&format!("{name}.fees"), seen.fees, "points/run");
        println!("answered {name}.net_payout = {}", seen.net);
        println!("answered {name}.paid_cancelled_private = {} {} {}", seen.paid, seen.cancelled, seen.private_paid);
        println!("answered {name}.outside_private_scope = {}", seen.outside_scope);
        all.push(seen);
    }
    let [broadcast, owner] = &all[..] else { unreachable!() };
    let is_safe = owner.lost == 0 && owner.twice == 0 && owner.paid >= broadcast.paid;
    let is_as_fast = owner.done_at.iter().max() <= broadcast.done_at.iter().max();
    let default = if is_safe && is_as_fast { "owner" } else { "keep" };
    println!("answered orders.w{workers}.default = {default}");
}

#[test]
#[ignore = "a measurement"]
fn crowd_orders_1() {
    measure(1);
}

#[test]
#[ignore = "a measurement"]
fn crowd_orders_8() {
    measure(8);
}

#[test]
#[ignore = "a measurement"]
fn crowd_orders_64() {
    measure(64);
}

#[test]
fn late_departed_cancelled_and_restarted_orders_pay_once_within_scope() {
    let [broadcast, owner] = [(Policy::Broadcast, "b"), (Policy::Owner, "o")]
        .map(|(policy, label)| simulate(&format!("orders-small-{label}"), 200, 8, policy));
    for seen in [&broadcast, &owner] {
        assert_eq!((seen.lost, seen.twice, seen.outside_scope), (0, 0, 0));
        assert_eq!(seen.paid + seen.cancelled, 200);
        assert!(seen.cancelled > 0 && seen.private_paid > 0 && seen.refused > 0);
    }
    assert!(owner.runs < broadcast.runs);
}

#[test]
fn a_private_order_is_refused_to_others() {
    let dir = Dir::new("orders-private");
    let mut one = orders(1, 1);
    one[0].only = Some(1);
    dir.write(&ledger(&one));
    for (who, accepted) in [("m0", false), ("m1", true)] {
        let mut mcp = Mcp::open(&dir.0, &["--as", who]);
        assert_eq!(deliver(&mut mcp, "o0"), accepted, "{who}");
        mcp.close();
    }
}
