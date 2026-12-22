// #31: what each watching session takes, apart from what replaying the ledger takes.
use super::*;
use std::fmt::Write as _;

const ORDERS: usize = 8192;
const SOURCES: usize = 4;
const REWARDS: [u64; 6] = [20, 35, 35, 50, 20, 1000];
const RESUMES: usize = 192;
const PHASES: [&str; 7] = ["start", "loaded", "watch", "rank", "idle", "resume", "recovered"];

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Flat,
    Mixed,
}

impl Kind {
    fn name(self) -> &'static str {
        if self == Self::Flat { "flat" } else { "mixed" }
    }
    // Flat: one reward, one source, IDs of one width. Mixed: ties and IDs that gain digits.
    fn ids(self) -> Value {
        match self {
            Self::Flat => json!({"prefix":"j","first":"10000","count":ORDERS}),
            Self::Mixed => json!({"prefix":"j","first":"9000","count":ORDERS,"grow":true}),
        }
    }
    fn offers(self) -> String {
        let mut text = String::new();
        for i in 0..ORDERS {
            let (number, reward, source) = match self {
                Self::Flat => (10000 + i, 20, 0),
                Self::Mixed => (9000 + i, REWARDS[i % REWARDS.len()], i % SOURCES),
            };
            writeln!(text, "offer j{number} p {reward} {}", proof(&format!("x{source}"))).unwrap();
        }
        text
    }
}

fn sources() -> String {
    let mut text = String::from("deposit p 1000000000\n");
    for k in 0..SOURCES {
        let delivery = format!("x{k}");
        writeln!(text, "offer src{k} p 10 {}\nprove src{k} m {}", proof(&delivery), hex(&delivery)).unwrap();
    }
    text
}

fn terms(mut args: Value) -> Value {
    for (key, value) in [("unit_cost", 1), ("min_margin", 1), ("limit", 1024), ("max_event_bytes", 1 << 20)] {
        args[key] = value.into();
    }
    args["prepare"] = true.into();
    args["range_ids"] = true.into();
    args
}

struct Fleet {
    processes: Vec<Mcp>,
    sessions: usize,
}

impl Fleet {
    // `shared`: one router serves every session. Otherwise one process each.
    fn open(dir: &Path, sessions: usize, shared: bool) -> Self {
        let processes = if shared {
            let mut router = Mcp::spawn(dir, &["mcp", "--sessions", &sessions.to_string(), "--as", "m"][1..]);
            for slot in 0..sessions {
                router.request(Some(slot), "initialize", json!({}));
            }
            vec![router]
        } else {
            (0..sessions).map(|_| Mcp::open(dir, &["--as", "m"])).collect()
        };
        Self { processes, sessions }
    }
    fn session(&mut self, i: usize) -> (&mut Mcp, Option<usize>) {
        if self.processes.len() == 1 && self.sessions > 1 {
            (&mut self.processes[0], Some(i))
        } else {
            (&mut self.processes[i], None)
        }
    }
    fn call(&mut self, i: usize, name: &str, args: Value) -> Result<Value, String> {
        let (process, slot) = self.session(i);
        process.try_call(slot, name, args)
    }
    fn memory(&self) -> Vec<Memory> {
        self.processes.iter().map(|p| memory(p.pid())).collect()
    }
    fn bytes(&self) -> u64 {
        self.processes.iter().map(|p| p.sent + p.received).sum()
    }
}

struct Seen {
    memory: Vec<Vec<Memory>>,
    peaks: Vec<u64>,
    recover_us: u64,
    resume_us: Vec<u64>,
    resume_bytes: u64,
    ranked: String,
    resumed: String,
    refused: usize,
}

fn facts(answer: &Value) -> Value {
    json!([answer["ids"], answer["sources"], answer["source"], answer["count"], answer["earned"], answer["eligible"]])
}

fn watched(dir: &Dir, n: usize, shared: bool, kind: Kind, resumes: usize) -> Seen {
    dir.write(&sources());
    let mut fleet = Fleet::open(&dir.0, n, shared);
    let mut memory = vec![fleet.memory()];
    for i in 0..n {
        fleet.call(i, "ledger_head", json!({})).unwrap();
    }
    memory.push(fleet.memory());
    let watches: Vec<Value> = (0..n)
        .map(|i| {
            let args = json!({"ids":kind.ids(),"counts_only":true});
            fleet.call(i, "watch_phases", args).unwrap()["watch"].take()
        })
        .collect();
    memory.push(fleet.memory());
    dir.append(&kind.offers());
    let mut ranked = None;
    let mut plans: Vec<Value> = (0..n)
        .map(|i| {
            let plan = fleet.call(i, "reuse_exact", terms(json!({"watch":watches[i]}))).unwrap();
            let facts = facts(&plan).to_string();
            assert_eq!(&facts, ranked.get_or_insert_with(|| facts.clone()), "session {i} ranked otherwise");
            plan
        })
        .collect();
    memory.push(fleet.memory());
    thread::sleep(Duration::from_millis(500));
    memory.push(fleet.memory());
    let (mut resume_us, before) = (Vec::new(), fleet.bytes());
    let mut resumed = String::new();
    // Only the first rank returns the token of the retained set.
    let tokens: Vec<Value> = plans.iter().map(|plan| plan["resume"].clone()).collect();
    for round in 0..resumes {
        // An unrelated edit moves the revision, so each resume has to look again.
        dir.append(&format!("deposit q{round} 1\n"));
        for (i, plan) in plans.iter_mut().enumerate() {
            let start = Instant::now();
            let next = fleet.call(i, "reuse_exact", terms(json!({"resume":tokens[i]}))).unwrap();
            resume_us.push(micros(start));
            resumed = facts(&next).to_string();
            *plan = next;
        }
    }
    let resume_bytes = (fleet.bytes() - before) / resume_us.len() as u64;
    memory.push(fleet.memory());
    let number = if kind == Kind::Flat { 10000 } else { 9000 };
    dir.append(&format!("cancel j{number} p\n"));
    let written = dir.read();
    let refused = (0..n)
        .filter(|&i| {
            let refusal = fleet.call(i, "commit_exact", json!({"ticket":plans[i]["ticket"]}));
            refusal.is_err_and(|e| e.starts_with("ledger_changed"))
        })
        .count();
    assert_eq!(dir.read(), written, "a stale ticket wrote");
    let peaks = fleet.processes.into_iter().map(Mcp::close).collect();
    // Recovery alone: new processes replay the same ledger and watch nothing.
    let start = Instant::now();
    let mut fleet = Fleet::open(&dir.0, n, shared);
    for i in 0..n {
        fleet.call(i, "ledger_head", json!({})).unwrap();
    }
    let recover_us = micros(start) / n as u64;
    memory.push(fleet.memory());
    fleet.processes.into_iter().for_each(|process| _ = process.close());
    Seen { memory, peaks, recover_us, resume_us, resume_bytes, ranked: ranked.unwrap(), resumed, refused }
}

fn report(n: usize, kind: Kind, seen: &Seen) {
    let name = format!("watch.n{n}.{}", kind.name());
    let exit: u64 = seen.peaks.iter().sum();
    for (phase, all) in PHASES.iter().zip(&seen.memory) {
        let sum = |f: fn(&Memory) -> u64| all.iter().map(f).sum::<u64>();
        measured(&format!("{name}.{phase}.private"), sum(|m| m.private), "KiB/group");
        measured(&format!("{name}.{phase}.shared_pages"), sum(|m| m.shared), "KiB/group");
        measured(&format!("{name}.{phase}.resident_sum"), sum(|m| m.resident), "KiB/group");
    }
    measured(&format!("{name}.exit.peak_sum"), exit, "KiB/group");
    measured(&format!("{name}.exit.peak"), seen.peaks.iter().max().unwrap(), "KiB/process");
    // What a session adds beyond replaying the ledger.
    let private = |at: usize| seen.memory[at].iter().map(|m| m.private).sum::<u64>() as i64;
    measured(&format!("{name}.ledger.private"), (private(6) - private(0)) / n as i64, "KiB/session");
    measured(&format!("{name}.watching.private"), (private(4) - private(6)) / n as i64, "KiB/session");
    measured(&format!("{name}.recover"), seen.recover_us, "us/session");
    measured(&format!("{name}.resume.p50"), percentile(&seen.resume_us, 50), "us/request");
    measured(&format!("{name}.resume.p95"), percentile(&seen.resume_us, 95), "us/request");
    measured(&format!("{name}.resume.bytes"), seen.resume_bytes, "bytes/request");
}

fn answer(n: usize, kind: Kind, seen: &Seen) {
    let name = format!("watch.n{n}.{}", kind.name());
    println!("answered {name}.ranked = {}", deals::hash(seen.ranked.as_bytes()));
    println!("answered {name}.resumed = {}", deals::hash(seen.resumed.as_bytes()));
    println!("answered {name}.stale_tickets_refused = {} of {n}", seen.refused);
}

fn measure(n: usize) {
    for shared in [false, true] {
        // The router takes at least 2 sessions.
        if shared && n == 1 {
            continue;
        }
        let (mode, processes) = if shared { ("shared", 1) } else { ("alone", n) };
        under(mode, processes, n, 1, "start-to-exit");
        for kind in [Kind::Flat, Kind::Mixed] {
            let dir = Dir::new(&format!("watch-{n}-{mode}-{}", kind.name()));
            let seen = watched(&dir, n, shared, kind, RESUMES / n);
            assert_eq!(seen.refused, n);
            report(n, kind, &seen);
            answer(n, kind, &seen);
        }
    }
}

#[test]
#[ignore = "a measurement"]
fn crowd_watch_1() {
    measure(1);
}

#[test]
#[ignore = "a measurement"]
fn crowd_watch_8() {
    measure(8);
}

#[test]
#[ignore = "a measurement"]
fn crowd_watch_32() {
    measure(32);
}

#[test]
fn stale_tickets_are_refused_alone_and_shared() {
    let ranked: Vec<_> = [false, true]
        .map(|shared| {
            let dir = Dir::new(&format!("stale-{shared}"));
            let seen = watched(&dir, 2, shared, Kind::Mixed, 1);
            assert_eq!(seen.refused, 2);
            (seen.ranked, seen.resumed)
        })
        .into();
    assert_eq!(ranked[0], ranked[1]);
}
