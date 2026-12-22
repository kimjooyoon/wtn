// #22: the same rewards held by one payer or by many, with cancels after planning. `draft_plan`, total first and
// every subset choose; `give_many` settles on the real ledger. Payment rules are unchanged; test points only.
use super::*;
use std::collections::BTreeMap;

const REWARDS: [u64; 10] = [100, 90, 80, 70, 60, 50, 40, 30, 20, 10];
const LIMIT: usize = 4;
const RULE: &str = "starts done";

#[derive(Clone, Copy, PartialEq, Debug)]
enum Plan {
    Draft,
    TotalFirst,
    Exhaustive,
}

struct Job {
    id: String,
    payer: String,
    reward: u64,
}

fn jobs(concentrated: bool, seed: u64) -> Vec<Job> {
    let turn = dice(&[seed, 22]).roll(5) as usize;
    (REWARDS.iter().enumerate())
        .map(|(j, &reward)| {
            let payer = match concentrated && j < 6 {
                true => turn,
                false => (j + turn) % 5,
            };
            Job { id: format!("j{j}"), payer: format!("p{payer}"), reward }
        })
        .collect()
}

fn earned(reward: u64) -> u64 {
    reward - deals::fee(reward)
}

// What a batch earns, and what is left of it without its largest payer.
fn value<'a>(batch: impl Iterator<Item = &'a Job>) -> (u64, u64) {
    let mut payers = BTreeMap::new();
    for job in batch {
        *payers.entry(&job.payer).or_insert(0) += earned(job.reward);
    }
    let total: u64 = payers.values().sum();
    (total, total - payers.values().max().copied().unwrap_or(0))
}

// The largest batch that covers `floor` in total and without its largest payer.
fn exhaustive(open: &[&Job], floor: u64) -> Vec<String> {
    let mut best: (u64, Vec<String>) = (0, Vec::new());
    for mask in 1u32..1 << open.len() {
        if mask.count_ones() as usize > LIMIT {
            continue;
        }
        let batch = || (0..open.len()).filter(|at| mask >> at & 1 == 1).map(|at| open[at]);
        let (total, rest) = value(batch());
        if total >= floor && rest >= floor && total > best.0 {
            best = (total, batch().map(|job| job.id.clone()).collect());
        }
    }
    best.1
}

struct Table<'a> {
    dir: &'a Dir,
    maker: Mcp,
    jobs: &'a [Job],
    cost: u64,
}

impl Table<'_> {
    // Only what the ledger says now: nothing of what comes later.
    fn choose(&mut self, plan: Plan) -> Vec<String> {
        let all: Vec<&str> = self.jobs.iter().map(|job| job.id.as_str()).chain(["own"]).collect();
        if plan == Plan::Exhaustive {
            let told = self.dir.ask(&format!("phases {}", all[..self.jobs.len()].join(" ")));
            let codes: Vec<char> = told["codes"].as_str().unwrap().chars().collect();
            let open: Vec<&Job> = (self.jobs.iter().zip(codes))
                .filter(|(_, code)| told["legend"][code.to_string()] == "offered")
                .map(|(job, _)| job)
                .collect();
            return exhaustive(&open, self.cost);
        }
        let mut ask = json!({"who":"m","text":"done","ids":all,"cost":self.cost,"limit":LIMIT});
        if plan == Plan::Draft {
            ask["max_per_payer"] = LIMIT.into();
            ask["min_total_earned"] = self.cost.into();
            ask["min_assigned_without_largest"] = self.cost.into();
        }
        let told = self.maker.call("draft_plan", ask).unwrap();
        // Total first stops only where the batch loses money.
        if told["margin"].as_i64().unwrap() < 0 {
            return Vec::new();
        }
        told["ids"].as_array().unwrap().iter().map(|id| id.as_str().unwrap().to_string()).collect()
    }
    fn deliver(&mut self, plan: Plan, ids: &[String]) -> Result<Value, String> {
        let mut ask = json!({"ids":ids,"text":"done"});
        if plan != Plan::TotalFirst {
            ask["min_total_earned"] = self.cost.into();
            ask["min_assigned_without_largest"] = self.cost.into();
        }
        self.maker.call("give_many", ask)
    }
}

#[derive(Default, Debug)]
struct Settled {
    planned: Vec<String>,
    net: i64,
    without_largest: i64,
    refused: u64,
    duplicates: u64,
}

// `later` names the jobs that their payers cancel after the first plan.
fn run(plan: Plan, concentrated: bool, cost: u64, seed: u64, later: &[usize]) -> Settled {
    let jobs = jobs(concentrated, seed);
    let dir = Dir::new(&format!("plans-{plan:?}-{concentrated}-{cost}-{seed}-{later:?}").replace(['[', ']', ' '], ""));
    let (check, proof) = rules(RULE);
    let mut ledger = format!("{check}\ndeposit m 1000\n");
    for p in 0..5 {
        ledger += &format!("deposit p{p} 1000\n");
    }
    // The maker's own order, the largest of all: it must never be planned or paid.
    ledger += &format!("offer own m 500 {proof}\n");
    for job in &jobs {
        ledger += &format!("offer {} {} {} m {proof}\n", job.id, job.payer, job.reward);
    }
    dir.write(&ledger);
    let maker = Mcp::open(&dir, Some("m"));
    let mut table = Table { dir: &dir, maker, jobs: &jobs, cost };
    let mut out = Settled { planned: table.choose(plan), ..Settled::default() };
    let cancels: Vec<String> = later.iter().map(|&j| format!("cancel j{j} {}", jobs[j].payer)).collect();
    if !cancels.is_empty() {
        dir.add(&cancels.join("\n"));
    }
    let mut ids = out.planned.clone();
    let mut paid = Vec::new();
    // A refused batch is planned again from the ledger as it is now; the cost of the draft is spent once.
    while !ids.is_empty() {
        match table.deliver(plan, &ids) {
            Ok(_) => {
                paid = ids.clone();
                break;
            }
            Err(_) => {
                out.refused += 1;
                let next = table.choose(plan);
                ids = if next == ids { Vec::new() } else { next };
            }
        }
    }
    let had = dir.holds("m");
    if !paid.is_empty() {
        assert!(table.deliver(plan, &paid).is_err(), "paid twice: {paid:?}");
    }
    out.duplicates = u64::from(dir.holds("m") != had);
    let batch = || jobs.iter().filter(|job| paid.contains(&job.id));
    let (total, rest) = value(batch());
    assert!(!paid.iter().any(|id| id == "own" || later.iter().any(|j| *id == format!("j{j}"))), "{paid:?}");
    assert_eq!(had, 1000 - 500 + total, "settlement differs from the batch");
    if plan != Plan::TotalFirst && !paid.is_empty() {
        assert!(total >= cost && rest >= cost, "floor broken: {total} {rest} {cost}");
    }
    let spent = if out.planned.is_empty() { 0 } else { cost };
    (out.net, out.without_largest) = (total as i64 - spent as i64, rest as i64 - spent as i64);
    dir.audit();
    out
}

fn cancelled(seed: u64) -> Vec<usize> {
    (0..REWARDS.len()).filter(|&j| dice(&[seed, 23, j as u64]).roll(100) < 25).collect()
}

#[test]
fn plans_never_see_later_cancels_break_floors_pay_twice_or_pay_oneself() {
    let total = |concentrated| jobs(concentrated, 3).iter().map(|job| job.reward).sum::<u64>();
    assert_eq!(total(true), total(false));
    for plan in [Plan::Draft, Plan::TotalFirst, Plan::Exhaustive] {
        let calm = run(plan, true, 30, 3, &[]);
        let struck = run(plan, true, 30, 3, &[0, 1]);
        assert_eq!(calm.planned, struck.planned, "{plan:?}");
        assert!(!calm.planned.contains(&"own".to_string()));
        assert_eq!((calm.duplicates, struck.duplicates), (0, 0));
        assert!(calm.refused == 0 && struck.refused >= 1, "{plan:?} {calm:?} {struck:?}");
    }
}

#[test]
#[ignore = "a measurement"]
fn the_settlement_of_delivery_plans() {
    answered("plans.model", "synthetic orders and cancels; real draft_plan, give_many, cancel and audit");
    for concentrated in [true, false] {
        for cost in [10, 100, 180] {
            for plan in [Plan::Draft, Plan::TotalFirst, Plan::Exhaustive] {
                let all: Vec<Settled> =
                    (1..=10).map(|seed| run(plan, concentrated, cost, seed, &cancelled(seed))).collect();
                let shape = if concentrated { "concentrated" } else { "spread" };
                let key = format!("plans.{shape}.cost{cost}.{}", format!("{plan:?}").to_lowercase());
                answered(&format!("{key}.net_of_10"), all.iter().map(|s| s.net).sum::<i64>());
                let rest = all.iter().map(|s| s.without_largest).sum::<i64>();
                answered(&format!("{key}.net_without_largest_payer_of_10"), rest);
                measured(&format!("{key}.refused"), all.iter().map(|s| s.refused).sum::<u64>(), "batches");
                measured(&format!("{key}.duplicates"), all.iter().map(|s| s.duplicates).sum::<u64>(), "settlements");
            }
        }
    }
}
