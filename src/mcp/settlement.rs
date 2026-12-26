use super::*;
use lines::dice::{Dice, replay, rounds};
use std::alloc::{GlobalAlloc, Layout};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::time::Instant;

#[cfg(target_os = "macos")]
static INNER: wtn::pages::Pages<{ 512 << 10 }> = wtn::pages::Pages;
#[cfg(not(target_os = "macos"))]
static INNER: std::alloc::System = std::alloc::System;

struct Counted;
#[global_allocator]
static MEMORY: Counted = Counted;

type Marks = Vec<(&'static str, Instant)>;
type Fault = Box<dyn FnOnce() -> String>;
thread_local! {
    static TAKEN: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
    static GIVEN: Cell<usize> = const { Cell::new(0) };
    static MARKS: RefCell<Option<Marks>> = const { RefCell::new(None) };
    static FAULT: RefCell<Option<Fault>> = const { RefCell::new(None) };
}

fn taken(bytes: usize) {
    let (count, all) = TAKEN.get();
    TAKEN.set((count + 1, all.wrapping_add(bytes)));
}

/// How often this thread took memory, and how many bytes of it nobody gave back.
pub(super) fn heap() -> [usize; 2] {
    let (count, all) = TAKEN.get();
    [count, all.wrapping_sub(GIVEN.get())]
}

unsafe impl GlobalAlloc for Counted {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        taken(layout.size());
        unsafe { INNER.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        taken(layout.size());
        unsafe { INNER.alloc_zeroed(layout) }
    }
    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        GIVEN.set(GIVEN.get().wrapping_add(layout.size()));
        unsafe { INNER.dealloc(p, layout) }
    }
    unsafe fn realloc(&self, p: *mut u8, old: Layout, size: usize) -> *mut u8 {
        taken(size.saturating_sub(old.size()));
        GIVEN.set(GIVEN.get().wrapping_add(old.size().saturating_sub(size)));
        unsafe { INNER.realloc(p, old, size) }
    }
}

pub(super) fn mark(at: &'static str) {
    MARKS.with_borrow_mut(|marks| {
        if let Some(marks) = marks
            && marks.iter().all(|(name, _)| *name != at)
        {
            marks.push((at, Instant::now()));
        }
    });
}

pub(super) fn faulted<T>(write: Result<T, String>) -> Result<T, String> {
    match FAULT.take() {
        Some(fault) if write.is_ok() => Err(fault()),
        _ => write,
    }
}

struct Router {
    dir: PathBuf,
    m: Market,
    sessions: Vec<Session>,
    cache: RouterCache,
    wire: [usize; 2],
}

impl Drop for Router {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn market(dir: &std::path::Path, sync: bool) -> Market {
    let mut m = Market::connect(dir.to_str().unwrap());
    m.deals = m.deals.with_cache(dir.join("cache")).with_batched_snapshots();
    if sync {
        m.deals = m.deals.with_sync();
    }
    m
}

impl Router {
    fn new(name: &str, slots: usize, ledger: &str, sync: bool) -> Self {
        let dir = std::env::temp_dir().join(format!("wtn-settlement-{name}-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("market.deals"), ledger).unwrap();
        let m = market(&dir, sync);
        let sessions = (0..slots).map(|i| Session { ready: true, slot: Some(i as u8), ..Session::default() }).collect();
        Self { dir, m, sessions, cache: RouterCache::default(), wire: [0; 2] }
    }

    fn path(&self) -> PathBuf {
        self.dir.join("market.deals")
    }

    fn ledger(&self) -> String {
        std::fs::read_to_string(self.path()).unwrap()
    }

    fn ask(&mut self, slot: usize, name: &str, args: Value) -> Value {
        let request = json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":name,"arguments":args,
            "_meta":{"io.github.kimjooyoon/session":slot}}});
        self.wire[0] += json_bytes(&request) + 1;
        let mut answer = reply(&mut self.m, Some("m"), false, &mut self.sessions, &mut self.cache, request).unwrap();
        self.wire[1] += json_bytes(&answer) + 1;
        answer["result"].take()
    }

    fn data(&mut self, slot: usize, name: &str, args: Value) -> Value {
        let mut answer = self.ask(slot, name, args);
        assert!(answer["structuredContent"].is_object(), "{name} {answer}");
        answer["structuredContent"].take()
    }
}

fn proof() -> String {
    format!("sha256-{}", deals::hash(b"x"))
}

fn expand(ids: &Value) -> Vec<String> {
    let all = ids["ranges"].as_array().map_or(std::slice::from_ref(ids), Vec::as_slice);
    all.iter()
        .flat_map(|ids| {
            let (prefix, jobs) = compact_jobs(ids).unwrap();
            let mut buffer = prefix.to_owned();
            let mut jobs = jobs;
            std::iter::from_fn(move || jobs.next().map(|id| lookup_id(&mut buffer, prefix, id).to_owned()))
                .collect::<Vec<_>>()
        })
        .collect()
}

fn paid_to(ledger: &deals::Ledger, id: &str, who: &str) -> bool {
    ledger.find(id).is_some_and(|claim| claim.phase == deals::Phase::Paid && claim.by == who)
}

const UNCERTAIN_ROUNDS: u64 = 160;

// Kinds: every ticket written, others write after it, the end of the write is lost, and another maker takes that end.
fn uncertain_round(round: u64, dice: &mut Dice) -> [u64; 8] {
    let slots = 2 + dice.roll(5) as usize;
    let sizes: Vec<usize> =
        (0..slots).map(|_| 1 + dice.roll(if round.is_multiple_of(8) { 40 } else { 4 }) as usize).collect();
    let jobs: usize = sizes.iter().sum();
    let hash = proof();
    let mut ledger =
        format!("deposit p 100000\noffer src p 10 {hash}\nprove src m 78\noffer other p 10 {hash}\nprove other z 78\n");
    for i in 0..jobs {
        ledger += &format!("offer j{i:03} p 20 {hash}\noffer k{i:03} p 20 {hash}\n");
    }
    let mut router = Router::new(&format!("uncertain-{round}"), slots, &ledger, false);
    let mut from = 0;
    let plans: Vec<_> = (0..slots)
        .map(|slot| {
            let ids: Vec<_> = (from..from + sizes[slot]).map(|i| format!("j{i:03}")).collect();
            from += sizes[slot];
            json!({"slot":slot,"candidates":ids,"unit_cost":1 + slot,"min_margin":1,"limit":64})
        })
        .collect();
    let ranged = dice.roll(2) == 1;
    let plan = router.data(0, "prepare_group", json!({"plans":plans,"group_ticket":true,"range_ids":ranged}));
    let (kind, status) = (dice.roll(4), ["durability", "revision"][dice.roll(2) as usize]);
    let left = if kind < 2 { jobs } else { dice.roll(jobs as u64) as usize };
    let takes = if kind == 3 { 1 + dice.roll((jobs - left) as u64) as usize } else { 0 };
    let path = router.path();
    let start = ledger.len();
    FAULT.set(Some(Box::new(move || {
        let mut now = std::fs::read_to_string(&path).unwrap();
        let end = now[start..].split_inclusive('\n').take(left).map(str::len).sum::<usize>();
        now.truncate(start + end);
        match kind {
            1 => now += "deposit q 5\nreuse k000 z other\ncancel k001 p\n",
            3 => (left..left + takes).for_each(|i| now += &format!("reuse j{i:03} z other\nreuse k{i:03} m src\n")),
            _ => {}
        }
        std::fs::write(&path, now).unwrap();
        format!("written but {status} uncertain: injected")
    })));
    let observe = dice.roll(4) != 0;
    let pay = json!({"tickets":plan["group_ticket"],"range_ids":ranged,"observe_on_error":observe});
    let answer = router.ask(0, "commit_group", pay.clone());
    assert!(FAULT.take().is_none(), "the group was not written: {answer}");
    let result = &answer["structuredContent"];
    assert_eq!((&answer["isError"], &result["retry"]), (&json!(true), &json!(false)));
    assert_eq!(result["status"], format!("{status}_uncertain"));
    assert!(result.get("next_revision").is_none());
    let ids = expand(&result["verify_ids"]);
    assert_eq!(ids, (0..jobs).map(|i| format!("j{i:03}")).collect::<Vec<_>>());
    let after = router.ledger();
    let mut fresh = Market::connect(router.dir.to_str().unwrap());
    fresh.deals = fresh.deals.with_cache(router.dir.join("fresh"));
    let truth = fresh.deals.read().unwrap();
    let mut from = 0;
    let open: Vec<Vec<String>> = sizes
        .iter()
        .filter_map(|n| {
            let part = ids[from..from + n].to_vec();
            from += n;
            part.iter().any(|id| !paid_to(truth, id, "m")).then_some(part)
        })
        .collect();
    let reward = |n: usize| 9 + 19 * n as u64;
    let same_total = truth.purse(&deals::Place::Person("m".into())).sum() == reward(jobs) && !open.is_empty();
    let observed = if observe {
        result["observed"].clone()
    } else {
        assert!(result.get("observed").is_none());
        let query = json!({"who":"m","ids":result["verify_ids"],"cost":result["verify_costs"],"summary":true});
        let full = router.data(0, "earnings", query);
        let again = observe_uncertain(&mut router.m, result).unwrap();
        assert_eq!(full["rows"], again["rows"]);
        again
    };
    let recheck = &observed["recheck"];
    let asked = if recheck.is_null() { Vec::new() } else { expand(&recheck["ids"]) };
    assert_eq!(asked, open.concat(), "{result}");
    assert_eq!(router.ask(0, "commit_group", pay)["isError"], true);
    assert_eq!(router.ledger(), after, "an uncertain group is never paid again by itself");
    if !asked.is_empty() {
        let mut query = recheck.clone();
        query["summary"] = true.into();
        let rows = router.data(0, "earnings", query)["rows"].take();
        assert!(rows.as_array().unwrap().iter().all(|row| row[8]["paid"] != row[7]), "{rows}");
        let rest = json!({"candidates":asked,"unit_cost":0,"min_margin":0,"limit":256,"prepare":true});
        let next = router.data(0, "reuse_exact", rest);
        if next["ticket"].is_string() {
            router.data(0, "commit_exact", json!({"ticket":next["ticket"]}));
        }
    }
    let end = router.ledger();
    let truth = router.m.deals.read().unwrap();
    for (i, id) in ids.iter().enumerate() {
        assert_eq!(end.matches(&format!("reuse {id} ")).count(), 1, "{id} is paid once");
        assert!(paid_to(truth, id, if (left..left + takes).contains(&i) { "z" } else { "m" }));
    }
    let mut counts = [0; 8];
    counts[kind as usize] = 1;
    counts[4] = u64::from(same_total);
    counts[5] = slots as u64;
    counts[6] = open.len() as u64;
    counts[7] = u64::from(observe);
    counts
}

#[test]
fn uncertain_group_writes_recheck_only_unproven_tickets_and_never_pay_twice() {
    let counts = rounds(UNCERTAIN_ROUNDS, uncertain_round);
    assert!(counts[..5].iter().all(|n| *n > 10) && counts[6] > 50 && counts[5] > 2 * counts[6], "{counts:?}");
}

#[test]
#[ignore = "replays WTN_UNCERTAIN_ROUND"]
fn replay_uncertain_round() {
    replay("WTN_UNCERTAIN_ROUND", UNCERTAIN_ROUNDS, uncertain_round);
}

fn percentiles(mut all: Vec<f64>) -> [f64; 2] {
    all.sort_by(f64::total_cmp);
    [50, 95].map(|percent| all[(all.len() * percent / 100).min(all.len() - 1)])
}

fn say_time(name: &str, all: Vec<f64>) {
    for (percent, value) in ["p50", "p95"].into_iter().zip(percentiles(all)) {
        println!("measured {name}.{percent} {value:.1} us");
    }
}

fn offers(jobs: usize) -> String {
    let hash = proof();
    let mut ledger = format!("deposit p 100000000\noffer s p 10 {hash}\nprove s m 78\n");
    (0..jobs).for_each(|i| ledger += &format!("offer j{i:05} p 20 {hash}\n"));
    ledger
}

fn ranges(sizes: &[usize]) -> Vec<Value> {
    let mut from = 0;
    let plan = |(slot, n): (usize, &usize)| {
        let ids = json!({"prefix":"j","first":format!("{from:05}"),"count":n});
        from += n;
        json!({"slot":slot,"candidates":ids,"unit_cost":1,"min_margin":1,"limit":n})
    };
    sizes.iter().enumerate().map(plan).collect()
}

#[test]
#[ignore = "a measurement"]
fn uncertain_group_cost() {
    const ROUNDS: usize = 40;
    for (slots, each) in [(8, 1), (8, 64), (64, 64)] {
        for lost in [0, 1, 4] {
            // 0: the reply is observed and rechecked, 1: all of verify_ids is read again.
            let mut times = [Vec::new(), Vec::new()];
            let mut looks = Vec::new();
            let mut seen = [[0; 4]; 2];
            for _ in 0..ROUNDS {
                for full in [false, true] {
                    let mut router = Router::new("uncertain-cost", slots, &offers(slots * each), false);
                    let plans = json!({"plans":ranges(&vec![each; slots]),"group_ticket":true,"range_ids":true});
                    let plan = router.data(0, "prepare_group", plans);
                    let (path, keep) = (router.path(), (slots - lost) * each);
                    let start = router.ledger().len();
                    FAULT.set(Some(Box::new(move || {
                        let mut now = std::fs::read_to_string(&path).unwrap();
                        let end = now[start..].split_inclusive('\n').take(keep).map(str::len).sum::<usize>();
                        now.truncate(start + end);
                        std::fs::write(&path, now).unwrap();
                        "written but durability uncertain: injected".into()
                    })));
                    let pay = json!({"tickets":plan["group_ticket"],"range_ids":true,"observe_on_error":!full});
                    let result = router.ask(0, "commit_group", pay)["structuredContent"].take();
                    router.wire = [0; 2];
                    if !full {
                        let clock = Instant::now();
                        observe_uncertain(&mut router.m, &result).unwrap();
                        looks.push(clock.elapsed().as_nanos() as f64 / 1000.0);
                    }
                    let clock = Instant::now();
                    let (calls, reads, held) = if full {
                        let query =
                            json!({"who":"m","ids":result["verify_ids"],"cost":result["verify_costs"],"summary":true});
                        let rows = router.data(0, "earnings", query)["rows"].take();
                        let open = rows.as_array().unwrap().iter().filter(|row| row[8]["paid"] != row[7]).count();
                        (1, slots * each, open)
                    } else if let Some(recheck) = result["observed"].get("recheck") {
                        let mut query = recheck.clone();
                        query["summary"] = true.into();
                        let rows = router.data(0, "earnings", query)["rows"].take();
                        (1, expand(&recheck["ids"]).len(), rows.as_array().unwrap().len())
                    } else {
                        (0, 0, 0)
                    };
                    times[usize::from(full)].push(clock.elapsed().as_nanos() as f64 / 1000.0);
                    assert_eq!(held, lost);
                    let all = &mut seen[usize::from(full)];
                    [calls, reads, held, router.wire[0]].into_iter().zip(all).for_each(|(n, all)| *all += n);
                }
            }
            say_time(&format!("uncertain.{slots}x{each}.lost{lost}.observe_in_reply"), looks);
            for ((name, times), [calls, reads, held, bytes]) in ["partial", "full"].into_iter().zip(times).zip(seen) {
                let name = format!("uncertain.{slots}x{each}.lost{lost}.{name}");
                println!("measured {name}.extra_calls {} calls", calls / ROUNDS);
                println!("measured {name}.extra_ids {} ids", reads / ROUNDS);
                println!("measured {name}.request {} bytes", bytes / ROUNDS);
                println!("measured {name}.withheld {} %", 100 * held / (ROUNDS * slots));
                say_time(&name, times);
            }
        }
    }
}

const CHOICES: [(&str, bool, bool); 4] = [
    ("built.known", false, false),
    ("built.reread", false, true),
    ("stored.known", true, false),
    ("stored.reread", true, true),
];

// `stored` keeps the event text of the review instead of building it again, `reread` looks at each job for the receipt.
fn prepared(router: &mut Router, sizes: &[usize], (_, stored, reread): (&str, bool, bool)) -> Value {
    let plans = json!({"plans":ranges(sizes),"group_ticket":true,"range_ids":true});
    let plan = router.data(0, "prepare_group", plans);
    for session in &mut router.sessions[..sizes.len()] {
        let batch = session.pending.as_mut().unwrap();
        if stored {
            let text = batch.events.materialize(batch.end, "m").unwrap().into_owned();
            let hash = batch.events.hash.clone();
            batch.events = Rc::new(BatchEvents { text, range: None, hash, prefixes: None });
        }
        if reread {
            batch.settlement = None;
        }
    }
    json!({"tickets":plan["group_ticket"]})
}

fn sized() -> [(&'static str, Vec<usize>); 6] {
    [
        ("1", vec![1; 2]),
        ("255", vec![255; 2]),
        ("256", vec![256; 2]),
        ("1024", vec![1024; 2]),
        ("mixed", vec![1, 255, 256, 1024]),
        ("cap", vec![1024; 32]),
    ]
}

#[test]
fn payout_choices_write_the_same_bytes_payouts_and_refusals() {
    for (size, sizes) in sized() {
        let ledger = offers(sizes.iter().sum());
        let said = CHOICES.map(|choice| {
            let mut router = Router::new(&format!("same-{size}-{}", choice.0), sizes.len(), &ledger, false);
            let pay = prepared(&mut router, &sizes, choice);
            let mut stale = ledger.clone() + "deposit q 1\n";
            std::fs::write(router.path(), &stale).unwrap();
            let refused = router.ask(0, "commit_group", pay);
            assert!(refused["content"][0]["text"].as_str().unwrap().starts_with("ledger_changed"), "{refused}");
            assert_eq!(router.ledger(), stale);
            let pay = prepared(&mut router, &sizes, choice);
            let paid = router.data(0, "commit_group", pay.clone());
            assert_eq!(paid["status"], "paid");
            let again = router.ask(0, "commit_group", pay);
            (0..sizes.iter().sum()).for_each(|i| stale += &format!("reuse j{i:05} m s\n"));
            assert!(router.ledger() == stale, "{size} {}", choice.0);
            let purse = router.m.deals.read().unwrap().purse(&deals::Place::Person("m".into())).sum();
            assert_eq!(purse, 9 + 19 * sizes.iter().sum::<usize>() as u64);
            (refused, paid, again)
        });
        // Tickets name the router of this process, so they are equal too.
        assert!(said.iter().all(|one| *one == said[0]), "{size}");
    }
}

#[test]
fn groups_past_the_cap_are_refused_whole() {
    let ledger = offers(33 * 1024);
    let mut router = Router::new("past-cap", 33, &ledger, false);
    let plans = ranges(&[1024; 33]);
    let refused = router.ask(0, "prepare_group", json!({"plans":plans}));
    assert!(refused["content"][0]["text"].as_str().unwrap().starts_with("Group exceeds 32768 jobs"), "{refused}");
    let mut tickets = Vec::new();
    for plans in [&plans[..17], &plans[17..]] {
        let plan = router.data(0, "prepare_group", json!({"plans":plans,"range_ids":true}));
        tickets.extend(plan["results"].as_array().unwrap().iter().map(|one| one["ticket"].clone()));
    }
    let refused = router.ask(0, "commit_group", json!({"tickets":tickets}));
    assert_eq!(refused["content"][0]["text"], "Group exceeds 32768 jobs");
    assert_eq!(router.ledger(), ledger);
    let paid = router.data(0, "commit_group", json!({"tickets":tickets[..32]}));
    assert_eq!(paid["status"], "paid");
}

const PHASES: [(&str, &str, &str); 6] = [
    ("build", "start", "built"),
    ("lock", "built", "locked"),
    ("check", "locked", "applied"),
    ("receipt", "applied", "receipted"),
    ("write", "receipted", "published"),
    ("reply", "published", "end"),
];

fn timed(router: &mut Router, pay: &Value) -> (Marks, (usize, usize)) {
    MARKS.set(Some(Vec::with_capacity(8)));
    let before = TAKEN.get();
    let paid = commit_group(&mut router.m, "m", &mut router.sessions, pay).unwrap();
    let after = TAKEN.get();
    mark("end");
    assert_eq!(paid["status"], "paid");
    (MARKS.take().unwrap(), (after.0 - before.0, after.1 - before.1))
}

fn micros(marks: &Marks, from: &str, to: &str) -> f64 {
    let at = |name| marks.iter().find(|mark| mark.0 == name).unwrap().1;
    at(to).duration_since(at(from)).as_nanos() as f64 / 1000.0
}

const CHILD: &str = "WTN_PAYOUT_CHILD";

#[test]
#[ignore = "started by group_payout_cost"]
fn payout_child() {
    let Ok(what) = std::env::var(CHILD) else { return };
    let (size, choice) = what.split_once(' ').unwrap();
    let sizes = sized().into_iter().find(|one| one.0 == size).unwrap().1;
    let choice = CHOICES.into_iter().find(|one| one.0 == choice).unwrap();
    let mut router = Router::new("child", sizes.len(), &offers(sizes.iter().sum()), true);
    let pay = prepared(&mut router, &sizes, choice);
    timed(&mut router, &pay);
    let mut usage = unsafe { std::mem::zeroed::<libc::rusage>() };
    unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) };
    eprintln!("rss {}", usage.ru_maxrss as u64 * if cfg!(target_os = "macos") { 1 } else { 1024 });
}

#[test]
#[ignore = "a measurement"]
fn group_payout_cost() {
    for (size, sizes) in sized() {
        let ledger = offers(sizes.iter().sum());
        let count = if size == "cap" { 12 } else { 40 };
        let mut runs: Vec<Vec<Vec<f64>>> = vec![vec![Vec::new(); PHASES.len() + 2]; CHOICES.len()];
        let mut memory = [(0, 0); CHOICES.len()];
        for _ in 0..count {
            for (at, choice) in CHOICES.into_iter().enumerate() {
                for sync in [true, false] {
                    let mut router = Router::new("cost", sizes.len(), &ledger, sync);
                    let pay = prepared(&mut router, &sizes, choice);
                    let (marks, taken) = timed(&mut router, &pay);
                    if sync {
                        memory[at] = taken;
                        PHASES.iter().zip(&mut runs[at]).for_each(|((_, a, b), all)| all.push(micros(&marks, a, b)));
                        runs[at][PHASES.len()].push(micros(&marks, "start", "end"));
                    } else {
                        runs[at][PHASES.len() + 1].push(micros(&marks, "receipted", "published"));
                    }
                }
            }
        }
        for ((choice, all), (blocks, bytes)) in CHOICES.into_iter().zip(runs).zip(memory) {
            let names = PHASES.map(|phase| phase.0).into_iter().chain(["all", "write_unsynced"]);
            for (name, all) in names.zip(all) {
                say_time(&format!("group.{size}.{}.{name}", choice.0), all);
            }
            println!("measured group.{size}.{}.allocations {blocks} blocks", choice.0);
            println!("measured group.{size}.{}.allocated {bytes} bytes", choice.0);
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["mcp::settlement::payout_child", "--exact", "--ignored", "--nocapture", "--test-threads=1"])
                .env(CHILD, format!("{size} {}", choice.0))
                .output()
                .unwrap();
            let said = String::from_utf8(child.stderr).unwrap();
            let rss = said.lines().find_map(|line| line.strip_prefix("rss ")).unwrap_or_else(|| panic!("{said}"));
            println!("measured group.{size}.{}.rss {} KiB", choice.0, rss.parse::<u64>().unwrap() / 1024);
        }
    }
    let mut waits = Vec::new();
    for _ in 0..40 {
        let mut router = Router::new("lock", 2, &offers(512), true);
        let pay = prepared(&mut router, &[256; 2], CHOICES[0]);
        let held = std::fs::File::open(router.path()).unwrap();
        held.lock().unwrap();
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let holder = std::thread::spawn(move || {
            wait.recv().unwrap();
            let clock = Instant::now();
            while clock.elapsed().as_micros() < 2000 {
                std::hint::spin_loop();
            }
            drop(held);
        });
        go.send(()).unwrap();
        let (marks, _) = timed(&mut router, &pay);
        waits.push(micros(&marks, "built", "locked"));
        holder.join().unwrap();
    }
    say_time("group.256.lock_held_2ms", waits);
}

#[test]
fn a_reused_slot_keeps_only_its_number_and_generation() {
    let mut router = Router::new("reused", 2, &offers(8), false);
    let ids = json!({"prefix":"j","first":"00000","count":8});
    let plan = json!({"candidates":ids,"unit_cost":[1, 2],"min_margin":[1, 1],"prepare":true,"retain":true,
        "winner_only":true,"limit":2});
    assert!(router.data(1, "reuse_exact", plan)["ticket"].is_string());
    let policy = json!({"candidates":ids,"unit_cost":[1, 2],"min_margin":[1, 1],"prepare":true,"save_policy":true});
    router.data(1, "reuse_exact", policy);
    assert!(router.sessions[1].pending.is_some() && router.sessions[1].policy.is_some());
    let epoch = router.sessions[1].epoch;
    let request =
        json!({"jsonrpc":"2.0","method":"initialize","id":1,"params":{"_meta":{"io.github.kimjooyoon/session":1}}});
    reply(&mut router.m, Some("m"), false, &mut router.sessions, &mut router.cache, request).unwrap();
    // A new field of a session has to be named here.
    let Session {
        epoch: now,
        ready: true,
        slot: Some(1),
        reset_watches: true,
        pending: None,
        listings: None,
        declined: None,
        retained: None,
        policy: None,
        window_poll: None,
        receipt_ids: None,
        queue_pass: None,
        subscription: None,
        demand_policy: None,
        draft: None,
    } = &router.sessions[1]
    else {
        panic!("the last session left something")
    };
    assert_eq!(*now, epoch + 1);
}

#[test]
fn a_refused_overlapping_group_keeps_the_watches_of_all_slots() {
    let ledger = offers(4);
    let mut router = Router::new("overlap", 3, &ledger, false);
    let ids = json!({"prefix":"j","first":"00000","count":4});
    let watch = router.data(2, "watch_phases", json!({"ids":ids}))["watch"].clone();
    let plan = |first: &str| {
        json!({"candidates":{"prefix":"j","first":first,"count":2},"unit_cost":1,"min_margin":1,
        "prepare":true,"groupable":true})
    };
    let tickets = [("00000", 0), ("00001", 1)]
        .map(|(first, slot)| router.data(slot, "reuse_exact", plan(first))["ticket"].clone());
    let refused = router.ask(0, "commit_group", json!({"tickets":tickets}));
    assert_eq!(refused["content"][0]["text"], "Overlapping jobs in group");
    assert_eq!(router.ledger(), ledger);
    assert!(router.data(2, "phase_changes", json!({"watch":watch}))["watch"].is_string());
}
