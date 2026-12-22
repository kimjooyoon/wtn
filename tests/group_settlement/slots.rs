use crate::common::{Agent, Directory};
use crate::{planned, proof, say_time};
use lines::dice::Dice;
use serde_json::{Value, json};
use std::{collections::HashSet, fs, io::Write, path::PathBuf, process::Command, time::Instant};

const REPLACED: usize = 1000;
const WINDOW: usize = 64;

fn router(dir: &Directory, slots: usize) -> Agent {
    Agent::router(Command::new(env!("CARGO_BIN_EXE_wtn")), &dir.0, slots)
}

struct Shop {
    dir: Directory,
    path: PathBuf,
    ledger: String,
    jobs: usize,
}

impl Shop {
    fn new(name: &str) -> Self {
        let dir = Directory::new(name);
        let hash = proof();
        let path = dir.0.join("market.deals");
        let ledger = format!("deposit p 1000000000\noffer src p 10 {hash}\nprove src m 78\n");
        fs::write(&path, &ledger).unwrap();
        let mut shop = Self { dir, path, ledger, jobs: 0 };
        shop.offer(WINDOW);
        shop
    }

    fn offer(&mut self, count: usize) {
        let hash = proof();
        let new: String =
            (self.jobs..self.jobs + count).map(|i| format!("offer j{i:06} p {} {hash}\n", 20 + i * 7 % 50)).collect();
        self.append(&new);
        self.jobs += count;
    }

    fn append(&mut self, new: &str) {
        fs::OpenOptions::new().append(true).open(&self.path).unwrap().write_all(new.as_bytes()).unwrap();
        self.ledger += new;
    }

    fn is_kept(&self) -> bool {
        fs::read_to_string(&self.path).unwrap() == self.ledger
    }

    fn window(&self) -> Value {
        self.last(WINDOW)
    }

    fn last(&self, count: usize) -> Value {
        json!({"prefix":"j","first":format!("{:06}", self.jobs - count),"count":count})
    }
}

fn refused(result: &Value, why: &str) {
    assert_eq!(result["isError"], true, "{result}");
    assert!(result["content"][0]["text"].as_str().unwrap().starts_with(why), "{result}");
}

// Costs and parts differ for each session, the numbers of the jobs don't.
fn batches(dice: &mut Dice) -> Value {
    let mut left = WINDOW as u64;
    let mut parts = Vec::new();
    while left > 0 {
        let count = (1 + dice.roll(24)).min(left);
        parts.push(json!({"count":count,"cost":dice.roll(100)}));
        left -= count;
    }
    json!(parts)
}

fn replace(slots: usize) {
    let mut shop = Shop::new(&format!("slots-{slots}"));
    let mut shared = router(&shop.dir, slots);
    let mut alone = Agent::open(&shop.dir.0);
    let mut dice = Dice::for_round(slots as u64);
    let mut held: Vec<Option<(Value, usize)>> = vec![None; slots];
    let mut issued = HashSet::new();
    let [mut paid, mut stale, mut lost, mut strays] = [0; 4];
    for _ in 0..REPLACED {
        let slot = dice.roll(slots as u64) as usize;
        shared.send(slot, "initialize", json!({})).unwrap();
        if let Some((old, _)) = held[slot].take() {
            refused(&shared.ask(slot, "commit_exact", json!({"ticket":old})).unwrap(), "preview_expired");
            lost += 1;
        }
        let query = json!({"who":"m","ids":shop.window(),"cost":batches(&mut dice),"summary":dice.roll(2) == 1});
        assert_eq!(shared.data(slot, "earnings", query.clone()), alone.call("earnings", query));
        let args = json!({"candidates":shop.window(),"unit_cost":dice.roll(9),"min_margin":1,
            "limit":1 + dice.roll(4),"prepare":true});
        let mut plan = shared.data(slot, "reuse_exact", args.clone());
        let mut same = alone.call("reuse_exact", args);
        let ticket = plan["ticket"].take();
        assert_ne!(ticket, same["ticket"].take());
        assert_eq!(plan, same);
        assert!(issued.insert(ticket.to_string()), "a ticket was issued twice");
        let other = (slot + 1 + dice.roll(slots as u64 - 1) as usize) % slots;
        refused(&shared.ask(other, "commit_exact", json!({"ticket":ticket})).unwrap(), "preview_expired");
        strays += 1;
        held[slot] = Some((ticket.clone(), shop.ledger.len()));
        if let Some((old, at)) = held[other].take_if(|_| dice.roll(3) == 0) {
            let result = shared.ask(other, "commit_exact", json!({"ticket":old})).unwrap();
            if at == shop.ledger.len() {
                assert_eq!(result["structuredContent"]["status"], "paid", "{result}");
                let now = fs::read_to_string(&shop.path).unwrap();
                let new = now.strip_prefix(&shop.ledger).unwrap().lines().count();
                shop.ledger = now;
                shop.offer(new);
                paid += 1;
            } else {
                refused(&result, "ledger_changed");
                stale += 1;
            }
        }
        assert!(shop.is_kept(), "a refused ticket wrote");
        if held[slot].as_ref().is_some_and(|(_, at)| *at == shop.ledger.len()) && dice.roll(3) == 0 {
            let (ticket, _) = held[slot].take().unwrap();
            let pay = json!({"ticket":ticket,"summary":true});
            let receipt = shared.data(slot, "commit_exact", pay.clone());
            let ids = planned(&plan);
            for field in ["gross", "fee", "earned", "cost", "margin"] {
                assert!(plan.get(field).is_none() || receipt["earnings"][field] == plan[field], "{plan} {receipt}");
            }
            assert_eq!(receipt["earnings"]["counts"], json!({"paid":ids.len()}));
            shop.ledger.extend(ids.iter().map(|id| format!("reuse {id} m src\n")));
            refused(&shared.ask(slot, "commit_exact", pay).unwrap(), "preview_expired");
            paid += 1;
            assert_eq!(fs::read_to_string(&shop.path).unwrap(), shop.ledger);
            shop.offer(ids.len());
        }
    }
    assert!(lost > REPLACED / 10 && strays == REPLACED && paid > 100 && stale > 0, "{lost} {paid} {stale}");
    let ids: Vec<_> = shop.ledger.lines().filter_map(|line| line.strip_prefix("reuse ")?.split(' ').next()).collect();
    assert_eq!(ids.iter().collect::<HashSet<_>>().len(), ids.len(), "a job was paid twice");
    let serial = Directory::new(&format!("slots-{slots}-serial"));
    fs::write(serial.0.join("market.deals"), &shop.ledger).unwrap();
    let all = json!({"prefix":"j","first":"000000","count":shop.jobs});
    let state = Agent::open(&serial.0).state(&all);
    assert_eq!(state[1]["adds_up"], true);
    assert_eq!(shared.state(&all), state);
    assert_eq!(alone.state(&all), state);
}

#[test]
fn a_thousand_reassignments_keep_results_and_tickets_in_their_session() {
    std::thread::scope(|scope| {
        for slots in [2, 32, 256] {
            scope.spawn(move || replace(slots));
        }
    });
}

#[test]
fn tickets_from_before_a_restart_never_pay_and_delegated_ones_do() {
    let shop = Shop::new("slots-restart");
    let mut first = router(&shop.dir, 4);
    let id = |i: usize| format!("j{i:06}");
    let exact = |i: usize, groupable: bool| json!({"candidates":[id(i)],"unit_cost":1,"min_margin":1,"prepare":true,"groupable":groupable});
    let plans = json!({"plans":[{"slot":1,"candidates":[id(1)],"unit_cost":1,"min_margin":1},
        {"slot":2,"candidates":[id(2)],"unit_cost":1,"min_margin":1}],"group_ticket":true});
    let own = first.data(0, "reuse_exact", exact(0, false))["ticket"].clone();
    let group = first.data(3, "prepare_group", plans.clone());
    let tickets: Vec<_> = group["results"].as_array().unwrap().iter().map(|one| one["ticket"].clone()).collect();
    drop(first);
    let mut next = router(&shop.dir, 4);
    let old = |next: &mut Agent| {
        for slot in 0..4 {
            for ticket in tickets.iter().chain([&own]) {
                refused(&next.ask(slot, "commit_exact", json!({"ticket":ticket})).unwrap(), "preview_expired");
            }
            for tickets in [&group["group_ticket"], &json!(tickets)] {
                refused(&next.ask(slot, "commit_group", json!({"tickets":tickets})).unwrap(), "preview_expired");
            }
        }
        assert!(shop.is_kept());
    };
    old(&mut next);
    let again = next.data(0, "reuse_exact", exact(0, false))["ticket"].clone();
    assert_ne!(again, own, "equal terms at an equal revision, but another router");
    let fresh = next.data(3, "prepare_group", plans);
    assert_ne!(fresh["group_ticket"], group["group_ticket"]);
    old(&mut next);
    for slot in 1..4 {
        refused(&next.ask(slot, "commit_exact", json!({"ticket":again})).unwrap(), "preview_expired");
    }
    let mixed = json!({"tickets":[again, fresh["results"][0]["ticket"]]});
    refused(&next.ask(0, "commit_group", mixed).unwrap(), "preview_expired");
    assert!(shop.is_kept());
    let pay = json!({"tickets":fresh["group_ticket"]});
    assert_eq!(next.data(3, "commit_group", pay.clone())["status"], "paid", "delegated to the whole router");
    let paid = format!("{}reuse {} m src\nreuse {} m src\n", shop.ledger, id(1), id(2));
    assert_eq!(fs::read_to_string(&shop.path).unwrap(), paid);
    refused(&next.ask(3, "commit_group", pay).unwrap(), "preview_expired");
    refused(&next.ask(0, "commit_exact", json!({"ticket":again})).unwrap(), "ledger_changed");
    assert_eq!(fs::read_to_string(&shop.path).unwrap(), paid);
}

#[test]
#[ignore = "a measurement"]
fn what_a_reused_slot_keeps() {
    let mut shop = Shop::new("slots-kept");
    shop.offer(256);
    let mut shared = router(&shop.dir, 2);
    let mut use_slot = |release: bool| {
        let watch = shared.data(0, "watch_phases", json!({"ids":shop.window()}))["watch"].clone();
        let policy = json!({"candidates":shop.window(),"unit_cost":[1, 2],"min_margin":[1, 1],"prepare":true,
            "save_policy":true,"limit":1});
        let plan = shared.data(0, "reuse_exact", policy);
        let earnings = json!({"who":"m","ids":shop.last(256),"cost":[{"count":256,"cost":1}],"summary":true,
            "revision":"latest","watch":true});
        let earned = shared.data(0, "earnings", earnings)["watch"].clone();
        assert!([&watch, &plan["policy"], &plan["ticket"], &earned].iter().all(|token| token.is_string()));
        if release {
            shared.send(0, "initialize", json!({})).unwrap();
        }
        let answers = [
            ("phase watch", "phase_changes", json!({"watch":watch})),
            ("earnings watch", "earnings_changes", json!({"watch":earned})),
            (
                "policy",
                "reuse_exact",
                json!({"candidates":shop.window(),"policy":plan["policy"],"limit":1,"prepare":true}),
            ),
            ("ticket", "commit_exact", json!({"ticket":plan["ticket"]})),
        ];
        answers.map(|(what, name, args)| (what, shared.ask(0, name, args).is_ok_and(|r| r["isError"] != true)))
    };
    for (release, how) in [(true, "after initialize"), (false, "without initialize")] {
        for (what, valid) in use_slot(release) {
            println!("answered {what} of the last session {how} = {}", if valid { "valid" } else { "refused" });
            assert!(!(release && valid), "{what}");
        }
    }
}

#[test]
#[ignore = "a measurement"]
fn slot_reassignment_cost() {
    const NAMES: [&str; 4] = ["replace", "first", "repeat", "wire"];
    for slots in [2, 32, 256] {
        let shop = Shop::new(&format!("slots-cost-{slots}"));
        let query = |i: usize| json!({"who":"m","ids":shop.window(),"cost":[{"count":WINDOW,"cost":i}],"summary":true});
        let plan = json!({"candidates":shop.window(),"unit_cost":1,"min_margin":1,"limit":4,"prepare":true});
        let micros = |clock: Instant| clock.elapsed().as_nanos() as f64 / 1000.0;
        for kind in ["shared", "processes"] {
            let mut times = [const { Vec::new() }; 3];
            let mut wire = 0;
            let mut shared = (kind == "shared").then(|| router(&shop.dir, slots));
            let mut alone: Vec<_> =
                (0..if shared.is_some() { 0 } else { slots }).map(|_| Agent::open(&shop.dir.0)).collect();
            let mut peak = 0;
            let mut work = |i: usize, times: &mut [Vec<f64>; 3]| {
                let slot = i % slots;
                let clock = Instant::now();
                let (agent, slot, before) = if let Some(shared) = &mut shared {
                    let before = shared.wire;
                    shared.send(slot, "initialize", json!({})).unwrap();
                    (shared, slot, before)
                } else {
                    let old = std::mem::replace(&mut alone[slot], Agent::open(&shop.dir.0));
                    peak = peak.max(old.process.peak());
                    (&mut alone[slot], 0, [0; 2])
                };
                times[0].push(micros(clock));
                for time in &mut times[1..] {
                    let clock = Instant::now();
                    agent.data(slot, "earnings", query(i));
                    agent.data(slot, "reuse_exact", plan.clone());
                    time.push(micros(clock));
                }
                agent.wire[0] + agent.wire[1] - before[0] - before[1]
            };
            for i in 0..REPLACED {
                wire += work(i, &mut times);
            }
            let name = format!("slots.{slots}.{kind}");
            for (what, all) in NAMES.into_iter().zip(times) {
                say_time(&format!("{name}.{what}"), all);
            }
            println!("measured {name}.wire {} bytes", wire / REPLACED);
            let all = if let Some(shared) = shared {
                shared.process.peak()
            } else {
                alone.into_iter().map(|agent| agent.process.peak()).sum()
            };
            println!("measured {name}.rss {} KiB", all / 1024);
        }
    }
}
