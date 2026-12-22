// #17: participants and concurrent executions, set apart, behind a bounded queue that takes turns.
use super::*;
use std::collections::{BTreeMap, VecDeque};
use std::fmt::Write as _;
use std::sync::{Barrier, Condvar, Mutex};

const RULES: &str = "starts done";
const REWARD: u64 = 10;
const JOBS: usize = 200;
const REPEATS: usize = 3;
const DEADLINE: Duration = Duration::from_secs(10);

pub fn text(id: &str) -> Value {
    json!({"id":id,"text":format!("done {id}")})
}

// `orders` as (id, maker); an empty maker leaves the order open to all.
pub fn market(orders: impl Iterator<Item = (String, String)>) -> String {
    let check = format!("check-{}", deals::hash(RULES.as_bytes()));
    let mut offers = String::new();
    let mut count = 0;
    for (id, maker) in orders {
        let space = if maker.is_empty() { "" } else { " " };
        writeln!(offers, "offer {id} p {REWARD}{space}{maker} {check}").unwrap();
        count += 1;
    }
    format!("deposit p {}\ncheck {}\n{offers}", count * REWARD, hex(RULES))
}

fn independent(participants: usize, jobs: usize) -> String {
    market((0..jobs).map(|j| (format!("o{j}"), format!("m{}", j % participants))))
}

// Deliveries written for each order.
pub fn paid(dir: &Dir) -> BTreeMap<String, usize> {
    let mut paid = BTreeMap::new();
    for line in dir.read().lines() {
        if let Some(id) = line.strip_prefix("prove ").and_then(|rest| rest.split(' ').next()) {
            *paid.entry(id.to_string()).or_default() += 1;
        }
    }
    paid
}

pub fn adds_up(dir: &Dir) -> Value {
    let mut mcp = Mcp::open(&dir.0, &[]);
    let audit = mcp.call(None, "audit", json!({}));
    mcp.close();
    assert_eq!(audit["adds_up"], true, "{audit}");
    audit
}

// The explicit answer of a full queue: nothing was taken, offer again after a place frees.
#[derive(Debug, PartialEq)]
struct Saturated;

struct Queue<T> {
    all: usize,
    each: usize,
    queued: usize,
    waiting: BTreeMap<usize, VecDeque<T>>,
    turns: VecDeque<usize>,
}

impl<T> Queue<T> {
    fn new(all: usize, each: usize) -> Self {
        Self { all, each, queued: 0, waiting: BTreeMap::new(), turns: VecDeque::new() }
    }
    fn offer(&mut self, maker: usize, job: T) -> Result<(), Saturated> {
        let own = self.waiting.entry(maker).or_default();
        if self.queued == self.all || own.len() == self.each {
            return Err(Saturated);
        }
        if own.is_empty() {
            self.turns.push_back(maker);
        }
        own.push_back(job);
        self.queued += 1;
        Ok(())
    }
    // One job of the maker whose turn it is.
    fn take(&mut self) -> Option<(usize, T)> {
        let maker = self.turns.pop_front()?;
        let own = self.waiting.get_mut(&maker).unwrap();
        let job = own.pop_front().unwrap();
        if !own.is_empty() {
            self.turns.push_back(maker);
        }
        self.queued -= 1;
        Some((maker, job))
    }
}

struct Done {
    maker: usize,
    wait_us: u64,
    total_us: u64,
    paid: bool,
    late: bool,
    peak: u64,
    bytes: u64,
    calls: u64,
}

struct Run {
    done: Vec<Done>,
    most_at_once: usize,
    saturated: usize,
    wall_us: u64,
}

// Each job is a new process of its maker: a deterministic client, no model behind it.
fn deliver(dir: &Path, maker: usize, id: &str) -> (bool, u64, u64, u64) {
    let mut mcp = Mcp::open(dir, &["--as", &format!("m{maker}")]);
    let paid = mcp.try_call(None, "give", text(id)).is_ok();
    let (bytes, calls) = (mcp.sent + mcp.received, mcp.calls);
    (paid, mcp.close(), bytes, calls)
}

// `jobs` in the order they arrive, as (maker, order). Never more than `at_once` run.
fn coordinate(dir: &Dir, jobs: &[(usize, String)], at_once: usize, all: usize, each: usize, limit: Duration) -> Run {
    struct State<'a> {
        queue: Queue<(&'a str, Instant)>,
        closed: bool,
        running: usize,
        most: usize,
    }
    let state = Mutex::new(State { queue: Queue::new(all, each), closed: false, running: 0, most: 0 });
    let (ready, space) = (Condvar::new(), Condvar::new());
    let done = Mutex::new(Vec::with_capacity(jobs.len()));
    let began = Instant::now();
    let mut saturated = 0;
    thread::scope(|scope| {
        for _ in 0..at_once {
            scope.spawn(|| {
                loop {
                    let (maker, (id, offered)) = {
                        let mut s = state.lock().unwrap();
                        loop {
                            if let Some(job) = s.queue.take() {
                                s.running += 1;
                                s.most = s.most.max(s.running);
                                break job;
                            }
                            if s.closed {
                                return;
                            }
                            s = ready.wait(s).unwrap();
                        }
                    };
                    space.notify_one();
                    let wait_us = micros(offered);
                    let (paid, peak, bytes, calls) = deliver(&dir.0, maker, id);
                    let total_us = micros(offered);
                    let late = offered.elapsed() > limit;
                    state.lock().unwrap().running -= 1;
                    done.lock().unwrap().push(Done { maker, wait_us, total_us, paid, late, peak, bytes, calls });
                }
            });
        }
        // Every job arrives now. What the queue refuses stays with its maker, who tries again in turn.
        let mut kept: BTreeMap<usize, VecDeque<(&str, Instant)>> = BTreeMap::new();
        for (maker, id) in jobs {
            kept.entry(*maker).or_default().push_back((id, Instant::now()));
        }
        let mut ring: VecDeque<_> = kept.into_iter().collect();
        let mut s = state.lock().unwrap();
        while !ring.is_empty() {
            let mut took = false;
            for _ in 0..ring.len() {
                let (maker, mut own) = ring.pop_front().unwrap();
                match s.queue.offer(maker, *own.front().unwrap()) {
                    Ok(()) => {
                        own.pop_front();
                        took = true;
                    }
                    Err(Saturated) => {
                        saturated += 1;
                        // No place for anyone: this one keeps its turn.
                        if s.queue.queued == s.queue.all {
                            ring.push_front((maker, own));
                            break;
                        }
                    }
                }
                if !own.is_empty() {
                    ring.push_back((maker, own));
                }
            }
            ready.notify_all();
            if !took {
                s = space.wait(s).unwrap();
            }
        }
        s.closed = true;
        ready.notify_all();
    });
    let wall_us = micros(began);
    let most_at_once = state.into_inner().unwrap().most;
    Run { done: done.into_inner().unwrap(), most_at_once, saturated, wall_us }
}

fn jobs(participants: usize, count: usize) -> Vec<(usize, String)> {
    (0..count).map(|j| (j % participants, format!("o{j}"))).collect()
}

fn grid(participants: usize) {
    let count = JOBS.max(participants);
    for at_once in [1, 8, 32, 128] {
        under("alone", at_once, participants, at_once, "offer-to-paid");
        let name = format!("load.p{participants}.c{at_once}");
        let (mut done, mut each_us) = (Vec::new(), Vec::new());
        let (mut over, mut saturated, mut paid_once) = (0, 0, 0);
        for at in 0..REPEATS {
            let dir = Dir::new(&format!("load-{participants}-{at_once}-{at}"));
            dir.write(&independent(participants, count));
            let all = 4 * at_once;
            let run = coordinate(&dir, &jobs(participants, count), at_once, all, (all / 4).max(1), DEADLINE);
            over += run.most_at_once.saturating_sub(at_once);
            saturated += run.saturated;
            paid_once += paid(&dir).values().filter(|&&n| n == 1).count();
            adds_up(&dir);
            each_us.push(run.wall_us / run.done.iter().filter(|d| d.paid).count().max(1) as u64);
            done.extend(run.done);
        }
        let total: Vec<u64> = done.iter().map(|d| d.total_us).collect();
        let wait: Vec<u64> = done.iter().map(|d| d.wait_us).collect();
        for percent in [50, 95, 99] {
            measured(&format!("{name}.total.p{percent}"), percentile(&total, percent), "us/order");
        }
        for percent in [50, 95] {
            measured(&format!("{name}.wait.p{percent}"), percentile(&wait, percent), "us/order");
        }
        // Time per paid order; 1000000 over it is paid orders per second.
        measured(&format!("{name}.wall"), percentile(&each_us, 50), "us/paid_order");
        measured(&format!("{name}.peak"), done.iter().map(|d| d.peak).max().unwrap(), "KiB/process");
        measured(
            &format!("{name}.calls"),
            done.iter().map(|d| d.calls).sum::<u64>() / done.len() as u64,
            "calls/order",
        );
        measured(&format!("{name}.wire"), done.iter().map(|d| d.bytes).sum::<u64>() / done.len() as u64, "bytes/order");
        measured(&format!("{name}.failed"), done.iter().filter(|d| !d.paid).count(), "orders/run");
        measured(&format!("{name}.late"), done.iter().filter(|d| d.late).count(), "orders/run");
        measured(&format!("{name}.over_cap"), over, "executions/run");
        measured(&format!("{name}.saturated"), saturated, "answers/run");
        println!("answered {name}.paid_once = {paid_once} of {}", count * REPEATS);
    }
}

#[test]
#[ignore = "a measurement"]
fn crowd_load_1() {
    grid(1);
}

#[test]
#[ignore = "a measurement"]
fn crowd_load_10() {
    grid(10);
}

#[test]
#[ignore = "a measurement"]
fn crowd_load_100() {
    grid(100);
}

#[test]
#[ignore = "a measurement"]
fn crowd_load_1000() {
    grid(1000);
}

// One maker floods the queue with 200 orders before 8 others bring 4 each.
#[test]
#[ignore = "a measurement"]
fn crowd_load_flood() {
    under("alone", 8, 9, 8, "offer-to-paid");
    let orders: Vec<(usize, String)> =
        (0..232).map(|j| (if j < 200 { 0 } else { 1 + (j - 200) % 8 }, format!("o{j}"))).collect();
    let dir = Dir::new("load-flood");
    dir.write(&market(orders.iter().map(|(maker, id)| (id.clone(), format!("m{maker}")))));
    let run = coordinate(&dir, &orders, 8, 32, 8, DEADLINE);
    let waits = |flooder: bool| -> Vec<u64> {
        run.done.iter().filter(|d| (d.maker == 0) == flooder).map(|d| d.wait_us).collect()
    };
    for (who, waits) in [("flooder", waits(true)), ("others", waits(false))] {
        measured(&format!("load.flood.{who}.wait.p95"), percentile(&waits, 95), "us/order");
    }
    measured("load.flood.saturated", run.saturated, "answers/run");
    println!("answered load.flood.paid_once = {} of 232", paid(&dir).values().filter(|&&n| n == 1).count());
}

#[test]
fn a_full_queue_answers_saturated_and_takes_turns() {
    let mut queue = Queue::new(4, 2);
    for (maker, job, answer) in [
        (0, 'a', Ok(())),
        (0, 'b', Ok(())),
        (0, 'c', Err(Saturated)),
        (1, 'd', Ok(())),
        (2, 'e', Ok(())),
        (3, 'f', Err(Saturated)),
    ] {
        assert_eq!(queue.offer(maker, job), answer, "{job}");
    }
    let taken: Vec<_> = std::iter::from_fn(|| queue.take()).collect();
    assert_eq!(taken, [(0, 'a'), (1, 'd'), (2, 'e'), (0, 'b')]);
}

#[test]
fn a_flooding_maker_does_not_shut_out_others_and_the_limit_holds() {
    let orders: Vec<(usize, String)> =
        (0..48).map(|j| (if j < 40 { 0 } else { 1 + (j - 40) % 4 }, format!("o{j}"))).collect();
    let dir = Dir::new("load-fair");
    dir.write(&market(orders.iter().map(|(maker, id)| (id.clone(), format!("m{maker}")))));
    let run = coordinate(&dir, &orders, 2, 8, 2, WAIT);
    assert!(run.most_at_once <= 2 && run.saturated > 0);
    assert_eq!(run.done.iter().filter(|d| d.paid && !d.late).count(), 48);
    // By turns, the 8 jobs of the others are done long before the flood of 40 is.
    let last = run.done.iter().rposition(|d| d.maker != 0).unwrap();
    assert!(last < 32, "the others finished at {last} of 48");
    assert_eq!(paid(&dir).values().filter(|&&n| n == 1).count(), 48);
    adds_up(&dir);
}

#[test]
fn orders_over_the_time_limit_are_counted_apart() {
    let dir = Dir::new("load-late");
    dir.write(&independent(2, 2));
    let run = coordinate(&dir, &jobs(2, 2), 1, 4, 1, Duration::ZERO);
    assert_eq!(run.done.iter().filter(|d| d.late).count(), 2);
}

// `n` processes of different makers deliver the one open order together.
fn race(dir: &Dir, id: &str, n: usize) -> Vec<(bool, u64)> {
    let gate = Barrier::new(n);
    thread::scope(|scope| {
        let gate = &gate;
        let all: Vec<_> = (0..n)
            .map(|i| {
                scope.spawn(move || {
                    let mut mcp = Mcp::open(&dir.0, &["--as", &format!("m{i}")]);
                    gate.wait();
                    let start = Instant::now();
                    let paid = mcp.try_call(None, "give", text(id)).is_ok();
                    let took = micros(start);
                    mcp.close();
                    (paid, took)
                })
            })
            .collect();
        all.into_iter().map(|maker| maker.join().unwrap()).collect()
    })
}

#[test]
fn a_hundred_submits_of_one_order_pay_once() {
    let dir = Dir::new("load-hundred");
    dir.write(&market([("one".to_string(), String::new())].into_iter()));
    let replies = race(&dir, "one", 100);
    assert_eq!(replies.iter().filter(|(paid, _)| *paid).count(), 1);
    assert_eq!(paid(&dir), BTreeMap::from([("one".to_string(), 1)]));
    assert_eq!(adds_up(&dir)["places"]["held"], 0);
}

// Kills the process with its reply unread, after the write (`written`) or at once, then reconciles
// from the ledger and submits again if nothing was paid.
fn lose_reply(dir: &Dir, maker: usize, id: &str, written: bool) -> u64 {
    let who = format!("m{maker}");
    let start = Instant::now();
    let mut lost = Mcp::open(&dir.0, &["--as", &who]);
    lost.send_call(None, "give", text(id));
    while written && !paid(dir).contains_key(id) {
        assert!(start.elapsed() < WAIT, "{id} was never written");
        thread::yield_now();
    }
    drop(lost);
    let mut again = Mcp::open(&dir.0, &["--as", &who]);
    let phases = again.call(None, "phases", json!({"ids":[id]}));
    if phases["phases"][0] != "paid" {
        assert!(!written, "a written delivery is not paid: {phases}");
        again.call(None, "give", text(id));
    }
    assert!(again.try_call(None, "give", text(id)).is_err(), "{id} was accepted twice");
    again.close();
    micros(start)
}

#[test]
fn a_lost_reply_and_a_restart_pay_once() {
    let dir = Dir::new("load-lost");
    dir.write(&independent(8, 8));
    for j in 0..8 {
        lose_reply(&dir, j, &format!("o{j}"), j % 2 == 0);
    }
    let paid = paid(&dir);
    assert_eq!((paid.len(), paid.values().max()), (8, Some(&1)));
    assert_eq!(adds_up(&dir)["places"]["held"], 0);
}

#[test]
fn concurrent_orders_stay_within_the_payers_funds() {
    let dir = Dir::new("load-budget");
    dir.write("deposit p 100\n");
    let gate = Barrier::new(32);
    let accepted = thread::scope(|scope| {
        let (gate, dir) = (&gate, &dir);
        let all: Vec<_> = (0..32)
            .map(|i| {
                scope.spawn(move || {
                    let mut mcp = Mcp::open(&dir.0, &["--as", "p"]);
                    gate.wait();
                    let args = json!({"id":format!("w{i}"),"reward":REWARD,"rules":RULES});
                    let accepted = mcp.try_call(None, "want", args).is_ok();
                    mcp.close();
                    accepted
                })
            })
            .collect();
        all.into_iter().filter_map(|payer| payer.join().unwrap().then_some(())).count()
    });
    let written = dir.read().lines().filter(|line| line.starts_with("offer ")).count();
    // Every accepted order is in the ledger, and no more than the funds cover.
    assert_eq!((accepted, written), (10, 10));
    assert_eq!(adds_up(&dir)["places"]["held"], 100);
}

fn report_kind(kind: &str, took: &[u64], paid_orders: &BTreeMap<String, usize>, expected: usize) {
    for percent in [50, 95, 99] {
        measured(&format!("load.kind.{kind}.p{percent}"), percentile(took, percent), "us/operation");
    }
    let once = paid_orders.values().filter(|&&n| n == 1).count();
    println!("answered load.kind.{kind}.paid_once = {once} of {expected}");
    assert_eq!((once, paid_orders.len()), (expected, expected), "{kind}");
}

// Ways of trading other than one delivery per order, each apart.
#[test]
#[ignore = "a measurement"]
fn crowd_load_kinds() {
    under("alone", 8, 8, 8, "request-to-settled");
    // The same order: 100 submits race for each.
    let dir = Dir::new("kind-same");
    dir.write(&market((0..10).map(|j| (format!("o{j}"), String::new()))));
    let took: Vec<u64> = (0..10).flat_map(|j| race(&dir, &format!("o{j}"), 100)).map(|(_, took)| took).collect();
    report_kind("same_order", &took, &paid(&dir), 10);
    // Bundles: 16 orders in one delivery.
    let dir = Dir::new("kind-bundle");
    dir.write(&market((0..512).map(|j| (format!("o{j}"), format!("m{}", j / 64)))));
    let mut took = Vec::new();
    for maker in 0..8 {
        let mut mcp = Mcp::open(&dir.0, &["--as", &format!("m{maker}")]);
        for bundle in 0..4 {
            let ids: Vec<String> = (0..16).map(|i| format!("o{}", maker * 64 + bundle * 16 + i)).collect();
            let start = Instant::now();
            mcp.call(None, "give_many", json!({"ids":ids,"text":"done together"}));
            took.push(micros(start));
        }
        mcp.close();
    }
    report_kind("bundle", &took, &paid(&dir), 512);
    // A subscriber waits: from the delivery to the change it is told of.
    let dir = Dir::new("kind-watch");
    dir.write(&independent(8, 64));
    let ids: Vec<String> = (0..64).map(|j| format!("o{j}")).collect();
    let mut subscriber = Mcp::open(&dir.0, &[]);
    let mut watch = subscriber.call(None, "watch_phases", json!({"ids":ids}))["watch"].take();
    let mut took = Vec::new();
    for (j, id) in ids.iter().enumerate() {
        let start = Instant::now();
        deliver(&dir.0, j % 8, id);
        let mut changes = subscriber.call(None, "phase_changes", json!({"watch":watch,"by_id":true}));
        assert_eq!(changes["changed_ids"]["paid"], json!([id]), "{changes}");
        watch = changes["watch"].take();
        took.push(micros(start));
    }
    subscriber.close();
    report_kind("subscription", &took, &paid(&dir), 64);
    // Delayed response: all 64 deliveries are asked before any reply is read.
    let dir = Dir::new("kind-slow");
    dir.write(&independent(64, 64));
    let mut makers: Vec<Mcp> = (0..64).map(|i| Mcp::open(&dir.0, &["--as", &format!("m{i}")])).collect();
    let starts: Vec<Instant> = makers
        .iter_mut()
        .enumerate()
        .map(|(i, mcp)| {
            mcp.send_call(None, "give", text(&format!("o{i}")));
            Instant::now()
        })
        .collect();
    let took: Vec<u64> = makers
        .into_iter()
        .zip(starts)
        .map(|(mut mcp, start)| {
            assert!(mcp.receive(WAIT).is_some(), "no delayed reply");
            let took = micros(start);
            mcp.close();
            took
        })
        .collect();
    report_kind("delayed_reply", &took, &paid(&dir), 64);
    // Lost response and restart.
    let dir = Dir::new("kind-lost");
    dir.write(&independent(64, 64));
    let took: Vec<u64> = (0..64).map(|j| lose_reply(&dir, j, &format!("o{j}"), j % 2 == 0)).collect();
    report_kind("lost_reply", &took, &paid(&dir), 64);
    adds_up(&dir);
}
