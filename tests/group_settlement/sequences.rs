use crate::common::{Agent, Directory};
use crate::{planned, proof};
use lines::dice::{Dice, replay, rounds};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::{self, Display},
    fs,
    io::Write,
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    rc::Rc,
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
    thread,
    time::{Duration, Instant},
};

const SLOTS: usize = 4;
const BLOCKS: usize = 12;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Kind {
    Group,
    Exact,
    Pay,
    PayExact,
    Cancel,
    Deposit,
    Reset,
    Lose,
    Restart,
    Watch,
    Poll,
}
use Kind::*;
const KINDS: [Kind; 11] = [Group, Exact, Pay, PayExact, Cancel, Deposit, Reset, Lose, Restart, Watch, Poll];

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
struct Op(Kind, [u8; 3]);

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug)]
struct Case {
    size: usize,
    ops: Vec<Op>,
}

impl Display for Case {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}", self.size)?;
        self.ops.iter().try_for_each(|Op(kind, [x, y, z])| write!(f, "; {kind:?} {x} {y} {z}"))
    }
}

impl Case {
    fn parse(text: &str) -> Self {
        let mut parts = text.split("; ");
        let size = parts.next().unwrap().parse().unwrap();
        let ops = parts.map(|op| {
            let words: Vec<&str> = op.split(' ').collect();
            let kind = KINDS.into_iter().find(|kind| format!("{kind:?}") == words[0]).unwrap();
            Op(kind, [1, 2, 3].map(|at| words[at].parse().unwrap()))
        });
        Self { size, ops: ops.collect() }
    }

    fn command(&self) -> String {
        format!("WTN_GROUP_CASE='{self}' cargo test --test group_settlement replay_group_case -- --ignored --nocapture")
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Status {
    Offered,
    Paid,
    Cancelled,
}

struct Pending {
    ticket: String,
    jobs: Vec<usize>,
    earned: u64,
    groupable: bool,
    group: Option<Rc<Grouped>>,
    revision: usize,
}

struct Grouped {
    key: String,
    slots: Vec<usize>,
    tickets: Vec<String>,
}

#[derive(Default, Clone, Copy)]
struct Stats {
    paid: u64,
    live: u64,
    ops: u64,
    links: u64,
}

struct World<'a> {
    program: &'a Path,
    mistake: usize,
    dir: &'a Directory,
    path: PathBuf,
    agent: Agent,
    size: usize,
    status: Vec<Status>,
    ledger: String,
    slots: [Option<Pending>; SLOTS],
    groups: Vec<Rc<Grouped>>,
    exact: Vec<(usize, String)>,
    watches: [Option<(String, Vec<Status>)>; SLOTS],
    stats: Stats,
    revision: Option<(usize, Value)>,
    sessions: [usize; SLOTS],
    issued: BTreeMap<String, (usize, usize)>,
    // What each step touched: slots, blocks and the length of the ledger it saw.
    touched: Vec<(BTreeSet<usize>, BTreeSet<usize>, usize)>,
}

// Read by a program that `cargo formal weaken` has built, and by no other.
fn command(program: &Path, mistake: usize) -> Command {
    let mut command = Command::new(program);
    command.env("FORMAL_MISTAKE", mistake.to_string());
    command
}

macro_rules! hold {
    ($is:expr, $($why:tt)+) => { if !$is { return Err(format!($($why)+)); } };
}

fn reward(block: usize) -> u64 {
    20 * (1 + (block as u64 * 5) % 7)
}

fn net(block: usize) -> u64 {
    reward(block) - deals::fee(reward(block))
}

fn error(result: &Value) -> &str {
    result["content"][0]["text"].as_str().unwrap_or_default()
}

// Rows under shared columns, as one object each.
fn by_name(reply: &Value) -> Result<Vec<Value>, String> {
    let columns = reply["columns"].as_array().ok_or("no columns")?;
    let row = |row: &Value| {
        let fields = columns.iter().filter_map(Value::as_str).zip(row.as_array()?);
        Some(
            fields
                .filter(|(_, value)| !value.is_null())
                .map(|(name, value)| (name.to_string(), value.clone()))
                .collect(),
        )
    };
    reply["rows"].as_array().and_then(|rows| rows.iter().map(row).collect()).ok_or("no rows".into())
}

impl World<'_> {
    fn name(&self, job: usize) -> String {
        format!("j{job:05}")
    }

    fn candidates(&self, block: usize, width: usize, ranged: bool) -> (Value, Vec<usize>) {
        let block = block.min(BLOCKS - width);
        let jobs: Vec<usize> = (block * self.size..(block + width) * self.size).collect();
        let ids = if ranged || jobs.len() > 256 {
            json!({"prefix":"j","first":format!("{:05}", jobs[0]),"count":jobs.len()})
        } else {
            json!(jobs.iter().map(|job| self.name(*job)).collect::<Vec<_>>())
        };
        (ids, jobs)
    }

    fn append(&mut self, text: &str) {
        fs::OpenOptions::new().append(true).open(&self.path).unwrap().write_all(text.as_bytes()).unwrap();
        self.ledger += text;
    }

    fn open(&self, jobs: &[usize]) -> Vec<usize> {
        jobs.iter().copied().filter(|job| self.status[*job] == Status::Offered).collect()
    }

    // No ticket of an earlier session of a slot, or of another slot, is ever issued again.
    fn issue(&mut self, slot: usize, ticket: &str) -> Result<(), String> {
        let owner = (slot, self.sessions[slot]);
        let first = *self.issued.entry(ticket.into()).or_insert(owner);
        hold!(first == owner, "a ticket of session {first:?} is issued to {owner:?}");
        Ok(())
    }

    // The review names just the open jobs of the plan, best first, and what they earn.
    fn reviewed(&self, plan: &Value, jobs: &[usize]) -> Result<(Vec<usize>, u64), String> {
        let names = planned(plan);
        let order: Vec<usize> = names.iter().filter_map(|name| name.strip_prefix('j')?.parse().ok()).collect();
        let mut wanted = self.open(jobs);
        wanted.sort_by_key(|job| (std::cmp::Reverse(net(job / self.size)), *job));
        hold!(order == wanted, "wrong review: {names:?}, not {wanted:?}");
        let earned = order.iter().map(|job| net(job / self.size)).sum();
        hold!(plan["earned"] == earned, "wrong review: earns {}, not {earned}", plan["earned"]);
        Ok((order, earned))
    }

    fn group(&mut self, [x, y, z]: [u8; 3]) -> Result<(), String> {
        let mask = if (x & 15).count_ones() < 2 { 3 << (x % 3) } else { x & 15 };
        let mut slots: Vec<usize> = (0..SLOTS).filter(|slot| mask >> slot & 1 == 1).collect();
        if z & 128 != 0 {
            slots.reverse();
        }
        let width = 1 + z as usize % 3;
        let (overlaps, keyed, ranged) = (z & 48 == 48, z & 8 != 0, z & 64 != 0);
        let mut all = Vec::new();
        let mut plans: Vec<_> = slots
            .iter()
            .enumerate()
            .map(|(at, slot)| {
                let from = ((y & 63) as usize + if overlaps { at.saturating_sub(1) } else { at }) * width;
                let (ids, jobs) = self.candidates(from % BLOCKS, width, ranged && y & 32 == 0);
                all.push(jobs);
                json!({"slot":slot,"candidates":ids,"unit_cost":1 + slot,"min_margin":1,"limit":1024})
            })
            .collect();
        let (compact, repeats) = (y & 64 != 0, z & 48 == 16);
        if repeats {
            plans[1]["slot"] = plans[0]["slot"].clone();
        }
        let mut args = json!({"plans":plans,"range_ids":ranged,"group_ticket":keyed,"compact":compact});
        let known = self.revision.clone().filter(|_| y & 128 != 0);
        if let Some((_, revision)) = &known {
            args["if_revision"] = revision.clone();
        }
        let result = self.agent.ask(slots[0], "prepare_group", args)?;
        let open: Vec<usize> = all.iter().flat_map(|jobs| self.open(jobs)).collect();
        let is_fine = !repeats
            && known.is_none_or(|(at, _)| at == self.ledger.len())
            && all.iter().all(|jobs| !self.open(jobs).is_empty())
            && open.iter().collect::<BTreeSet<_>>().len() == open.len()
            && slots.iter().all(|slot| self.slots[*slot].as_ref().is_none_or(|held| held.groupable));
        let blocks = all.iter().flatten().map(|job| job / self.size).collect();
        self.touched.push((slots.iter().copied().collect(), blocks, self.ledger.len()));
        hold!(is_fine == (result["isError"] != true), "prepare_group should be {is_fine}: {}", error(&result));
        if !is_fine {
            return Ok(());
        }
        self.stats.live += 1;
        let reply = &result["structuredContent"];
        self.revision = Some((self.ledger.len(), reply["revision"].clone()));
        let rows = if compact {
            let about = [&reply["status"], &reply["eligible"], &reply["who"], &reply["day"]];
            hold!(about == [&json!("preview"), &json!(true), &json!("m"), &json!(0)], "wrong review: {about:?}");
            by_name(reply)?
        } else {
            reply["results"].as_array().ok_or("no results")?.clone()
        };
        let mut made = Vec::new();
        for ((plan, jobs), slot) in rows.iter().zip(&all).zip(&slots) {
            hold!(plan.get("ids").is_some() == ranged, "wrong review: {plan}");
            hold!(plan["source"] == "src", "wrong review: {plan}");
            let (jobs, earned) = self.reviewed(plan, jobs)?;
            hold!(plan["slot"] == *slot, "wrong review: slot {}", plan["slot"]);
            let ticket = plan["ticket"].as_str().ok_or("no ticket")?.to_string();
            self.issue(*slot, &ticket)?;
            made.push(Pending { ticket, jobs, earned, groupable: true, group: None, revision: self.ledger.len() });
        }
        hold!(made.len() == slots.len(), "wrong review: {} plans", made.len());
        let key = reply["group_ticket"].as_str().unwrap_or_default().to_string();
        hold!(key.is_empty() != keyed, "wrong review: group ticket {key}");
        let tickets = made.iter().map(|one| one.ticket.clone()).collect();
        let group = Rc::new(Grouped { key, slots: slots.clone(), tickets });
        for (slot, mut one) in slots.into_iter().zip(made) {
            one.group = keyed.then(|| group.clone());
            self.slots[slot] = Some(one);
        }
        self.groups.push(group);
        Ok(())
    }

    fn exact(&mut self, [x, y, z]: [u8; 3]) -> Result<(), String> {
        let (slot, groupable) = (x as usize % SLOTS, z & 4 != 0);
        let width = 1 + z as usize % 3;
        let (ids, jobs) = self.candidates(y as usize * width % BLOCKS, width, z & 64 != 0);
        let mut args =
            json!({"prepare":true,"groupable":groupable,"candidates":ids,"unit_cost":1,"min_margin":1,"limit":1024});
        args[if z & 64 != 0 { "range_ids" } else { "packed" }] = true.into();
        let result = self.agent.ask(slot, "reuse_exact", args)?;
        self.touched.push(([slot].into(), jobs.iter().map(|job| job / self.size).collect(), self.ledger.len()));
        hold!(result["isError"] != true, "reuse_exact: {}", error(&result));
        let plan = &result["structuredContent"];
        let is_open = !self.open(&jobs).is_empty();
        hold!(plan["ticket"].is_string() == is_open, "reuse_exact should give a ticket: {is_open}, {plan}");
        self.slots[slot] = None;
        if is_open {
            let (jobs, earned) = self.reviewed(plan, &jobs)?;
            let ticket = plan["ticket"].as_str().unwrap().to_string();
            self.issue(slot, &ticket)?;
            self.exact.push((slot, ticket.clone()));
            self.slots[slot] =
                Some(Pending { ticket, jobs, earned, groupable, group: None, revision: self.ledger.len() });
            self.stats.live += 1;
        }
        Ok(())
    }

    // The slots a submission may pay, in its order.
    fn resolve(&self, tickets: &Value) -> Option<Vec<usize>> {
        let held = |slot: usize| self.slots[slot].as_ref().filter(|one| one.groupable);
        let slots: Vec<usize> = if let Some(key) = tickets.as_str() {
            let group = (0..SLOTS)
                .filter_map(|slot| self.slots[slot].as_ref()?.group.as_ref())
                .find(|group| group.key == key)?;
            let is_whole =
                |slot: &usize| held(*slot)?.group.as_ref().filter(|other| Rc::ptr_eq(other, group)).map(|_| *slot);
            group.slots.iter().map(is_whole).collect::<Option<_>>()?
        } else {
            let find = |ticket: &Value| (0..SLOTS).find(|slot| held(*slot).is_some_and(|one| *ticket == one.ticket));
            tickets.as_array().unwrap().iter().map(find).collect::<Option<_>>()?
        };
        let jobs: Vec<usize> =
            slots.iter().flat_map(|slot| &self.slots[*slot].as_ref().unwrap().jobs).copied().collect();
        let is_now = slots.iter().all(|slot| self.slots[*slot].as_ref().unwrap().revision == self.ledger.len());
        (is_now && jobs.iter().collect::<BTreeSet<_>>().len() == jobs.len()).then_some(slots)
    }

    fn settle(&mut self, slots: &[usize]) -> Vec<(usize, Pending)> {
        let taken: Vec<_> = slots.iter().map(|slot| (*slot, self.slots[*slot].take().unwrap())).collect();
        for (_, one) in &taken {
            for job in &one.jobs {
                self.status[*job] = Status::Paid;
                self.ledger += &format!("reuse j{job:05} m src\n");
            }
        }
        self.stats.paid += 1;
        self.stats.live += 1;
        taken
    }

    fn written(&self) -> Result<(), String> {
        let now = fs::read_to_string(&self.path).unwrap();
        if now == self.ledger {
            return Ok(());
        }
        let paid: Vec<&str> = now.lines().filter(|line| line.starts_with("reuse ")).collect();
        let same: BTreeSet<_> = paid.iter().collect();
        let mut wanted: Vec<_> = self.ledger.lines().filter(|line| line.starts_with("reuse ")).collect();
        let kind = if same.len() < paid.len() {
            "double pay"
        } else if paid.len() > wanted.len() {
            "a void ticket paid"
        } else {
            let mut paid = paid.clone();
            paid.sort();
            wanted.sort();
            if paid == wanted { "wrong order" } else { "wrong payment" }
        };
        Err(format!("{kind}: {} bytes, not {}", now.len(), self.ledger.len()))
    }

    fn pay(&mut self, [x, y, z]: [u8; 3], is_lost: bool) -> Result<(), String> {
        let Some(group) = self.groups.len().checked_sub(1 + x as usize % self.groups.len().max(1)) else {
            self.touched.push(Default::default());
            return Ok(());
        };
        let group = self.groups[group].clone();
        let mut tickets = group.tickets.clone();
        match y % 5 {
            1 => tickets.reverse(),
            2 => {
                let last = self.exact.last().map(|(_, ticket)| ticket.clone());
                tickets.pop();
                tickets.extend(last.filter(|ticket| !tickets.contains(ticket)));
            }
            3 => {
                let now = self.slots.iter().flatten().map(|one| one.ticket.clone()).collect::<Vec<_>>();
                tickets = if now.len() < 2 { tickets } else { now };
            }
            _ => {}
        }
        let tickets = if y.is_multiple_of(5) && !group.key.is_empty() { json!(group.key) } else { json!(tickets) };
        if tickets.as_array().is_some_and(|all| all.len() < 2) {
            self.touched.push(Default::default());
            return Ok(());
        }
        let slots = self.resolve(&tickets);
        let args = json!({"tickets":tickets,"compact":z & 1 != 0,"observe_on_error":z & 2 != 0});
        let result = self.agent.ask(z as usize % SLOTS, "commit_group", args)?;
        let blocks = |slot: &usize| self.slots[*slot].iter().flat_map(|one| &one.jobs).map(|job| job / self.size);
        let named = group.slots.iter().flat_map(blocks).collect();
        self.touched.push((group.slots.iter().copied().collect(), named, self.ledger.len()));
        let Some(slots) = slots else {
            self.written()?;
            hold!(result["isError"] == true, "a void ticket paid: {result}");
            return Ok(());
        };
        let paid = self.settle(&slots);
        self.written()?;
        if is_lost {
            // The answer is not looked at: the ledger alone says what was paid.
            let jobs: Vec<_> = paid.iter().flat_map(|(_, one)| &one.jobs).map(|job| self.name(*job)).collect();
            if z & 4 != 0 {
                self.restart();
            }
            let said = self.agent.ask(0, "phases", json!({"ids":jobs.join(" "),"revision":"latest"}))?;
            let said = &said["structuredContent"];
            let (codes, legend) = (said["codes"].as_str().unwrap_or_default(), &said["legend"]);
            let is_paid = |code: char| legend[code.to_string()] == "paid";
            hold!(codes.len() == jobs.len() && codes.chars().all(is_paid), "the ledger lost a payment: {said}");
            return Ok(());
        }
        hold!(result["isError"] != true, "a valid group was refused: {}", error(&result));
        let reply = &result["structuredContent"];
        hold!(reply["status"] == "paid", "wrong receipt: {reply}");
        let rows = if z & 1 != 0 { by_name(reply)? } else { Vec::new() };
        hold!(
            rows.is_empty() || (rows.len() == paid.len() && reply["who"] == "m" && reply["day"] == 0),
            "wrong receipt: {reply}"
        );
        for (at, (slot, one)) in paid.iter().enumerate() {
            let said = if z & 1 != 0 {
                let row = &rows[at];
                [row["earned"].clone(), row["count"].clone(), row["slot"].clone()]
            } else {
                let row = &reply["results"][at];
                hold!(row["ticket"] == one.ticket, "wrong receipt: {row}");
                let earnings = &row["earnings"];
                [earnings["earned"].clone(), earnings["counts"]["paid"].clone(), row["slot"].clone()]
            };
            hold!(said == [json!(one.earned), json!(one.jobs.len()), json!(slot)], "wrong receipt: {said:?}");
        }
        Ok(())
    }

    fn pay_exact(&mut self, [x, y, z]: [u8; 3]) -> Result<(), String> {
        let slot = x as usize % SLOTS;
        // The ticket of this slot, of another one, or an old one.
        let from = if y % 4 == 3 { (slot + 1) % SLOTS } else { slot };
        let now = self.slots[from].as_ref().map(|one| one.ticket.clone());
        let old = self.exact.len().checked_sub(1 + z as usize % 4).map(|at| self.exact[at].1.clone());
        let ticket = if y % 4 == 2 { old.or(now) } else { now.or(old) };
        let Some(ticket) = ticket else {
            self.touched.push(Default::default());
            return Ok(());
        };
        let held = self.slots[slot].as_ref().filter(|one| one.ticket == ticket);
        let blocks = held.iter().flat_map(|one| &one.jobs).map(|job| job / self.size).collect();
        self.touched.push(([slot, from].into(), blocks, self.ledger.len()));
        let is_live = held.map(|one| one.revision == self.ledger.len());
        let earned = held.map(|one| (one.earned, one.jobs.len()));
        let result = self.agent.ask(slot, "commit_exact", json!({"ticket":ticket,"summary":true}))?;
        if is_live != Some(true) {
            self.written()?;
            hold!(result["isError"] == true, "a void ticket paid: {result}");
            if is_live.is_some() {
                self.slots[slot] = None;
            }
            return Ok(());
        }
        self.settle(&[slot]);
        self.written()?;
        hold!(result["isError"] != true, "a valid ticket was refused: {}", error(&result));
        let said = &result["structuredContent"]["earnings"];
        let (earned, count) = earned.unwrap();
        hold!(said["earned"] == earned && said["counts"]["paid"] == count, "wrong receipt: {said}");
        Ok(())
    }

    fn restart(&mut self) {
        self.agent = Agent::router(command(self.program, self.mistake), &self.dir.0, SLOTS);
        self.slots = Default::default();
        self.sessions.iter_mut().for_each(|session| *session += 1);
        self.watches = Default::default();
    }

    fn step(&mut self, Op(kind, args): Op) -> Result<(), String> {
        let slot = args[0] as usize % SLOTS;
        let at = self.ledger.len();
        self.stats.ops += 1;
        match kind {
            Group => self.group(args)?,
            Exact => self.exact(args)?,
            Pay | Lose => self.pay(args, kind == Lose)?,
            PayExact => self.pay_exact(args)?,
            Cancel => {
                let block = args[0] as usize % BLOCKS;
                self.touched.push((BTreeSet::new(), [block].into(), at));
                let job = block * self.size;
                if self.status[job] == Status::Offered {
                    self.append(&format!("cancel j{job:05} p\n"));
                    self.status[job] = Status::Cancelled;
                    self.stats.live += 1;
                }
            }
            Deposit => {
                self.touched.push((BTreeSet::new(), BTreeSet::new(), at));
                self.append("deposit q 1\n");
                self.stats.live += 1;
            }
            Reset => {
                self.agent.send(slot, "initialize", json!({}))?;
                self.touched.push(([slot].into(), BTreeSet::new(), at));
                (self.slots[slot], self.watches[slot]) = (None, None);
                self.sessions[slot] += 1;
                self.stats.live += 1;
            }
            Restart => {
                self.restart();
                self.touched.push(((0..SLOTS).collect(), BTreeSet::new(), at));
                self.stats.live += 1;
            }
            Watch => {
                let (ids, _) = self.candidates(0, BLOCKS, true);
                let said = self.agent.ask(slot, "watch_phases", json!({"ids":ids,"counts_only":true}))?;
                let token = said["structuredContent"]["watch"].as_str().ok_or("no watch")?.to_string();
                self.watches[slot] = Some((token, self.status.clone()));
                self.touched.push(([slot].into(), (0..BLOCKS).collect(), at));
                self.stats.live += 1;
            }
            _ => {
                self.touched.push(([slot].into(), (0..BLOCKS).collect(), at));
                let Some((token, _)) = &self.watches[slot] else { return self.written() };
                let args = json!({"watch":token,"by_id":true});
                let said = self.agent.ask(slot, "phase_changes", args)?;
                let said = &said["structuredContent"];
                let (_, before) = self.watches[slot].take().unwrap();
                for (status, name) in [(Status::Paid, "paid"), (Status::Cancelled, "cancelled")] {
                    let wanted: BTreeSet<String> = (0..before.len())
                        .filter(|job| self.status[*job] == status && before[*job] != status)
                        .map(|job| self.name(job))
                        .collect();
                    let ids = said["changed_ids"][name].as_array().map_or(&[][..], Vec::as_slice);
                    let ids: BTreeSet<String> = ids.iter().filter_map(|id| id.as_str().map(String::from)).collect();
                    hold!(ids == wanted, "wrong change: {name} {ids:?}, not {wanted:?}");
                }
                let token = said["watch"].as_str().ok_or("no watch")?.to_string();
                self.watches[slot] = Some((token, self.status.clone()));
                self.stats.live += 1;
            }
        }
        self.written()
    }
}

static PLAYED: AtomicUsize = AtomicUsize::new(0);

fn play(case: &Case, program: &Path, mistake: usize) -> Result<Stats, String> {
    played(case, program, mistake, false)
}

fn played(case: &Case, program: &Path, mistake: usize, says: bool) -> Result<Stats, String> {
    let dir = Directory::new(&format!("sequence-{}", PLAYED.fetch_add(1, Relaxed)));
    let path = dir.0.join("market.deals");
    let hash = proof();
    let mut ledger = format!("deposit p 100000000\noffer src p 10 {hash}\nprove src m 78\n");
    for job in 0..BLOCKS * case.size {
        ledger += &format!("offer j{job:05} p {} {hash}\n", reward(job / case.size));
    }
    fs::write(&path, &ledger).unwrap();
    let run = || {
        let mut world = World {
            program,
            mistake,
            dir: &dir,
            path,
            agent: Agent::router(command(program, mistake), &dir.0, SLOTS),
            size: case.size,
            status: vec![Status::Offered; BLOCKS * case.size],
            ledger,
            slots: Default::default(),
            groups: Vec::new(),
            exact: Vec::new(),
            watches: Default::default(),
            stats: Stats::default(),
            revision: None,
            sessions: [0; SLOTS],
            issued: BTreeMap::new(),
            touched: Vec::new(),
        };
        for (at, op) in case.ops.iter().enumerate() {
            let done = world.step(*op);
            if says {
                let (slots, blocks, revision) = world.touched.last().unwrap();
                let one = Case { size: case.size, ops: vec![*op] }.to_string();
                println!(
                    "{}",
                    json!({"op":one,"slots":slots,"orders":blocks,"revision":revision,"result":format!("{:?}", done.as_ref().err())})
                );
            }
            done.map_err(|why| format!("{why} (step {at})"))?;
        }
        for (at, (slots, blocks, revision)) in world.touched.iter().enumerate() {
            world.stats.links += world.touched[..at]
                .iter()
                .filter(|other| other.2 == *revision && !other.0.is_disjoint(slots) && !other.1.is_disjoint(blocks))
                .count() as u64;
        }
        // The state after it is that of a serial replay, in the router and in a session that opens it anew.
        let serial = Directory::new(&format!("serial-{}", PLAYED.fetch_add(1, Relaxed)));
        fs::write(serial.0.join("market.deals"), &world.ledger).unwrap();
        let ids = json!({"prefix":"j","first":"00000","count":BLOCKS * case.size});
        let state = Agent::open(&serial.0).state(&ids);
        hold!(state[1]["adds_up"] == true, "the replay doesn't add up");
        let earned: u64 = (0..world.status.len())
            .filter(|job| world.status[*job] == Status::Paid)
            .map(|job| net(job / case.size))
            .sum();
        hold!(state[2]["accounts"]["m"]["earned"] == 9 + earned, "wrong payment: {}", state[2]);
        hold!(world.agent.state(&ids) == state, "the router and the replay differ");
        hold!(Agent::open(&dir.0).state(&ids) == state, "a new session and the replay differ");
        Ok(world.stats)
    };
    catch_unwind(AssertUnwindSafe(run)).unwrap_or_else(|_| Err("the harness can't read an answer".into()))
}

fn genuine() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_wtn"))
}

// What can go wrong with a group. Each makes a sequence of steps on the same slots, orders and tickets.
const FAILURES: [&str; 11] =
    ["partial", "stale", "reset", "replay", "order", "overlap", "private", "lost", "restart", "review", "ranges"];

fn bytes(dice: &mut Dice) -> [u8; 3] {
    std::array::from_fn(|_| dice.roll(256) as u8)
}

fn any(dice: &mut Dice) -> Op {
    Op(KINDS[dice.roll(KINDS.len() as u64) as usize], bytes(dice))
}

fn sized(dice: &mut Dice, ops: Vec<Op>) -> Case {
    Case { size: if dice.roll(6) == 0 { 256 } else { 1 }, ops }
}

fn random(dice: &mut Dice) -> Case {
    let ops = (0..3 + dice.roll(8)).map(|_| any(dice)).collect();
    sized(dice, ops)
}

fn failing(dice: &mut Dice, kind: usize) -> Vec<Op> {
    let [x, y, z] = bytes(dice);
    // Two or more slots, and orders that don't overlap.
    let x = if (x & 15).count_ones() < 2 { 3 << (x % 3) } else { x & 15 };
    let z = z & !48;
    let y = if z & 4 == 0 { y & 127 } else { y };
    let slot = x.trailing_zeros() as u8;
    let block = ((y & 63) as usize * (1 + z as usize % 3) % BLOCKS) as u8;
    let group = Op(Group, [x, y, z]);
    let fresh = Op(Group, [x, y.wrapping_add(5), z]);
    let mut pay = |back: u8, how: u8| Op(Pay, [back, how, dice.roll(256) as u8]);
    let (key, list, reversed, mixed, all) = (pay(0, 0), pay(0, 4), pay(0, 1), pay(0, 2), pay(0, 3));
    let [last, first] = [key, pay(1, z % 5)];
    let [a, b, c] = bytes(dice);
    let either = |one, other| if a & 1 == 0 { one } else { other };
    match FAILURES[kind] {
        "partial" => {
            let part = either(Op(Group, [x & !(1 << slot) | (1 << (b % 4)), b, c & !48]), Op(Exact, [slot, b, c | 4]));
            vec![group, part, either(first, list), Op(Poll, [slot, 0, 0]), last]
        }
        "stale" => {
            let change = either(Op(Cancel, [block, 0, 0]), Op(Deposit, [0; 3]));
            vec![
                Op(Watch, [slot, 0, 0]),
                group,
                change,
                list,
                Op(PayExact, [slot, 0, 0]),
                group,
                last,
                Op(Poll, [slot, 0, 0]),
            ]
        }
        "reset" => vec![
            group,
            Op(Reset, [slot, 0, 0]),
            either(last, list),
            Op(PayExact, [slot + 1, b, c]),
            Op(Exact, [slot, y, z | 4]),
            all,
        ],
        "replay" => vec![group, last, either(last, list), Op(PayExact, [slot, b, c]), fresh, last],
        "order" => {
            vec![Op(Group, [x, y, z | 128]), either(reversed, last), Op(Group, [x, y.wrapping_add(6), z]), reversed]
        }
        "overlap" => {
            vec![either(Op(Group, [x, y, z | 48]), group), Op(Exact, [slot + 1, y, z | 4]), either(all, mixed), all]
        }
        "private" => vec![
            Op(Exact, [slot, y, z & !4]),
            group,
            Op(PayExact, [slot + 1, 3, c]),
            Op(PayExact, [slot, 0, 0]),
            group,
            last,
        ],
        "lost" => vec![group, Op(Lose, [0, b % 5, c]), either(last, list), fresh, last],
        "restart" => vec![
            group,
            Op(Restart, [0; 3]),
            either(last, list),
            Op(Exact, [slot, y, z]),
            Op(PayExact, [slot, 2, c]),
            group,
            last,
        ],
        // Numbered orders, enough of each to settle by balances, reviewed again at another price.
        "ranges" => {
            let [group, other] = [z & 8 | 64, z | 64].map(|z| Op(Group, [x, y & 63, z]));
            vec![
                group,
                either(group, other),
                either(last, reversed),
                Op(Group, [x, y.wrapping_add(6) & 63, z & 8 | 64]),
                last,
            ]
        }
        _ => vec![
            Op(Cancel, [block, 0, 0]),
            Op(Watch, [slot, 0, 0]),
            group,
            list,
            Op(Group, [x, y.wrapping_add(1), z]),
            last,
            Op(Poll, [slot, 0, 0]),
        ],
    }
}

fn combined(dice: &mut Dice, kind: usize) -> Case {
    let mut ops = failing(dice, kind);
    let is_large = FAILURES[kind] == "ranges";
    if dice.roll(3) == 0 {
        let more = dice.roll(FAILURES.len() as u64) as usize;
        ops.extend(failing(dice, more));
    }
    for _ in 0..dice.roll(3) {
        let at = dice.roll(ops.len() as u64 + 1) as usize;
        ops.insert(at, any(dice));
    }
    if is_large { Case { size: 256, ops } } else { sized(dice, ops) }
}

fn shrink(case: &Case, fails: impl Fn(&Case) -> bool) -> Case {
    let mut least = case.clone();
    loop {
        let mut smaller: Vec<Case> = Vec::new();
        if least.size > 1 {
            smaller.push(Case { size: 1, ops: least.ops.clone() });
        }
        for at in 0..least.ops.len() {
            let mut ops = least.ops.clone();
            ops.remove(at);
            smaller.push(Case { size: least.size, ops });
        }
        for at in 0..least.ops.len() {
            for arg in (0..3).filter(|arg| least.ops[at].1[*arg] != 0) {
                let mut ops = least.ops.clone();
                ops[at].1[arg] = 0;
                smaller.push(Case { size: least.size, ops });
            }
        }
        match smaller.into_iter().find(&fails) {
            Some(case) => least = case,
            None => return least,
        }
    }
}

const ROUNDS: u64 = 160;

fn sequence_round(round: u64, dice: &mut Dice) -> [u64; 4] {
    let kind = round as usize % (FAILURES.len() + 2);
    let case = if kind < FAILURES.len() { combined(dice, kind) } else { random(dice) };
    let stats = play(&case, genuine(), 0).unwrap_or_else(|_| {
        let least = shrink(&case, |case| play(case, genuine(), 0).is_err());
        panic!("{}\n{}", play(&least, genuine(), 0).err().unwrap_or_default(), least.command())
    });
    [stats.paid, stats.live, stats.ops, stats.links]
}

#[test]
fn generated_sequences_pay_what_was_reviewed_once_and_in_order() {
    let [paid, live, ops, links] = rounds(ROUNDS, sequence_round);
    assert!(paid > ROUNDS * 3 / 4 && 2 * live > ops && links > ROUNDS, "{paid} {live} {ops} {links}");
}

#[test]
#[ignore = "replays WTN_SEQUENCE_ROUND"]
fn replay_sequence_round() {
    replay("WTN_SEQUENCE_ROUND", ROUNDS, sequence_round);
}

#[test]
#[ignore = "replays WTN_GROUP_CASE"]
fn replay_group_case() {
    let Ok(text) = std::env::var("WTN_GROUP_CASE") else { return };
    let (program, mistake) = match std::env::var("FORMAL_MISTAKE") {
        Ok(number) => (kept().join("wtn"), number.parse().unwrap()),
        _ => (genuine().into(), 0),
    };
    played(&Case::parse(&text), &program, mistake, true).map(|_| ()).unwrap();
}
fn kept() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("target/group-mutants")
}

const GROUP_SOURCES: [&str; 3] = ["src/mcp/groups/ranges.rs", "src/mcp/groups.rs", "src/mcp/groups/review.rs"];

fn group_source() -> String {
    GROUP_SOURCES.map(|path| fs::read_to_string(path).unwrap()).join("\n")
}

fn function_name(line: &str) -> Option<&str> {
    let (_, head) = line.split_once("fn ")?;
    head.split(['(', '<']).next()
}

#[test]
fn mutation_inputs_cover_group_reviews_and_commits() {
    let source = group_source();
    for name in [
        "disjoint_candidates",
        "prepare_group",
        "issue",
        "resolve",
        "commit_group",
        "review",
        "delta",
        "receipt",
        "exact_ticket",
    ] {
        let matches = source.lines().filter_map(function_name).filter(|&found| found == name);
        assert_eq!(matches.count(), 1, "{name}");
    }
}

struct Mutant {
    number: usize,
    function: String,
    old: String,
    new: String,
}

// The failures that a mistake in this function leads to.
fn failures(function: &str) -> &'static [usize] {
    match function {
        "resolve" | "issue" => &[0, 2, 3, 6],
        "exact_ticket" => &[2, 7, 8],
        "commit_group" => &[1, 3, 4, 5, 7, 10],
        "prepare_group" => &[0, 5, 6, 9, 10],
        "delta" | "review" | "receipt" => &[4, 10],
        _ => &[5, 9, 10],
    }
}

fn mutants(text: &str) -> Vec<Mutant> {
    let lines: Vec<&str> = text.lines().collect();
    let mut found = Vec::new();
    let mut at = 0;
    while at < lines.len() {
        let number = |line: &str| line.strip_prefix("if crate::formal_mistake(")?.strip_suffix(") {")?.parse().ok();
        if number(lines[at]).is_none() {
            at += 1;
            continue;
        }
        let function = lines[..at].iter().rev().find_map(|line| function_name(line)).unwrap();
        let mut bodies = Vec::new();
        while let Some(number) = number(lines[at]) {
            let end = at + lines[at..].iter().position(|line| *line == "} else").unwrap();
            bodies.push((number, &lines[at + 1..end]));
            at = end + 1;
        }
        let real = &lines[at + 1..];
        for (number, body) in bodies {
            let (new, old) = body.iter().zip(real).find(|(new, old)| new != old).unwrap();
            let (old, new) = (old.trim().to_string(), new.trim().to_string());
            if !old.starts_with("mark!") {
                found.push(Mutant { number, function: function.into(), old, new });
            }
        }
    }
    found
}

// Cargo runs this in place of the tests in the copy that `cargo formal weaken` makes, once its mistakes are built.
#[test]
#[ignore = "started by group_mutants"]
fn keep_mutants() {
    let Some(to) = std::env::var_os("WTN_KEEP_MUTANTS").map(PathBuf::from) else { return };
    let text = group_source();
    if text.contains("crate::formal_mistake(") && !to.join("wtn").exists() {
        let test = std::env::args().skip(1).map(PathBuf::from).find(|arg| arg.is_file()).unwrap();
        fs::write(to.join("mcp.rs"), text).unwrap();
        fs::copy(test.parent().unwrap().with_file_name("wtn"), to.join("wtn")).unwrap();
    }
    panic!("kept, no test has to run");
}

fn group_mutants() -> (PathBuf, Vec<Mutant>) {
    let to = kept();
    let source = group_source();
    let state = deals::hash(source.as_bytes());
    if fs::read_to_string(to.join("state")).ok().as_deref() != Some(&state) {
        let _ = fs::remove_dir_all(&to);
        fs::create_dir_all(&to).unwrap();
        // Weaken what changed since a commit that lacks only the group's code.
        fs::write(to.join("lacking.rs"), "").unwrap();
        let git = |args: &[&str]| {
            let done = Command::new("git").args(args).env("GIT_INDEX_FILE", to.join("index")).output().unwrap();
            assert!(done.status.success(), "{args:?} {}", String::from_utf8_lossy(&done.stderr));
            String::from_utf8(done.stdout).unwrap().trim().to_string()
        };
        git(&["read-tree", "HEAD"]);
        let blob = git(&["hash-object", "-w", to.join("lacking.rs").to_str().unwrap()]);
        for path in GROUP_SOURCES {
            git(&["update-index", "--cacheinfo", &format!("100644,{blob},{path}")]);
        }
        let tree = git(&["write-tree"]);
        let commit = git(&["commit-tree", &tree, "-p", "HEAD", "-m", "without the group's code"]);
        let runner = format!(
            "{} sequences::keep_mutants --exact --ignored --test-threads=1",
            std::env::current_exe().unwrap().display()
        );
        let host = Command::new("rustc").args(["--print", "host-tuple"]).output().unwrap().stdout;
        let host = String::from_utf8(host).unwrap().trim().replace('-', "_").to_uppercase();
        let built = Command::new("cargo").args(["build", "-q", "--profile", "agent", "--package", "tools"]).status();
        assert!(built.unwrap().success());
        // Not by `cargo formal`: Cargo would start that with the runner too.
        let said = Command::new("target/agent/formal")
            .args(["weaken", "since", &commit])
            .env(format!("CARGO_TARGET_{host}_RUNNER"), runner)
            .env("WTN_KEEP_MUTANTS", &to)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(
            to.join("wtn").exists(),
            "{}",
            String::from_utf8_lossy(&said.stdout) + String::from_utf8_lossy(&said.stderr)
        );
        fs::write(to.join("state"), state).unwrap();
    }
    (to.join("wtn"), mutants(&fs::read_to_string(to.join("mcp.rs")).unwrap()))
}

#[test]
#[ignore = "builds and lists the mistakes"]
fn list_group_mutants() {
    for Mutant { number, function, old, new } in group_mutants().1 {
        println!("{number} {function}: {old} -> {new}");
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Choice {
    Random,
    Related,
    Failing,
}
const CHOICES: [Choice; 3] = [Choice::Random, Choice::Related, Choice::Failing];

struct Found {
    mutant: usize,
    seed: u64,
    run: usize,
    after: Duration,
    why: String,
    case: Case,
}

#[derive(Default)]
struct Tally {
    runs: usize,
    valid: usize,
    repeated: usize,
    found: Vec<Found>,
}

// The same step for all arguments that a step can't tell apart.
fn plain(Op(kind, [x, y, z]): Op) -> Op {
    let args = match kind {
        Group => [x & 15, y, z & 0xF8 | (z % 3)],
        Exact => [x % 4, y % 12, z & 68 | (z % 3)],
        Pay | Lose => [x, y % 5, z % 8],
        PayExact => [x % 4, y % 4, z % 4],
        Cancel => [x % 12, 0, 0],
        Reset | Watch | Poll => [x % 4, 0, 0],
        Deposit | Restart => [0; 3],
    };
    Op(kind, args)
}

fn made(choice: Choice, seed: u64, function: &str, pass: usize) -> Case {
    let dice = &mut Dice::for_round(seed);
    let all: Vec<usize> = (0..FAILURES.len()).collect();
    let kinds = match choice {
        Choice::Random => return random(dice),
        // A mistake that its likely failures don't show may lead to any other.
        Choice::Failing if pass % 3 != 2 => failures(function),
        _ => &all,
    };
    let kind = kinds[dice.roll(kinds.len() as u64) as usize];
    combined(dice, kind)
}

// Each unnoticed mistake gets one sequence in turn, until the runs or the time are used up.
fn campaign(program: &Path, all: &[Mutant], choice: Choice, seed: u64, most: usize, limit: Duration) -> Tally {
    let clock = Instant::now();
    let mut tally = Tally::default();
    let mut seen = BTreeSet::new();
    let mut alive: Vec<usize> = (0..all.len()).collect();
    for pass in 0.. {
        let batch = &alive[..alive.len().min(most - tally.runs)];
        if batch.is_empty() || clock.elapsed() >= limit {
            break;
        }
        let next = AtomicUsize::new(0);
        let work = || {
            let mut done = Vec::new();
            while let Some((at, mutant)) = Some(next.fetch_add(1, Relaxed)).and_then(|at| Some((at, *batch.get(at)?))) {
                if clock.elapsed() >= limit {
                    break;
                }
                let run = tally.runs + at;
                let seed = seed * 1_000_000 + run as u64;
                let case = made(choice, seed, &all[mutant].function, pass);
                let result = play(&case, program, all[mutant].number);
                done.push((mutant, seed, run, clock.elapsed(), case, result));
            }
            done
        };
        let mut done: Vec<_> = thread::scope(|scope| {
            let workers: Vec<_> = (0..8).map(|_| scope.spawn(work)).collect();
            workers.into_iter().flat_map(|worker| worker.join().unwrap()).collect()
        });
        done.sort_by_key(|one| one.2);
        for (mutant, seed, run, after, case, result) in done {
            tally.runs += 1;
            tally.repeated +=
                usize::from(!seen.insert((case.size, case.ops.iter().copied().map(plain).collect::<Vec<_>>())));
            match result {
                Ok(stats) => tally.valid += usize::from(stats.paid > 0),
                Err(why) => {
                    if let Err(why) = play(&case, genuine(), 0) {
                        eprintln!("{why}\n{}", case.command());
                        std::process::exit(1);
                    }
                    alive.retain(|one| *one != mutant);
                    tally.found.push(Found { mutant, seed, run, after, why, case });
                }
            }
        }
    }
    tally
}

fn peaks() -> [u64; 2] {
    [libc::RUSAGE_SELF, libc::RUSAGE_CHILDREN].map(|who| {
        let mut usage = unsafe { std::mem::zeroed::<libc::rusage>() };
        unsafe { libc::getrusage(who, &mut usage) };
        usage.ru_maxrss as u64 / if cfg!(target_os = "macos") { 1024 } else { 1 }
    })
}

fn quiet<T>(work: impl FnOnce() -> T) -> T {
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let done = work();
    std::panic::set_hook(hook);
    done
}

const SAVING: u64 = 1;
const JUDGING: [u64; 3] = [121, 122, 123];

#[test]
#[ignore = "a measurement"]
fn group_mutant_detection() {
    let (program, all) = group_mutants();
    println!("measured mutants.tried {} mistakes", all.len());
    let mut unique = BTreeMap::<String, BTreeSet<usize>>::new();
    for seed in JUDGING {
        for choice in CHOICES {
            let tally = quiet(|| campaign(&program, &all, choice, seed, 1200, Duration::from_secs(120)));
            let name = format!("mutants.{seed}.{choice:?}");
            println!("measured {name}.missed {} mistakes", all.len() - tally.found.len());
            println!("answered {name} caught = {}", tally.found.len());
            println!("measured {name}.runs {} runs", tally.runs);
            println!("measured {name}.first {} runs", tally.found.iter().map(|one| one.run + 1).min().unwrap());
            let first = tally.found.iter().map(|one| one.after).min().unwrap();
            println!("measured {name}.first_after {} ms", first.as_millis());
            println!("measured {name}.repeated {:.1} %", 100.0 * tally.repeated as f64 / tally.runs as f64);
            unique.entry(format!("{choice:?}")).or_default().extend(tally.found.iter().map(|one| one.mutant));
            let [own, child] = peaks();
            println!("measured {name}.rss {own} KiB");
            println!("measured {name}.child_rss {child} KiB");
        }
    }
    for (choice, caught) in &unique {
        println!("measured mutants.all_seeds.{choice}.missed {} mistakes", all.len() - caught.len());
    }
    let caught: BTreeSet<usize> = unique.into_values().flatten().collect();
    for (at, Mutant { function, old, new, .. }) in all.iter().enumerate().filter(|(at, _)| !caught.contains(at)) {
        println!("unnoticed {at} {function}: {old} -> {new}");
    }
}

#[test]
#[ignore = "a measurement"]
fn related_sequences_against_random_ones() {
    const TIME: Duration = Duration::from_secs(20);
    let as_is = [Mutant { number: 0, function: String::new(), old: String::new(), new: String::new() }];
    let (program, all) = group_mutants();
    for choice in [Choice::Random, Choice::Related] {
        // As it is nothing diverges, so the one build stays in turn until the time is up.
        let (mut runs, mut valid, mut wrong) = (0, 0, 0);
        let clock = Instant::now();
        for seed in 200.. {
            let left = TIME.saturating_sub(clock.elapsed());
            if left.is_zero() {
                break;
            }
            let many: Vec<Mutant> = (0..64)
                .map(|_| Mutant { function: String::new(), old: String::new(), new: String::new(), ..as_is[0] })
                .collect();
            let tally = campaign(genuine(), &many, choice, seed, 64, left);
            (runs, valid, wrong) = (runs + tally.runs, valid + tally.valid, wrong + tally.found.len());
        }
        println!("measured related.as_is.{choice:?}.divergences {wrong} sequences");
        println!("measured related.as_is.{choice:?}.void {:.1} %", 100.0 * (runs - valid) as f64 / runs as f64);
        println!("answered related.as_is.{choice:?} valid = {valid} of {runs}");
        assert_eq!(wrong, 0);
        let tally = quiet(|| campaign(&program, &all, choice, 200, usize::MAX, TIME));
        println!("answered related.mistakes.{choice:?} divergences = {} of {}", tally.found.len(), all.len());
        println!("measured related.mistakes.{choice:?}.missed {} mistakes", all.len() - tally.found.len());
        println!("measured related.mistakes.{choice:?}.runs {} runs", tally.runs);
        if let Some(first) = tally.found.iter().min_by_key(|one| one.after) {
            println!("measured related.mistakes.{choice:?}.first_after {} ms", first.after.as_millis());
            println!("first: {}: FORMAL_MISTAKE={} {}", first.why, all[first.mutant].number, first.case.command());
        }
    }
}

const SAVED: &str = "tests/group_settlement/cases.txt";

#[test]
#[ignore = "writes cases.txt: the smallest sequence for each mistake noticed"]
fn save_group_cases() {
    let (program, all) = group_mutants();
    let tally = quiet(|| campaign(&program, &all, Choice::Failing, SAVING, 2400, Duration::from_secs(300)));
    let next = AtomicUsize::new(0);
    let work = || {
        let mut done = Vec::new();
        while let Some(Found { mutant, seed, case, .. }) = tally.found.get(next.fetch_add(1, Relaxed)) {
            let Mutant { number, function, old, new } = &all[*mutant];
            let least = shrink(case, |case| play(case, &program, *number).is_err());
            done.push((least, format!("{seed} | {function}: {old} -> {new}")));
        }
        done
    };
    let mut least: BTreeMap<Case, String> = quiet(|| {
        thread::scope(|scope| {
            let workers: Vec<_> = (0..8).map(|_| scope.spawn(work)).collect();
            workers.into_iter().flat_map(|worker| worker.join().unwrap()).collect()
        })
    });
    // Seed 0: the program itself was wrong. No mistake finds those again.
    let own = fs::read_to_string(SAVED).unwrap();
    let own = own.lines().filter(|line| line.contains(" | 0 | ")).filter_map(|line| line.split_once(" | "));
    least.extend(own.map(|(case, about)| (Case::parse(case), about.into())));
    let lines: String = least.iter().map(|(case, about)| format!("{case} | {about}\n")).collect();
    fs::write(SAVED, lines).unwrap();
}

#[test]
fn saved_sequences_match_the_ledger() {
    let cases: Vec<&str> = include_str!("cases.txt").lines().collect();
    assert!(!cases.is_empty());
    rounds(cases.len() as u64, |at, _| {
        let case = Case::parse(cases[at as usize].split(" | ").next().unwrap());
        play(&case, genuine(), 0).map(|_| [1]).unwrap_or_else(|why| panic!("{why}\n{}", case.command()))
    });
}
