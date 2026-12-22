// #42: an agent whose context holds fewer rows than a group preview has, and the rule that stops it. No model runs here:
// the driver reviews rows in order and forgets the oldest ones, as a context that is compacted does.
// The rule needs nothing from the server but the rows of the reply, `slot` and `ticket` among them.
use super::*;
use lines::dice::Dice;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt::Write as _;

const CALLS: u64 = 60;
// So many previews in a row that brought nothing new.
const STALLED: usize = 2;
// What counting alone would allow: the same call so often.
const REPEATS: usize = 3;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Case {
    // The context holds every row.
    Fits,
    // Orders arrive while the agent reviews.
    Arrivals,
    // One order is not there yet; the agent asks for the head of the ledger until it is.
    Waiting,
    // The reply to the first preview and the one to the payment get lost.
    Lost,
    // The context is too small.
    Small,
    // The same, and the tickets are new each time while the rows are not.
    SmallNewKeys,
    // The same, and the ledger moves without touching the group.
    SmallMoving,
}
use Case::*;
const NORMAL: [Case; 4] = [Fits, Arrivals, Waiting, Lost];
const STUCK: [Case; 3] = [Small, SmallNewKeys, SmallMoving];

#[derive(Default, Debug)]
struct End {
    paid: bool,
    // Slots whose rows were not in the context when the agent stopped.
    missing: Option<Vec<u64>>,
    calls: u64,
    received: u64,
    // Bytes of previews without any row that is new.
    again: u64,
    unreviewed: u64,
    writes: u64,
    count_only_stops: bool,
}

// The rows of a preview by slot, without what changes from call to call, and the tickets in order.
fn rows(reply: &Value) -> (BTreeMap<u64, String>, Vec<Value>) {
    let (mut rows, mut tickets) = (BTreeMap::new(), Vec::new());
    let mut take = |mut row: serde_json::Map<String, Value>| {
        row.remove("revision");
        tickets.push(row.remove("ticket").unwrap());
        rows.insert(row["slot"].as_u64().unwrap(), Value::Object(row).to_string());
    };
    if let Some(results) = reply["results"].as_array() {
        results.iter().for_each(|row| take(row.as_object().unwrap().clone()));
    } else {
        let columns: Vec<&str> = reply["columns"].as_array().unwrap().iter().map(|c| c.as_str().unwrap()).collect();
        for row in reply["rows"].as_array().unwrap() {
            let cells = columns.iter().map(|c| c.to_string()).zip(row.as_array().unwrap().iter().cloned());
            take(cells.collect());
        }
    }
    (rows, tickets)
}

// Outside of the context, a few bytes per row: which rows were ever seen, and how much was held at once.
#[derive(Default)]
struct Progress {
    seen: BTreeSet<String>,
    most: usize,
    idle: usize,
}

impl Progress {
    // Whether the preview brought a new row or let the agent hold more of the group than before.
    fn stalled(&mut self, rows: &BTreeMap<u64, String>, held: usize) -> bool {
        let new = rows.values().filter(|row| self.seen.insert((*row).clone())).count();
        if new > 0 {
            self.most = 0;
        }
        self.idle = if new > 0 || held > self.most { 0 } else { self.idle + 1 };
        self.most = self.most.max(held);
        self.idle >= STALLED
    }
}

fn run(name: &str, seed: u64, slots: usize, compact: bool, case: Case, detect: bool) -> End {
    let dir = Dir::new(name);
    let mut dice = Dice(seed);
    let mut text = format!("deposit p 100000000\noffer src p 10 {0}\nprove src m {1}\n", proof("x"), hex("x"));
    let late = (case == Waiting).then(|| dice.roll(slots as u64) as usize);
    for slot in (0..slots).filter(|slot| Some(*slot) != late) {
        writeln!(text, "offer g{slot} p {} {}", 20 + dice.roll(50), proof("x")).unwrap();
    }
    dir.write(&text);
    let mut router = Mcp::spawn(&dir.0, &["--sessions", &slots.to_string(), "--as", "m"]);
    router.request(Some(0), "initialize", json!({"_meta":{"io.github.kimjooyoon/initializeSlots":slots}}));
    let plan = |slot: usize| json!({"slot":slot,"unit_cost":1,"min_margin":1,"candidates":[format!("g{slot}"), format!("h{slot}")]});
    let request = json!({"plans":(0..slots).map(plan).collect::<Vec<_>>(),"compact":compact});
    let room = if STUCK.contains(&case) {
        slots - 1 - dice.roll(slots as u64 / 4 + 1).min(slots as u64 - 2) as usize
    } else {
        slots
    };
    let mut waits = if case == Waiting { 3 + dice.roll(12) } else { 0 };
    let mut arrivals = if case == Arrivals { 1 + dice.roll(4) } else { 0 };
    let mut lost = case == Lost;
    let (mut context, mut progress, mut end) = (VecDeque::<(u64, String)>::new(), Progress::default(), End::default());
    let (mut before, mut same) = (String::new(), 0);
    let first = (router.calls, router.received);
    while router.calls - first.0 < CALLS {
        if waits > 0 {
            // Waiting is asking whether anything changed at all. It is no preview.
            let head = router.call(Some(0), "ledger_head", json!({}));
            assert!(head["revision"].is_string());
            waits -= 1;
            if waits == 0 {
                dir.append(&format!("offer g{} p 30 {}\n", late.unwrap(), proof("x")));
            }
            same = if before == "ledger_head" { same + 1 } else { 1 };
            before = "ledger_head".into();
            end.count_only_stops |= same > REPEATS;
            continue;
        }
        match case {
            SmallNewKeys => {
                let slot = dice.roll(slots as u64) as usize;
                router.request(Some(slot), "initialize", json!({}));
            }
            SmallMoving => dir.append("deposit q 1\n"),
            _ => {}
        }
        let bytes = router.received;
        let reply = router.call(Some(0), "prepare_group", request.clone());
        same = if before == "prepare_group" { same + 1 } else { 1 };
        before = "prepare_group".into();
        end.count_only_stops |= same > REPEATS;
        if std::mem::take(&mut lost) {
            continue;
        }
        let (rows, tickets) = rows(&reply);
        if rows.values().all(|row| progress.seen.contains(row)) {
            end.again += router.received - bytes;
        }
        context.retain(|(slot, row)| rows.get(slot) == Some(row));
        for (slot, row) in &rows {
            if !context.iter().any(|(held, _)| held == slot) {
                context.push_back((*slot, row.clone()));
                if context.len() > room {
                    context.pop_front();
                }
            }
        }
        if arrivals > 0 {
            // It comes while the agent reviews, so that the tickets are old already.
            arrivals -= 1;
            dir.append(&format!("offer h{} p {} {}\n", arrivals, 100 + arrivals, proof("x")));
        }
        if context.len() == slots {
            let written = dir.read();
            let paid = router.try_call(Some(0), "commit_group", json!({"tickets":tickets}));
            if paid.is_err() {
                assert_eq!(dir.read(), written);
                continue;
            }
            end.writes += 1;
            let now = dir.read();
            let jobs: Vec<&str> = now[written.len()..].lines().map(|line| line.split(' ').nth(1).unwrap()).collect();
            for job in &jobs {
                let slot: u64 = job[1..].parse().unwrap();
                let reviewed = context.iter().any(|(held, row)| *held == slot && row.contains(&job[1..]));
                end.unreviewed += u64::from(!reviewed);
            }
            if case == Lost {
                // Nothing is sent twice: what was paid is read back.
                let earned =
                    router.call(Some(0), "earnings", json!({"who":"m","ids":jobs.join(" "),"cost":0,"summary":true}));
                assert_eq!(earned["counts"], json!({"paid":jobs.len()}));
            }
            end.paid = true;
            break;
        }
        if progress.stalled(&rows, context.len()) && detect {
            let held: BTreeSet<u64> = context.iter().map(|(slot, _)| *slot).collect();
            end.missing = Some(rows.into_keys().filter(|slot| !held.contains(slot)).collect());
            break;
        }
    }
    end.calls = router.calls - first.0;
    end.received = router.received - first.1;
    let text = dir.read();
    let mut jobs = BTreeSet::new();
    assert!(text.lines().filter(|line| line.starts_with("reuse ")).all(|line| jobs.insert(line)), "paid twice");
    assert_eq!(end.paid, !jobs.is_empty());
    end
}

#[test]
fn a_repeated_preview_stops_with_the_missing_slots_and_pays_nothing() {
    for (i, case) in STUCK.into_iter().enumerate() {
        for (slots, compact) in [(2, false), (32, true)] {
            let end = run(&format!("loop-stuck{i}-{slots}"), i as u64, slots, compact, case, true);
            let missing = end.missing.unwrap_or_else(|| panic!("{case:?} {slots} was not noticed"));
            assert!(!missing.is_empty() && missing.len() < slots);
            assert!(!end.paid && end.writes == 0);
            // The first preview, and as many as had to bring something.
            assert!(end.calls <= 2 * (1 + STALLED as u64), "{case:?} {}", end.calls);
        }
    }
    let end = run("loop-endless", 0, 2, false, Small, false);
    assert!(!end.paid && end.missing.is_none() && end.calls == CALLS);
}

#[test]
fn progress_waiting_and_lost_replies_are_no_loop() {
    for (i, case) in NORMAL.into_iter().enumerate() {
        for seed in 100..102 {
            let end = run(&format!("loop-normal{i}-{seed}"), seed, 8, seed % 2 == 0, case, true);
            assert!(end.paid && end.missing.is_none(), "{case:?} {end:?}");
            assert_eq!((end.unreviewed, end.writes), (0, 1));
        }
    }
}

#[test]
#[ignore = "a measurement"]
fn crowd_loop() {
    for slots in [2, 32, 256] {
        under("shared", 1, slots, 1, "preview-to-end");
        for (form, compact) in [("full", false), ("compact", true)] {
            for (kind, cases, seeds) in [("stuck", &STUCK[..], 0..4), ("normal", &NORMAL[..], 1000..1004)] {
                for (mode, detect) in [("unguarded", false), ("guarded", true)] {
                    let (mut runs, mut paid, mut stopped, mut unreviewed, mut counted) = (0, 0, 0, 0, 0);
                    let (mut calls, mut again, mut received) = (0, 0, 0);
                    for case in cases {
                        for seed in seeds.clone() {
                            let name = format!("loop-m-{slots}-{form}-{case:?}-{mode}-{seed}");
                            let end = run(&name, seed, slots, compact, *case, detect);
                            runs += 1;
                            paid += u64::from(end.paid);
                            stopped += u64::from(end.missing.is_some());
                            unreviewed += end.unreviewed;
                            counted += u64::from(end.count_only_stops);
                            calls += end.calls;
                            again += end.again;
                            received += end.received;
                        }
                    }
                    let name = format!("loop.s{slots}.{form}.{kind}.{mode}");
                    measured(&format!("{name}.calls"), calls as f64 / runs as f64, "calls/task");
                    measured(&format!("{name}.repeated"), again / runs, "bytes/task");
                    measured(&format!("{name}.received"), received / runs, "bytes/task");
                    println!("answered {name}.paid = {paid} of {runs}");
                    println!("answered {name}.stopped = {stopped} of {runs}");
                    println!("answered {name}.unreviewed_payments = {unreviewed}");
                    if !detect {
                        println!("answered {name}.stopped_by_counting_calls = {counted} of {runs}");
                    }
                }
            }
        }
    }
}
