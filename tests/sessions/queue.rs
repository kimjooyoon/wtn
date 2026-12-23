// #17 in the product: the slots of one `--sessions` router, each with a bounded queue, served in turns.
use super::load::{adds_up, market, paid, text};
use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::sync::Barrier;

// What a slot may have waiting, and with the request that runs.
const EACH: usize = 32;
const NOWHERE: usize = 256;
const REPEATS: usize = 3;

struct Answer {
    slot: usize,
    order: String,
    text: Option<String>,
    took_us: u64,
}

#[derive(Default)]
struct Run {
    answers: Vec<Answer>,
    refused: Vec<String>,
    // Taken requests of the fullest slot, and those above the limit, while nothing could end.
    most: usize,
    over: usize,
    wall_us: u64,
    // What refusals told to wait, and how long the router had nothing to do while orders waited so.
    told_ms: Vec<u64>,
    idle_us: u64,
}

impl Run {
    fn took(&self, wanted: impl Fn(&Answer) -> bool) -> Vec<u64> {
        self.answers.iter().filter(|a| wanted(a)).map(|a| a.took_us).collect()
    }
    fn failed(&self) -> usize {
        self.answers.iter().filter(|a| a.text.is_some()).count()
    }
}

fn router(dir: &Dir, slots: usize, options: &[&str]) -> Mcp {
    let count = slots.to_string();
    let mut mcp = Mcp::spawn(&dir.0, &[&["--sessions", &count], options].concat());
    mcp.request(Some(0), "initialize", json!({"_meta":{"io.github.kimjooyoon/initializeSlots":slots}}));
    mcp
}

// No reader or writer of the ledger goes on until this is dropped.
fn hold(dir: &Dir) -> fs::File {
    let file = fs::File::open(dir.ledger()).unwrap();
    file.lock().unwrap();
    file
}

// Asks all `jobs`, as (slot, order), at once. The router reads in order, so the refusal of a slot that
// isn't there says that all before it are taken or refused; `release` then lets the ledger go.
fn trade(
    mcp: &mut Mcp,
    jobs: &[(usize, String)],
    call: impl Fn(usize, &str) -> (&'static str, Value),
    retry: bool,
    release: impl FnOnce(&mut Mcp),
) -> Run {
    let (began, mut run, mut release) = (Instant::now(), Run::default(), Some(release));
    let mut asked = BTreeMap::new();
    let mut later: Vec<(Instant, usize, &str)> = Vec::new();
    let ask = |mcp: &mut Mcp, asked: &mut BTreeMap<u64, _>, slot, order| {
        let (name, args) = call(slot, order);
        mcp.send_call(Some(slot), name, args);
        assert!(asked.insert(mcp.id, (slot, order)).is_none());
    };
    for (slot, order) in jobs {
        ask(mcp, &mut asked, *slot, order);
    }
    mcp.send(Some(NOWHERE), "ping", json!({}));
    let fence = mcp.id;
    while release.is_some() || !asked.is_empty() || !later.is_empty() {
        if release.is_none() {
            let now = Instant::now();
            for (_, slot, order) in later.extract_if(.., |(at, ..)| *at <= now) {
                ask(mcp, &mut asked, slot, order);
            }
        }
        let next = later.iter().map(|(at, ..)| *at).min().filter(|_| release.is_none());
        let limit = next.map_or(WAIT, |at| at.saturating_duration_since(Instant::now()));
        let idle = asked.is_empty().then(Instant::now);
        let reply = mcp.receive(limit);
        run.idle_us += idle.map_or(0, micros);
        let Some(reply) = reply else {
            assert!(next.is_some(), "{} requests without an answer", asked.len());
            continue;
        };
        let id = reply["id"].as_u64().unwrap();
        if id == fence {
            let mut taken = BTreeMap::<_, usize>::new();
            asked.values().for_each(|(slot, _)| *taken.entry(*slot).or_default() += 1);
            run.most = taken.values().copied().max().unwrap_or(0);
            // One request of all runs.
            run.over = taken.values().map(|n| n.saturating_sub(EACH)).sum::<usize>().saturating_sub(1);
            release.take().unwrap()(mcp);
            continue;
        }
        let (slot, order) = asked.remove(&id).expect("one answer to each request");
        if reply["error"].is_object() {
            let after = reply["error"]["data"]["after_ms"].as_u64().unwrap();
            let shape = json!({"code":-32000,"message":"saturated","data":{"retryable":true,"after_ms":after}});
            assert_eq!(reply["error"], shape);
            assert!((1..=60_000).contains(&after));
            run.told_ms.push(after);
            run.refused.push(order.to_string());
            if retry {
                later.push((Instant::now() + Duration::from_millis(after), slot, order));
            }
            continue;
        }
        let failed = reply["result"]["isError"] == true;
        let text = failed.then(|| reply["result"]["content"][0]["text"].as_str().unwrap().to_string());
        run.answers.push(Answer { slot, order: order.to_string(), text, took_us: micros(began) });
    }
    run.wall_us = micros(began);
    run
}

fn give(_: usize, order: &str) -> (&'static str, Value) {
    ("give", text(order))
}

fn once(dir: &Dir) -> usize {
    paid(dir).values().filter(|&&n| n == 1).count()
}

// Slot 0 asks `flood` orders before each of `others` slots asks `each`.
fn flood(flood: usize, others: usize, each: usize) -> Vec<(usize, String)> {
    let more = (0..others * each).map(|j| 1 + j % others);
    std::iter::repeat_n(0, flood).chain(more).enumerate().map(|(j, slot)| (slot, format!("o{j}"))).collect()
}

fn offered(jobs: &[(usize, String)]) -> String {
    market(jobs.iter().map(|(_, id)| (id.clone(), "m".to_string())))
}

#[test]
fn a_flooding_slot_is_told_at_once_and_the_others_get_their_turns() {
    let dir = Dir::new("queue-fair");
    let jobs = flood(100, 4, 2);
    dir.write(&offered(&jobs));
    let mut mcp = router(&dir, 5, &["--as", "m"]);
    let held = hold(&dir);
    let run = trade(&mut mcp, &jobs, give, true, |_| drop(held));
    assert!((EACH..=EACH + 1).contains(&run.most) && run.over == 0, "{} {}", run.most, run.over);
    // Each is told its own time to come again, so they don't all come for the one place that frees.
    assert!((100 - EACH - 1..1000).contains(&run.refused.len()), "{} refused", run.refused.len());
    assert_eq!((run.answers.len(), run.failed(), once(&dir)), (108, 0, 108));
    // The request that ran, then two rounds of all five slots.
    let last = run.answers.iter().rposition(|a| a.slot != 0).unwrap();
    assert!(last <= 10, "the others ended at {last}");
    mcp.close();
    adds_up(&dir);
}

#[test]
fn a_refused_request_never_runs_and_a_taken_one_does_after_the_input_ends() {
    let dir = Dir::new("queue-end");
    let jobs = flood(60, 1, 1);
    dir.write(&offered(&jobs));
    let mut mcp = router(&dir, 2, &["--as", "m"]);
    let held = hold(&dir);
    let run = trade(&mut mcp, &jobs, give, false, |mcp| {
        mcp.input.take();
        drop(held);
    });
    let taken: BTreeSet<_> = run.answers.iter().map(|a| a.order.clone()).collect();
    assert_eq!(run.failed(), 0);
    assert_eq!(taken.len() + run.refused.len(), 61);
    assert!(run.refused.iter().all(|order| !taken.contains(order)));
    assert_eq!(paid(&dir).into_keys().collect::<BTreeSet<_>>(), taken);
    mcp.close();
}

#[test]
fn any_slot_and_any_notification_ends_a_wait() {
    let dir = Dir::new("queue-wait");
    dir.write(&market([("one".to_string(), String::new())].into_iter()));
    let mut mcp = router(&dir, 2, &[]);
    let mut args = json!({"who":"m","cost":0});
    args["since"] = mcp.call(Some(0), "subscribe", args.clone())["poll"].take();
    args["wait_ms"] = 60_000.into();
    let start = Instant::now();
    for wake in [Some(1), None] {
        mcp.send_call(Some(0), "subscribe", args.clone());
        let waits = mcp.id;
        if wake.is_some() {
            mcp.send(wake, "ping", json!({}));
        } else {
            let notice = json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":waits}});
            writeln!(mcp.input.as_mut().unwrap(), "{notice}").unwrap();
        }
        let reply = mcp.receive(WAIT).unwrap();
        assert_eq!((&reply["id"], &reply["result"]["structuredContent"]), (&json!(waits), &json!({"unchanged":true})));
        assert!(wake.is_none() || mcp.receive(WAIT).unwrap()["result"].is_object());
    }
    assert!(start.elapsed() < Duration::from_secs(50));
    mcp.close();
}

// Needs of ann that cost 5 and hold a stake of 5 each.
fn needs(dir: &Dir, count: usize) {
    let mut all = String::from("product p by bob gives x cost=5\n");
    (0..count).for_each(|i| writeln!(all, "need n{i} by ann wants x").unwrap());
    fs::write(dir.0.join("market.needs"), all).unwrap();
    dir.write("deposit ann 1000\ndeposit bob 1000\n");
}

fn quoted(mcp: &mut Mcp, slot: Option<usize>, need: &str) -> Value {
    let quote = mcp.call(slot, "quote", json!({"need":need}));
    assert!(quote["quote_id"].is_string(), "{quote}");
    json!({"need":need,"quote_id":quote["quote_id"]})
}

fn bought(dir: &Dir) -> usize {
    dir.read().lines().filter(|line| line.starts_with("offer ")).count()
}

// 16 slots buy at once for 10 each, of which the limit covers 5.
fn buy_at_once(dir: &Dir) -> (Run, usize) {
    needs(dir, 16);
    let mut mcp = router(dir, 16, &["--buyer", "ann", "55"]);
    let jobs: Vec<_> = (0..16).map(|i| (i, format!("n{i}"))).collect();
    let orders: Vec<_> = jobs.iter().map(|(slot, need)| quoted(&mut mcp, Some(*slot), need)).collect();
    let held = hold(dir);
    let run = trade(&mut mcp, &jobs, |slot, _| ("buy", orders[slot].clone()), true, |_| drop(held));
    mcp.close();
    let written = bought(dir);
    (run, written)
}

#[test]
fn concurrent_buys_stay_within_the_buyer_limit() {
    let dir = Dir::new("queue-buy");
    let (run, written) = buy_at_once(&dir);
    assert_eq!((run.failed(), written), (11, 5));
    assert!(run.answers.iter().flat_map(|a| &a.text).all(|text| text == "buyer budget exceeded"));
    adds_up(&dir);
}

// One process for each buy, all on one limit in the ledger.
fn buy_apart(dir: &Dir) -> (usize, usize) {
    needs(dir, 16);
    let gate = Barrier::new(16);
    let accepted = thread::scope(|scope| {
        let gate = &gate;
        let all: Vec<_> = (0..16)
            .map(|i| {
                scope.spawn(move || {
                    let mut mcp = Mcp::open(&dir.0, &["--ledger-buyer", "ann", "55"]);
                    let order = quoted(&mut mcp, None, &format!("n{i}"));
                    gate.wait();
                    let accepted = mcp.try_call(None, "buy", order).is_ok();
                    mcp.close();
                    accepted
                })
            })
            .collect();
        all.into_iter().filter_map(|buyer| buyer.join().unwrap().then_some(())).count()
    });
    (accepted, bought(dir))
}

#[test]
fn concurrent_processes_stay_within_the_ledger_buyer_limit() {
    let dir = Dir::new("queue-buy-apart");
    assert_eq!(buy_apart(&dir), (5, 5));
    adds_up(&dir);
}

#[test]
#[ignore = "a measurement"]
fn crowd_queue_buy() {
    under("shared", 1, 16, 16, "submit-to-answer");
    let dir = Dir::new("queue-buy-measured");
    let (run, written) = buy_at_once(&dir);
    measured("queue.buy.answer.p95", percentile(&run.took(|_| true), 95), "us/order");
    println!("answered queue.buy.accepted = {} of 5 covered", run.answers.len() - run.failed());
    println!("answered queue.buy.written = {written}");
    let dir = Dir::new("queue-buy-apart-measured");
    let (accepted, written) = buy_apart(&dir);
    println!("answered queue.buy.processes.accepted = {accepted} of 5 covered");
    println!("answered queue.buy.processes.written = {written}");
}

fn report(name: &str, runs: &[Run], dirs_once: usize, asked: usize) {
    measured(&format!("{name}.saturated"), runs.iter().map(|r| r.refused.len()).sum::<usize>(), "answers/run");
    measured(&format!("{name}.over_cap"), runs.iter().map(|r| r.over).sum::<usize>(), "requests/run");
    measured(&format!("{name}.failed"), runs.iter().map(Run::failed).sum::<usize>(), "orders/run");
    println!("answered {name}.most_taken_by_a_slot = {}", runs.iter().map(|r| r.most).max().unwrap());
    println!("answered {name}.paid_once = {dirs_once} of {asked}");
}

// The load of `crowd_load_flood`, with slots of one router in place of processes behind the test's queue.
// The first request takes at least `slow`.
fn flood_run(name: &str, slow: Duration, more: impl Fn() -> String) {
    under("shared", 1, 9, 1, "offer-to-paid");
    let jobs = flood(200, 8, 4);
    let (mut runs, mut paid_once, mut peak) = (Vec::new(), 0, 0);
    for at in 0..REPEATS {
        let dir = Dir::new(&format!("{name}-{at}"));
        dir.write(&(offered(&jobs) + &more()));
        let mut mcp = router(&dir, 9, &["--as", "m"]);
        let held = hold(&dir);
        let release = move || {
            thread::sleep(slow);
            drop(held);
        };
        runs.push(trade(&mut mcp, &jobs, give, true, |_| _ = thread::spawn(release)));
        peak = peak.max(mcp.close());
        paid_once += once(&dir);
        adds_up(&dir);
    }
    measured(&format!("{name}.peak"), peak, "KiB/process");
    for (who, flooder) in [("flooder", true), ("others", false)] {
        let took: Vec<_> = runs.iter().flat_map(|r| r.took(|a| (a.slot == 0) == flooder)).collect();
        for percent in [50, 95, 99] {
            measured(&format!("{name}.{who}.answer.p{percent}"), percentile(&took, percent), "us/order");
        }
    }
    // Each run by itself: the flooder's worst is what must not depend on luck.
    for run in &runs {
        let [flooder, others] = [true, false].map(|own| percentile(&run.took(|a| (a.slot == 0) == own), 95));
        let (told, idle) = (run.told_ms.iter().max().unwrap_or(&0), run.idle_us / 1000);
        let refused = run.refused.len();
        println!(
            "answered {name}.run = flooder_p95_us {flooder} others_p95_us {others} wall_us {} idle_ms {idle} longest_told_ms {told} saturated {refused}",
            run.wall_us
        );
    }
    measured(&format!("{name}.idle"), runs.iter().map(|r| r.idle_us).sum::<u64>() / REPEATS as u64, "us/run");
    report(name, &runs, paid_once, jobs.len() * REPEATS);
}

#[test]
#[ignore = "a measurement"]
fn crowd_queue_flood() {
    flood_run("queue.flood", Duration::ZERO, String::new);
}

// The same when the first request takes 2 s, as on a large ledger and a busy machine.
#[test]
#[ignore = "a measurement"]
fn crowd_queue_slow() {
    flood_run("queue.slow", Duration::from_secs(2), String::new);
}

// The same beside 200000 open orders of others.
#[test]
#[ignore = "a measurement"]
fn crowd_queue_large() {
    let proof = proof("x");
    flood_run("queue.large", Duration::ZERO, || {
        let mut more = String::from("deposit q 2000000\n");
        (0..200_000).for_each(|i| writeln!(more, "offer x{i} q 10 z {proof}").unwrap());
        more
    });
}

// `participants` are slots, spread over at most `at_once` routers: as many requests run at once.
// More than 256 for one router share its slots.
fn grid(participants: usize) {
    let count = participants.max(200);
    for at_once in [1, 8, 32, 128] {
        let routers = at_once.min(participants);
        let slots = participants.div_ceil(routers).clamp(2, 256);
        under("shared", routers, routers * slots, routers, "offer-to-paid");
        let name = format!("queue.p{participants}.c{at_once}");
        let (mut runs, mut paid_once, mut each_us) = (Vec::new(), 0, Vec::new());
        let (mut peak, mut wire, mut calls) = (0, 0, 0);
        for at in 0..REPEATS {
            let dir = Dir::new(&format!("queue-{participants}-{at_once}-{at}"));
            dir.write(&market((0..count).map(|j| (format!("o{j}"), format!("m{}", j % participants % routers)))));
            let (ready, asked) = (Barrier::new(routers + 1), Barrier::new(routers + 1));
            let done = thread::scope(|scope| {
                let (dir, ready, asked) = (&dir, &ready, &asked);
                let all: Vec<_> = (0..routers)
                    .map(|r| {
                        scope.spawn(move || {
                            let jobs: Vec<_> = (0..count)
                                .filter(|j| j % participants % routers == r)
                                .map(|j| (j % participants / routers % slots, format!("o{j}")))
                                .collect();
                            let mut mcp = router(dir, slots, &["--as", &format!("m{r}")]);
                            ready.wait();
                            ready.wait();
                            let run = trade(&mut mcp, &jobs, give, true, |_| {
                                asked.wait();
                            });
                            let (bytes, calls) = (mcp.sent + mcp.received, mcp.calls);
                            (run, mcp.close(), bytes, calls)
                        })
                    })
                    .collect();
                ready.wait();
                let held = hold(dir);
                ready.wait();
                asked.wait();
                drop(held);
                all.into_iter().map(|router| router.join().unwrap()).collect::<Vec<_>>()
            });
            paid_once += once(&dir);
            adds_up(&dir);
            each_us.push(done.iter().map(|d| d.0.wall_us).max().unwrap() / count as u64);
            for (run, memory, bytes, asked) in done {
                (peak, wire, calls) = (peak.max(memory), wire + bytes, calls + asked);
                runs.push(run);
            }
        }
        let took: Vec<_> = runs.iter().flat_map(|r| r.took(|_| true)).collect();
        for percent in [50, 95, 99] {
            measured(&format!("{name}.total.p{percent}"), percentile(&took, percent), "us/order");
        }
        measured(&format!("{name}.wall"), percentile(&each_us, 50), "us/paid_order");
        measured(&format!("{name}.peak"), peak, "KiB/process");
        measured(&format!("{name}.calls"), calls / (count * REPEATS) as u64, "calls/order");
        measured(&format!("{name}.wire"), wire / (count * REPEATS) as u64, "bytes/order");
        report(&name, &runs, paid_once, count * REPEATS);
    }
}

#[test]
#[ignore = "a measurement"]
fn crowd_queue_1() {
    grid(1);
}

#[test]
#[ignore = "a measurement"]
fn crowd_queue_10() {
    grid(10);
}

#[test]
#[ignore = "a measurement"]
fn crowd_queue_100() {
    grid(100);
}

#[test]
#[ignore = "a measurement"]
fn crowd_queue_1000() {
    grid(1000);
}
