// #44: deciding from reads that saw different ledgers: reading all again, against stopping with what is already certain.
// The question is whether the outstanding orders together offer at least some reward.
use super::*;
use lines::dice::Dice;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

const MOST: u64 = 1_000_000_000;
const BUDGETS: [u64; 3] = [6, 12, 24];

#[derive(Clone, Copy, PartialEq, Debug)]
enum Verdict {
    Enough,
    TooLittle,
    Unsure,
}
use Verdict::*;

#[derive(Clone, Copy, PartialEq)]
enum Reader {
    // Pages of whatever ledger is there: what must not be done.
    Mixed,
    // All pages at one revision, from the start after every change.
    Again,
    // Pages of one snapshot, then only what changed since; stops when no unread order can change the answer.
    Bounds,
}

// The orders outstanding now, changed between the calls of the reader.
struct World<'a> {
    dir: &'a Dir,
    dice: Dice,
    open: BTreeMap<String, u64>,
    made: usize,
    // Out of 100 calls, how many meet a changed ledger.
    rate: u64,
}

impl<'a> World<'a> {
    fn new(dir: &'a Dir, seed: u64, orders: usize, rate: u64) -> Self {
        let mut world = Self { dir, dice: Dice(seed), open: BTreeMap::new(), made: 0, rate };
        let mut text = String::from("deposit p 1000000000\n");
        for k in 0..2 {
            let _ = writeln!(
                text,
                "offer src{k} p 10 {}\nprove src{k} m {}",
                proof(&format!("x{k}")),
                hex(&format!("x{k}"))
            );
        }
        for _ in 0..orders {
            text += &world.offer();
        }
        dir.write(&text);
        world
    }
    fn offer(&mut self) -> String {
        let reward = 10 + self.dice.roll(90) * if self.dice.roll(12) == 0 { 10 } else { 1 };
        let id = format!("j{:05}", self.made);
        self.made += 1;
        let line = format!("offer {id} p {reward} {}\n", proof(&format!("x{}", self.made % 2)));
        self.open.insert(id, reward);
        line
    }
    fn change(&mut self) {
        let text = if self.dice.roll(2) == 0 {
            self.offer()
        } else {
            let at = self.dice.roll(self.open.len() as u64) as usize;
            let id = self.open.keys().nth(at).unwrap().clone();
            self.open.remove(&id);
            format!("cancel {id} p\n")
        };
        self.dir.append(&text);
    }
    fn maybe_change(&mut self) {
        if self.dice.roll(100) < self.rate {
            self.change();
        }
    }
    fn sum(&self) -> u64 {
        self.open.values().sum()
    }
}

fn page(mcp: &mut Mcp, revision: Option<&Value>, cursor: &Value) -> Result<Value, String> {
    let mut args = json!({});
    if let Some(revision) = revision {
        args["revision"] = revision.clone();
    }
    if cursor.is_string() {
        args["cursor"] = cursor.clone();
    }
    mcp.try_call(None, "offers", args)
}

fn rewards(page: &Value, known: &mut BTreeMap<String, u64>) {
    for offer in page["offers"].as_array().unwrap() {
        known.insert(offer["claim"].as_str().unwrap().into(), offer["reward"].as_u64().unwrap());
    }
}

fn judge(sum: u64, enough: u64) -> Verdict {
    if sum >= enough { Enough } else { TooLittle }
}

// Every read costs one call of the budget. Without a certain answer in time it is `Unsure`.
fn decide(mcp: &mut Mcp, world: &mut World, reader: Reader, enough: u64, budget: u64) -> Verdict {
    let last = mcp.calls + budget;
    let mut known = BTreeMap::new();
    let mut since = Value::Null;
    if reader == Reader::Bounds {
        since = mcp.call(None, "offer_changes", json!({}))["revision"].take();
    }
    let first = json!(if reader == Reader::Bounds { "snapshot" } else { "latest" });
    let (mut revision, mut cursor) = (first.clone(), Value::Null);
    loop {
        if mcp.calls == last {
            return Unsure;
        }
        world.maybe_change();
        match page(mcp, (reader != Reader::Mixed).then_some(&revision), &cursor) {
            Ok(mut page) => {
                rewards(&page, &mut known);
                if reader != Reader::Mixed {
                    revision = page["revision"].take();
                }
                cursor = page["next_cursor"].take();
                if cursor.is_null() {
                    break;
                }
            }
            Err(error) => {
                assert!(error.starts_with("ledger_changed"), "{error}");
                known.clear();
                (revision, cursor) = (first.clone(), Value::Null);
            }
        }
    }
    if reader != Reader::Bounds {
        return judge(known.values().sum(), enough);
    }
    let mut unread = BTreeSet::<String>::new();
    loop {
        if mcp.calls == last {
            return Unsure;
        }
        world.maybe_change();
        let mut delta = mcp.call(None, "offer_changes", json!({"since":since}));
        since = delta["revision"].take();
        let names = |v: &Value| v.as_array().unwrap().iter().map(|id| id.as_str().unwrap().to_string()).collect();
        let (added, removed): (Vec<String>, Vec<String>) = (names(&delta["added"]), names(&delta["removed"]));
        for id in removed {
            known.remove(&id);
            unread.remove(&id);
        }
        unread.extend(added.into_iter().filter(|id| !known.contains_key(id)));
        let least = known.values().sum::<u64>() + unread.len() as u64;
        if least >= enough {
            return Enough;
        }
        if least + unread.len() as u64 * MOST < enough || unread.is_empty() {
            return TooLittle;
        }
        if mcp.calls == last {
            return Unsure;
        }
        world.maybe_change();
        let ids: Vec<&String> = unread.iter().take(256).collect();
        let claims = mcp.call(None, "claims", json!({"ids":ids}));
        for item in claims["items"].as_array().unwrap() {
            // The reward of an order never changes, so that it may be read at any later revision.
            let id = item["claim"].as_str().unwrap();
            unread.remove(id);
            known.insert(id.into(), item["reward"].as_u64().unwrap());
        }
    }
}

#[derive(Default, Clone, Copy)]
struct Tally {
    cases: u64,
    calls: u64,
    bytes: u64,
    unsure: u64,
    wrong_yes: u64,
    wrong_no: u64,
}

fn play(name: &str, seeds: std::ops::Range<u64>, reader: Reader, budget: u64, rate: u64) -> Tally {
    let mut tally = Tally::default();
    for seed in seeds {
        let dir = Dir::new(&format!("{name}-{seed}"));
        let mut world = World::new(&dir, seed, 120, rate);
        let mut mcp = Mcp::open(&dir.0, &[]);
        // Some thresholds are far from the sum, some as near as a single order.
        for near in [30, 200, 2000] {
            let shift = world.dice.roll(2 * near);
            let enough = (world.sum() + shift).saturating_sub(near);
            let (calls, bytes) = (mcp.calls, mcp.sent + mcp.received);
            let verdict = decide(&mut mcp, &mut world, reader, enough, budget);
            // Nothing changed since the last read of the reader, so that this is the ledger it decided on.
            let truth = judge(world.sum(), enough);
            assert!(mcp.calls - calls <= budget);
            tally.cases += 1;
            tally.calls += mcp.calls - calls;
            tally.bytes += mcp.sent + mcp.received - bytes;
            tally.unsure += u64::from(verdict == Unsure);
            tally.wrong_yes += u64::from(verdict == Enough && truth == TooLittle);
            tally.wrong_no += u64::from(verdict == TooLittle && truth == Enough);
        }
    }
    tally
}

#[test]
fn a_reader_who_stops_early_is_never_wrong_and_calls_less() {
    // While the ledger is quiet it saves nothing: see the measurement.
    let again = play("drift-again", 0..6, Reader::Again, 12, 80);
    let bounds = play("drift-bounds", 0..6, Reader::Bounds, 12, 80);
    for tally in [again, bounds] {
        assert_eq!((tally.wrong_yes, tally.wrong_no), (0, 0));
    }
    assert!(bounds.unsure <= again.unsure && bounds.calls < again.calls);
    // Too small a budget leaves it open and never guesses.
    let short = play("drift-short", 0..2, Reader::Bounds, 2, 40);
    assert_eq!((short.unsure, short.wrong_yes, short.wrong_no), (short.cases, 0, 0));
}

struct Paid {
    refused: u64,
    paid: u64,
    twice: u64,
    not_offered: u64,
}

// After the decision both groups are prepared and paid; the ledger may change in between and then nothing may be paid.
fn settle(dir: &Dir, world: &mut World, rounds: usize) -> Paid {
    let mut router = Mcp::spawn(&dir.0, &["--sessions", "2", "--as", "m"]);
    for slot in 0..2 {
        router.request(Some(slot), "initialize", json!({}));
    }
    let mut seen = Paid { refused: 0, paid: 0, twice: 0, not_offered: 0 };
    for _ in 0..rounds {
        let ids: Vec<String> = world.open.keys().take(8).cloned().collect();
        let plans: Vec<Value> = ids
            .chunks(4)
            .enumerate()
            .map(|(slot, ids)| json!({"slot":slot,"candidates":ids,"unit_cost":1,"min_margin":1}))
            .collect();
        let review = router.call(Some(0), "prepare_group", json!({"plans":plans}));
        let tickets: Vec<Value> = review["results"].as_array().unwrap().iter().map(|r| r["ticket"].clone()).collect();
        let (made, open) = (world.made, world.open.len());
        world.maybe_change();
        let changed = (made, open) != (world.made, world.open.len());
        let before = dir.read();
        let answer = router.try_call(Some(0), "commit_group", json!({"tickets":tickets}));
        assert_eq!(answer.is_err(), changed);
        if let Err(error) = answer {
            assert!(error.contains("ledger_changed") || error.contains("changed"), "{error}");
            assert_eq!(dir.read(), before, "a stale group was paid");
            seen.refused += 1;
        }
        // The same tickets once more: never a second payment.
        let paid = dir.read();
        assert!(router.try_call(Some(0), "commit_group", json!({"tickets":tickets})).is_err());
        assert_eq!(dir.read(), paid);
        for line in paid[before.len()..].lines() {
            let id = line.split(' ').nth(1).unwrap();
            seen.paid += 1;
            seen.not_offered += u64::from(world.open.remove(id).is_none());
        }
    }
    let mut jobs = BTreeSet::new();
    let text = dir.read();
    let reused = text.lines().filter_map(|line| line.strip_prefix("reuse ")?.split(' ').next());
    seen.twice = reused.filter(|id| !jobs.insert(*id)).count() as u64;
    seen
}

#[test]
fn a_ticket_group_of_an_older_ledger_is_refused_after_the_decision() {
    let dir = Dir::new("drift-settle");
    let mut world = World::new(&dir, 5, 80, 50);
    let seen = settle(&dir, &mut world, 8);
    assert!(seen.refused > 0 && seen.paid > 0);
    assert_eq!((seen.twice, seen.not_offered), (0, 0));
}

const SLOTS: usize = 16;
const WATCHED: usize = 32;

// Sixteen watching slots after each edit: polling all of them, against polling those that the alert names.
fn alerts(name: &str, seed: u64, rounds: usize, only_pending: bool) -> [u64; 4] {
    let dir = Dir::new(name);
    dir.write("deposit p 1000000\n");
    let mut dice = Dice(seed);
    let mut router = Mcp::spawn(&dir.0, &["--sessions", &SLOTS.to_string()]);
    let mut other = Mcp::open(&dir.0, &[]);
    let ids = |slot: usize| json!({"prefix":format!("s{slot}-"),"first":"00","count":WATCHED});
    let mut watches: Vec<Value> = (0..SLOTS)
        .map(|slot| {
            router.request(Some(slot), "initialize", json!({}));
            router.call(Some(slot), "watch_phases", json!({"ids":ids(slot)}))["watch"].take()
        })
        .collect();
    let mut state = vec![vec!["missing".to_string(); WATCHED]; SLOTS];
    let mut steps = vec![[0u8; WATCHED]; SLOTS];
    let mut edit = |dice: &mut Dice| {
        let (slot, job) = (dice.roll(SLOTS as u64 + 4) as usize, dice.roll(WATCHED as u64) as usize);
        // Some edits touch no watched order at all.
        let step = if slot < SLOTS { steps[slot][job] } else { 2 };
        dir.append(&match step {
            0 => format!("offer s{slot}-{job:02} p 10\n"),
            1 => format!("cancel s{slot}-{job:02} p\n"),
            _ => "deposit q 1\n".to_string(),
        });
        if slot < SLOTS {
            steps[slot][job] += 1;
        }
    };
    let (calls, bytes) = (router.calls, router.sent + router.received);
    let (mut deferred, mut wrong) = (0, 0);
    for _ in 0..rounds {
        edit(&mut dice);
        // A poll that meets another ledger is deferred and keeps its cursor; the round starts again.
        'round: loop {
            let alert = router.call(Some(0), "phase_alerts", json!({}));
            let pending: Vec<usize> = if only_pending {
                alert["pending"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as usize).collect()
            } else {
                (0..SLOTS).collect()
            };
            for (at, slot) in pending.into_iter().enumerate() {
                if at == 0 && dice.roll(4) == 0 {
                    edit(&mut dice);
                }
                let args = json!({"watch":watches[slot],"if_revision":alert["revision"]});
                let delta = router.call(Some(slot), "phase_changes", args);
                if delta["status"] == "deferred" {
                    deferred += 1;
                    continue 'round;
                }
                for (label, list) in delta["changes"].as_object().unwrap() {
                    watch_format::listed(list).into_iter().for_each(|i| state[slot][i] = label.clone());
                }
                watches[slot] = delta["watch"].clone();
            }
            break;
        }
        for (slot, state) in state.iter().enumerate() {
            let names: Vec<String> = (0..WATCHED).map(|i| format!("s{slot}-{i:02}")).collect();
            let (truth, _) = watch_format::read(&mut other, &names);
            let differ = state.iter().zip(&truth).filter(|(a, b)| a.as_str() != b.as_deref().unwrap_or("missing"));
            wrong += differ.count() as u64;
        }
    }
    [router.calls - calls, router.sent + router.received - bytes, deferred, wrong]
}

#[test]
fn slots_that_no_alert_names_need_no_poll() {
    let all = alerts("alerts-all", 3, 20, false);
    let pending = alerts("alerts-pending", 3, 20, true);
    assert_eq!((all[3], pending[3]), (0, 0));
    assert!(all[2] > 0 && pending[2] > 0);
    assert!(4 * pending[0] < all[0], "{pending:?} {all:?}");
}

#[test]
#[ignore = "a measurement"]
fn crowd_drift() {
    under("alone", 1, 1, 1, "decision");
    for rate in [10, 40, 80] {
        for budget in BUDGETS {
            for (what, reader) in [("mixed", Reader::Mixed), ("again", Reader::Again), ("bounds", Reader::Bounds)] {
                let tally = play(&format!("drift-{what}-{rate}-{budget}"), 0..24, reader, budget, rate);
                let name = format!("drift.changes{rate}.budget{budget}.{what}");
                measured(&format!("{name}.calls"), tally.calls as f64 / tally.cases as f64, "calls/decision");
                measured(&format!("{name}.bytes"), tally.bytes / tally.cases, "bytes/decision");
                measured(&format!("{name}.unsure"), 100 * tally.unsure / tally.cases, "percent");
                println!("answered {name}.wrong_approvals = {} of {}", tally.wrong_yes, tally.cases);
                println!("answered {name}.wrong_refusals = {} of {}", tally.wrong_no, tally.cases);
            }
        }
    }
    let dir = Dir::new("drift-settled");
    let mut world = World::new(&dir, 7, 400, 50);
    let seen = settle(&dir, &mut world, 40);
    println!("answered drift.settle.stale_groups_refused = {} of 40", seen.refused);
    println!("answered drift.settle.paid = {}", seen.paid);
    println!("answered drift.settle.paid_twice = {}", seen.twice);
    println!("answered drift.settle.paid_without_offer = {}", seen.not_offered);
    under("shared", 1, SLOTS, 1, "edit-to-current");
    for (what, only_pending) in [("all", false), ("pending", true)] {
        let [calls, bytes, deferred, wrong] = alerts(&format!("alerts-m-{what}"), 9, 100, only_pending);
        measured(&format!("drift.watch.{what}.calls"), calls as f64 / 100.0, "calls/edit");
        measured(&format!("drift.watch.{what}.bytes"), bytes / 100, "bytes/edit");
        println!("answered drift.watch.{what}.deferred = {deferred}");
        println!("answered drift.watch.{what}.wrong_positions = {wrong}");
    }
}
